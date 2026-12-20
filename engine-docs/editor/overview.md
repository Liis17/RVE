# Editor workspace

Start the editor to create a game or open a project directory. Work in Scene and check the camera output in Game.

## Reference

```text
rve-editor [--project <dir>] [--scripts <library>] [--mcp]
```

| Argument | Meaning when supplied | Omitted |
|---|---|---|
| `--project` | Directory containing `project.rveproject`. Startup reads project and bootstrap settings. | Start screen with recent projects |
| `--scripts` | Existing heavy script library file for this run | Use project script configuration |
| `--mcp` | Enable the local server for this run | Use saved preference |

Use each option once. Unknown options, missing values, duplicate flags and startup configuration failures exit with 2. Window or application failure exits with 1. Normal exit returns 0.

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

**Start from scratch.** Run `rve-editor`, choose **New Project**, enter `OrbitLab`, choose an existing parent directory and click **Create**. Open the generated main scene in Project if needed. Select Cube and press F.

**Resume a project with an agent.** From the parent directory run `rve-editor --project OrbitLab --mcp`. Check the project in Project Settings and configure the agent in [MCP settings](mcp-server.md). Close with **File → Exit**.

## See also

[Projects](projects.md) · [Shortcuts](shortcuts.md) · [Preferences](preferences.md)
