# Editor workspace

Start the editor to create a game or open a project directory. Work in Scene and check the camera output in Game.

## Concepts

Launch options apply to one process. The Project tab shows the Assets tree of the current game.

## Reference

### rve-editor

```text
rve-editor [--project <dir>] [--scripts <library>] [--mcp]
```

| Argument | Meaning when supplied | Omitted |
|---|---|---|
| `--project` | Directory containing `project.rveproject`. Startup reads project and bootstrap settings. | Start screen with recent projects |
| `--scripts` | Existing heavy script library file for this run | Use project script configuration |
| `--mcp` | Enable the local server for this run | Use saved preference |

Use each option once. Unknown options, missing values, duplicate flags and startup configuration failures exit with 2. Window or application failure exits with 1. Normal exit returns 0.

### --project

`rve-editor --project OrbitLab` opens the game directory. Pass a directory path, including quotes around spaces. A scene file cannot substitute for the project directory.

### --scripts

`rve-editor --project OrbitLab --scripts OrbitLabScripts.dll` selects a compiled library for Inspector schemas and Play. Supply a library compatible with the editor platform and Script ABI. A manual library bypasses automatic script builds. Rebuild it externally after changing Rust scripts.

### --mcp

`rve-editor --mcp` takes no value. Check the MCP tab for listener errors and configure a token before connecting. This flag does not grant write permissions.

### Workspace tabs

Use **Window** to reopen tabs, drag tabs to arrange the workspace, pin tabs you want to keep and choose **Reset Layout** to restore the default arrangement.

| Tab | What to do there |
|---|---|
| Project | Browse Assets, import files, open documents |
| Hierarchy | Select and parent objects |
| Inspector | Edit the active object or selected asset |
| Scene / Game | Navigate and manipulate objects / check camera output |
| Scene Assets / Project Prefabs | Maintain scene dependencies / heavy prefab registrations |
| Material Preview | Inspect the selected material under preview lighting |
| Project Settings | Configure identity, startup, tags, layers, collisions and splash screens |
| UI Editor / Pad Presets | Edit canvas documents / controller effects |
| Console / Profiler | Inspect diagnostics and commands / compare rendering and simulation timings |

## Examples

### Start with a project

1. Run the command below from the game directory’s parent.
2. Choose **Window → Hierarchy**, select Cube and press F.

```sh
rve-editor --project OrbitLab
```

### Override the script library

1. On Windows, place a compatible OrbitLabScripts.dll beside the project directory. Launch from that parent directory.
2. Check **Console** for loading errors and **Edit → Editor Settings… → MCP** for listener status.

```sh
rve-editor --project OrbitLab --scripts OrbitLabScripts.dll --mcp
```

**Start from scratch.** Run `rve-editor`, choose **New Project**, enter `OrbitLab`, choose an existing parent directory and click **Create**. Open the generated main scene in Project if needed. Select Cube and press F.

**Resume a project with an agent.** From the parent directory run `rve-editor --project OrbitLab --mcp`. Check the project in Project Settings and configure the agent in [MCP settings](mcp-server.md). Close with **File → Exit**.

## Pitfalls

Check Console for library load errors. Reopening a tab does not reload its document from disk.

## See also

[Projects](projects.md) · [Shortcuts](shortcuts.md) · [Preferences](preferences.md)
