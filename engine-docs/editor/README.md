# Editor

Start with the workspace tour or jump to a task.

## Concepts

Project files are shared. Layout and editor preferences belong to the current user.

## Reference

### Workflow guides

- [Tree Generator](tree-generator.md) creates and previews procedural tree models.
- [Editor workspace](overview.md) — Launch options, exit codes and workspace tour.
- [Projects and assets](projects.md) — Create, repair and reopen games, import assets and recover scenes.
- [Scene editing and Inspector](scene-editing.md) — Hierarchy, Inspector, transforms, script bindings and undo.
- [Shortcuts and Scene navigation](shortcuts.md) — Keyboard, pointer, trackpad and numpad controls.
- [Prefab editing](prefabs.md) — Instances, overrides and prefab lists.
- [Terrain generation](terrain-generation.md) — Preview, generate, import heightmaps and apply rules.
- [Real-world terrain](real-world-terrain.md) — Import GeoTIFF heights and OpenStreetMap roads, forests and water.
- [Terrain chunks](terrain-tools.md) — Create terrain and edit the chunk grid.
- [UI Editor](ui-editor.md) — Design and attach a canvas.
- [Project Settings and controller presets](project-settings.md) — Game identity, collisions, Steam, splash screens and pad presets.
- [Play, logs and profiling](play-mode.md) — Embedded and separate Play, networking, logs and Profiler.
- [Build a player](building-from-editor.md) — Release and Debug exports with optional server.
- [Editor Settings](preferences.md) — Appearance, external tools, project cache and versions.
- [Connect an agent to the editor](mcp-server.md) — Connect and authorize an agent.
- [MCP tool reference](mcp-tools.md) — All 55 calls, arguments, results and examples.

## Examples

### Open a game

1. Choose **File → Open Project…** and select Orbit.
2. Double-click main.rvescene in **Project** and check **Hierarchy**.

```text
Orbit/Assets/scenes/main.rvescene
```

### Keep a practice copy

1. Choose **File → Save As…** and save practice.rvescene beside main.rvescene.
2. Move Cube in **Inspector** and choose **File → Save**. Both scenes remain on disk.

```text
Orbit/Assets/scenes/main.rvescene
Orbit/Assets/scenes/practice.rvescene
```

## Pitfalls

Play can show changes that have yet to reach disk. Save before exporting.

## See also

[SDK documentation](../README.md)
