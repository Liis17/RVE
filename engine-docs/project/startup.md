# Startup

Use `bootstrap.rves` for initial window settings and `project.rveproject` for the splash sequence.

## Reference

### bootstrap.rves

Place this plain text file beside the project manifest. Use one case-sensitive `Key=Value` per line. Blank lines are ignored and surrounding whitespace is trimmed. Unknown or duplicate keys, missing separators and invalid values cause a line-numbered error. The runtime uses defaults for a missing file. Keep it present for export.

| Key | Values and default |
|---|---|
| `WindowSizeX`, `WindowSizeY` | Positive u32 width and height, independently defaulting to 1280 and 720. |
| `WindowTitle` | Nonblank text, default project name. Can contain equals signs. |
| `AllowMultipleInstances` | `true` by default. `false` requests activation of an existing instance on a second launch. |
| `AppIcon` | Optional virtual path to a PNG icon in Assets. For Windows export use at most 256 × 256 pixels. An unreadable icon can stop startup. |
| `PresentMode` | `Fifo`, `Mailbox` or `Immediate` presentation request. Omitted leaves the renderer default. |
| `Reflex` | `Off`, `On` or `Boost` latency request. Omitted leaves the renderer default. |

### Splash screens

`[splash] enabled` defaults to false. Playback needs at least one item. `skip` defaults to `"all"` (skip the remainder), `"one"` advances one item and `"none"` disables skipping. `preload_scene = false` loads after playback. Set true for background loading. `show_in_start_scene = false` suppresses splash playback in editor Play. Enable it to preview when playing the start scene.

Append at most 32 ordered `[[splash.items]]` tables, empty list by default. Validation also applies to disabled sequences.

| Key | Values and default |
|---|---|
| `path` | Required virtual PNG image or MP4, M4V or MOV video path. |
| `background` | Three RGB numbers in 0–1, default black `[0.0, 0.0, 0.0]`. |
| `scale` | Screen-fit multiplier, greater than 0 through 10, default 1.0. |
| `position` | Offset from centre in window width and height fractions, each −1 to 1, Y down. Default `[0.0, 0.0]`. |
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
