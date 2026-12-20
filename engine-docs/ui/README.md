# Game UI

A canvas displays a tree of elements from a TOML document. Attach a canvas to an object or open a preloaded document from a script.

- [Documents and layout](rveui-format.md) covers scene wiring, assets, scaling, navigation and layout groups.
- [Widgets and styles](widgets.md) gives the visual and interactive properties, defaults and limits.
- [Scripting UI](scripting-ui.md) covers Lua and Rust handles, mutations and events.
- [Developer console](../console/README.md) describes the development overlay.
- [Project settings](../project/README.md) covers splash screens.

## Reference

Video playback is available for splash items. A canvas image requires PNG. There is no video widget or game script playback API. Splash movies use `.mp4`, `.m4v` or `.mov` with platform decoding through Media Foundation on Windows and AVFoundation on macOS. Test the encoded video and audio on both platforms. A container extension alone does not guarantee decoder support. Failed media loads are skipped with a diagnostic.

## Examples

For a static splash put `logo.png` under `Assets` and add this to `project.rveproject`.

```toml
[splash]
enabled = true
[[splash.items]]
path = "/logo.png"
```

For a movie followed by the logo add `intro.mp4` alongside it and use this sequence instead.

```toml
[splash]
enabled = true
[[splash.items]]
path = "/intro.mp4"
[[splash.items]]
path = "/logo.png"
duration_seconds = 2.0
```
