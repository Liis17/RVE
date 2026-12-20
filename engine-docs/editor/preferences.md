# Editor Settings

Open **Edit → Editor Settings…** for personal preferences and diagnostics. Game settings live in [Project Settings](project-settings.md).

## Concepts

Appearance settings persist in the personal settings.json file. Cache operations act on generated data for the current project.

## Reference

### Settings tabs

| Tab | Controls |
|---|---|
| MCP | Enable local MCP server, port, status, token Copy and Regenerate, Copy connection command, Edit scene, Write assets, Control Play, Build and Apply. See [connection details](mcp-server.md) |
| External Tools | Code Editor defaults to Auto, preferring Visual Studio Code among detected applications and falling back to the system default. Choose System default or a detected editor explicitly. Open in Editor uses this choice for Lua scripts, shaders and materials |
| Appearance | Accent color and Active panel border color default to theme colors. Reset clears an override. Active panel border ranges from 1 to 6 px, default 2. On Windows choose Solid (default), Mica or Acrylic for Window backdrop and restart |
| Cache | Inspect the project volume and managed caches for Rust script builds, downloaded dependencies, compressed blocks, packed models and prepared audio. Refresh measures again. Clear removes one cache and Clear All removes managed caches |
| Libraries | Inspect Steam Input interface (ISteamInput006), steamworks-sys package version, required Steam Audio SDK (4.8.1), RVE workspace versions, SDL3 and direct dependency versions |
| About | Read editor version, OS, architecture, component versions and Script ABI. Copy versions prepares diagnostic text |

Window size, recent projects, dock layout, pinned tabs, the toolbar Process toggle and **Edit → Scene Navigation** are also remembered. Use **Window → Reset Layout** to restore the panel arrangement.

## Examples

### Highlight focus

1. Open **Edit → Editor Settings… → Appearance**. Set **Active panel border** to 4 px.
2. Click **Scene**, then **Inspector**. Check that the border follows focus. The saved field is shown below.

```json
{"focus_border":4.0}
```

### Restore the standard width

1. Set **Active panel border** to 2 px in **Appearance**.
2. Click **Reset** beside **Active panel border color**. Check the corresponding settings.json fields.

```json
{"focus_border":2.0,"focus_border_color":null}
```

**Open a script externally.** Choose System default under External Tools. In the starter project select `Assets/scripts/jump.lua` and use Open in Editor. To target a particular detected application, select it and reopen the file.

**Investigate a build issue.** Stop Play and wait for jobs to finish. Open Cache, Refresh and inspect Rust scripts build usage. Clear that cache to force regeneration on the next compile. If the error persists, use About → Copy versions and check the corresponding entry under Libraries.

## Pitfalls

Disk usage is an estimate based on logical sizes. Unreadable files can make it partial. Clearing downloaded dependencies can require downloading them again. Libraries includes tools and other platforms, so a listed library need not be loaded by the current game.

## See also

[Navigation](shortcuts.md) · [Building](building-from-editor.md)
