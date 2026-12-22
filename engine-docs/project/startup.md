# Startup

Use `bootstrap.rves` for initial window settings and `project.rveproject` for the splash sequence.

## Concepts

Window options are line-oriented text. Splash settings belong in the TOML manifest. Replace existing entries when trying alternatives below.

## Reference

### bootstrap.rves

Place this plain text file beside the project manifest. Use one case-sensitive `Key=Value` per line. Blank lines are ignored and surrounding whitespace is trimmed. Unknown or duplicate keys, missing separators and invalid values cause a line-numbered error. The runtime uses defaults for a missing file. Keep it present for export.

### `WindowSizeX`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `WindowSizeX` | u32 | 1280 | Positive width in pixels |

```text
WindowSizeX=1280
```

```text
WindowSizeX=1920
```

### `WindowSizeY`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `WindowSizeY` | u32 | 720 | Positive height in pixels |

```text
WindowSizeY=720
```

```text
WindowSizeY=1080
```

### `WindowTitle`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `WindowTitle` | text | project name | Nonblank title, embedded equals signs allowed |

```text
WindowTitle=Orbit
```

```text
WindowTitle=Orbit = Test
```

### `AllowMultipleInstances`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `AllowMultipleInstances` | bool | true | true or false. False requests activation of an existing instance |

```text
AllowMultipleInstances=true
```

```text
AllowMultipleInstances=false
```

### `AppIcon`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `AppIcon` | virtual path | absent | Readable PNG under Assets, ≤256 × 256 for Windows export. Load failure can stop startup |

```text
AppIcon=/ui/logo.png
```

```text
AppIcon=/ui/icon.png
```

### `PresentMode`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `PresentMode` | enum | renderer default | Fifo, Mailbox or Immediate presentation request |

```text
PresentMode=Fifo
```

```text
PresentMode=Mailbox
```

### `Reflex`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `Reflex` | enum | renderer default | Off, On or Boost latency request |

```text
Reflex=Off
```

```text
Reflex=Boost
```

### `FogQuality`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `FogQuality` | enum | Medium | Off, Low, Medium or High. Device-wide [volumetric fog quality](../rendering/volumetric-fog.md#fogquality) |

```text
FogQuality=Low
```

```text
FogQuality=High
```

### `[splash]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `enabled` | bool | false | Play when items exist |
| `skip` | string | all | all skips remaining items, one advances, none prevents skipping |
| `preload_scene` | bool | false | Load in background during playback |
| `show_in_start_scene` | bool | false | Preview in editor Play for start scene |
| `items` | table array | empty | ≤32 ordered items, validated even when disabled |

### `[[splash.items]]`

Use virtual paths, RGB and position arrays of floats, float angles, scale and times, string effects and a boolean mute flag. Invalid items reject the manifest.

| Key | Values and default |
|---|---|
| `path` | Required virtual PNG image or MP4, M4V or MOV video path. |
| `background` | Three RGB numbers in 0–1, default black `[0.0, 0.0, 0.0]`. |
| `scale` | Screen-fit multiplier, greater than 0 through 10, default 1.0. |
| `position` | Offset of the item centre from the window centre in half-window units, each −1 to 1, Y down: ±1 puts the centre on the window edge, so `0.5` moves it by a quarter of the window. Default `[0.0, 0.0]`. |
| `rotation` | Finite degrees, default 0.0. |
| `appear`, `exit` | Each accepts `"none"`, `"fade"` (default) or `"zoom"` (80% to full size on entry, reversed on exit). |
| `appear_seconds`, `duration_seconds`, `exit_seconds` | Each 0–60 seconds, defaults 0.5, 2.0 and 0.5. Images use their sum. Video uses its own length with transitions overlaid. |
| `mute` | Boolean, default false. Mutes video audio. |

## Examples

Use a minimal `bootstrap.rves` and append the following TOML to the manifest after adding `Assets/ui/logo.png`.

```text
WindowTitle=Orbit
```

```toml
[splash]
enabled = true
[[splash.items]]
path = "/ui/logo.png"
```

For a single-instance game with an intro, replace both examples and add `Assets/ui/intro.mp4`.

```text
WindowSizeX=1920
WindowSizeY=1080
WindowTitle=Orbit
AllowMultipleInstances=false
AppIcon=/ui/logo.png
PresentMode=Fifo
Reflex=Off
```

```toml
[splash]
enabled = true
skip = "one"
preload_scene = true
show_in_start_scene = true
[[splash.items]]
path = "/ui/logo.png"
background = [0.1, 0.1, 0.1]
position = [0.0, -0.1]
rotation = 0.0
appear_seconds = 0.3
exit = "fade"
scale = 0.5
appear = "zoom"
duration_seconds = 1.0
[[splash.items]]
path = "/ui/intro.mp4"
mute = true
exit_seconds = 1.0
```

## Pitfalls

A supported video extension does not guarantee that the operating system can decode the stream. Test the packaged game on each target.

## See also

[Project settings](settings.md) · [Building and shipping](../build/README.md)
