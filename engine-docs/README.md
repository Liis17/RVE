# RVE Engine Documentation

This is the user documentation for the RVE game engine and its SDK. It describes everything a
game developer (or an AI coding agent) can use without the engine source code: the editor,
project and asset file formats, the Lua and Rust scripting APIs, and the tools that build and
ship a game.

The documentation is shipped with every SDK release:

- Windows: `docs/` next to `rve-editor.exe`.
- macOS: `RVE Editor.app/Contents/Resources/docs/`.

The pages describe the engine version of the SDK they ship with.

## Where to start

1. [Getting started](getting-started/README.md) — install the SDK, create a project, run it.
2. [Scripting](scripting/README.md) — write gameplay code in Lua or Rust.
3. [Building and shipping](build/README.md) — package a release with `rve-build`.

## Sections

| Section | Contents |
|---|---|
| [Getting started](getting-started/README.md) | SDK layout, first project, the edit–play–build loop |
| [Project](project/README.md) | Project layout, `project.rveproject`, `bootstrap.rves`, splash screens, virtual paths |
| [Editor](editor/README.md) | Editor panels and workflows, Play mode, the editor MCP server for agents |
| [Scripting](scripting/README.md) | Script lifecycle, Lua API reference, Rust SDK reference, saves |
| [Scenes](scenes/README.md) | Scene files, objects and components, characters, prefabs, assets, animation, terrain, navigation, splines, ribbons and trails |
| [Rendering](rendering/README.md) | Renderer settings, materials and shaders, post-processing, screen shaders, cameras |
| [Physics](physics/README.md) | Colliders, rigid bodies, physics materials, queries |
| [Audio](audio/README.md) | Sounds, sound events, mixing, spatial audio, acoustics |
| [Input](input/README.md) | Keyboard, mouse, gamepads, haptics |
| [UI](ui/README.md) | Game UI files (`.rveui`), widgets, UI scripting |
| [Console](console/README.md) | Developer console and its commands |
| [Networking](networking/README.md) | Multiplayer, replication, the dedicated server |
| [Building and shipping](build/README.md) | `rve-build`, release layout, RVEPAK archives, player and server executables, crash reports |

## Conventions

- Paths such as `Assets/Textures/stone.png` are relative to the project directory unless a page
  says otherwise. Asset references inside project files use virtual paths, described in
  [Project](project/README.md).
- Code blocks are tagged with their language: `lua`, `rust`, `toml`, `text` (file formats and
  command output) and `sh` (shell commands).
- "Windows" means Windows x64 with a Vulkan driver; "macOS" means macOS on Apple Silicon with
  MoltenVK. A feature available on only one platform says so.
