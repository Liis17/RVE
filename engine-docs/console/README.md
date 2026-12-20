# Developer console

Use the overlay to inspect logs and run commands while playing.

## Concepts

The overlay accepts commands in Play. The docked log view displays output.

- [Commands and logging](commands.md) covers the built-ins, script registration and log levels.

## Reference

Press physical Backquote in the development player or over the editor Game view without a modal dialog. Escape or Backquote closes the overlay. While open it captures gameplay input. The docked Console is a separate log view. The overlay covers the upper 45% of its view. Use PageUp/PageDown to scroll, Tab to complete the common prefix, Up/Down for suggestions or history and Enter to submit. Prefix matches precede substring matches. History retains 100 nonempty entries and suppresses consecutive duplicates.

## Examples

From the directory containing the project folder `game`, build a player with the console for testing.

```sh
rve-build build game --output debug-game --debug
```

For distribution omit `--debug`. This removes the developer console from the player.

```sh
rve-build build game --output release-game
```

## Pitfalls

There is no runtime switch to restore a compiled-out overlay. Editor script commands require Play. The headless server has no graphical overlay.

## See also

[Commands](commands.md)
