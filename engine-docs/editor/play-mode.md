# Play, logs and profiling

Use Play for an interactive test. The Process toggle chooses between embedded Game playback and a separate player window.

## Concepts

Play uses the current scene including unsaved scene edits. With no scene or a prefab open, the project start scene is used. Stop returns to editing. Runtime object changes belong to the test session.

## Reference

### Process off

**Process off** (default). Press Play and focus Game. Use Escape to release a captured cursor. Pause toggles simulation and Stop ends the session. Game quit requests end Play.

**Scene during Play**. Game shows the game camera. Scene shows the running world through its own editor camera, without the game camera's post-processing or screen shaders. Fly, orbit, pan and zoom it with the usual [Scene navigation](shortcuts.md#keyboard-and-pointer-controls); this moves neither the game camera nor any object. The game receives keyboard and mouse input only while the pointer is over Game. Holding the right mouse button in Scene releases a captured cursor; click Game to return to it. Object selection and editing stay disabled until Stop. With **Process on**, Scene shows the edited scene, not the separate player's world.

Terrain collision for the starting scene uses the editor's current CPU terrain data. Scenes requested later with `rve.scene.load` read terrain assets from disk. Rendering and collision switch to the same terrain snapshot when the new scene is ready. A failed transition keeps the previous scene. Stop returns to the open document and its undo history. Activation restores chunk collision from that snapshot, and chunk-body-limit warnings appear in Console. Changes to terrain during Play do not rebuild collision: Stop and restart to test them. See [Terrain collision](../physics/terrain-collision.md).

**Navigation mesh**. A scene with a `[navigation]` section uses the `.rvenav` file next to it. If the mesh is missing or was baked from other settings or geometry, Console shows a warning and path queries report that navigation is unavailable. Play does not bake: use [Bake Navigation](scene-editing.md#scene-navigation) before starting. Process Play uses a copy made at start, removed together with the temporary scene. It is accepted only if it matches the scene as edited, including unsaved changes.

**Baked acoustics**. A `.rveacoustics` file next to the scene is used the same way in both modes. If it was baked by an earlier engine version, Console shows a warning at start and reverb is computed in real time: run **Bake acoustics** again.

**Precise positions**. Console shows one warning when a scene or a prefab available for spawning uses [precise positions](../scenes/scene-files.md#precise-positions), and one more for each on-demand prefab that needs them. Play starts as usual. With **Process on** the player reports the same warning.

### Process on

**Process on**. The separate player uses [chunk streaming](../scenes/terrain.md#chunk-streaming). Both modes wait for terrain Save. Embedded Play uses the saved terrain snapshot and streams full chunks around the game camera and moving bodies on large maps. At project start and on a scene change, embedded Play copies any unverified terrain sources into the project's private editor cache before switching scenes. This takes disk space and time proportional to their compressed size. It decodes those chunks as needed. Replacing a source file during a session leaves the active snapshot unchanged. Keep the matching SDK player installed. Press Play to start a separate player. The editor saves dirty terrain before launch and uses temporary snapshots for scene edits and pending prefab registrations. Watch the toolbar for loading, running, stopping, forced termination or exit. Check Console for launch errors, player messages and final status. Stop requests shutdown. A nonresponsive player can be terminated. Embedded Pause, live world queries and editor console commands are unavailable for that process.

### Network

**Network**. Choose Offline for a standalone test. For a network-enabled project, Host uses the project port when blank or an override from 1 to 65535. Client accepts an address and port such as `127.0.0.1:7777`, the host's 64-hex-digit fingerprint and an optional password. **Insecure: no pin** disables fingerprint verification.

### Console

**Console**. Toggle with backquote, filter diagnostics, select text, Copy Logs or Clear. In embedded Play enter a command and press Enter.

### Profiler

**Profiler**. Compare renderer measurements, Scene and Game GPU timings and the embedded Play step. A separate player's simulation is outside the editor's embedded measurements.

## Examples

### Test the saved start scene

1. Save the start scene in Orbit, choose **Network: Offline**, turn **Process** on and press **Play**.
2. Check **Console** and press **Stop**. For a standalone run from the project parent use the command below. It builds configured scripts and launches the saved project without editor controls or unsaved snapshots.

```sh
rve-build run Orbit
```

### Isolate a script build failure

1. Stop Play and save script sources. From the project parent, run the first command to inspect compilation separately.
2. After fixing errors, run the second command for a bounded test. Return to the editor, turn **Process** off and press **Play** to inspect **Profiler**. Embedded Play has no direct CLI equivalent.

```sh
rve-build scripts Orbit
rve-build run Orbit -- --frames 120
```

**Check a script.** Open the starter main scene, leave Process off and choose Offline. Press Play, observe the camera, pause, resume and run `help` in Console. Compare Game and Scene in Profiler, then Stop.

**Watch the game from outside.** Drag the Scene tab beside Game, leave Process off and press Play. Hold the right mouse button in Scene and fly with W/A/S/D: Game keeps its own view. Move the pointer to Game and click it to control the game again.

**Test a connection.** In a networking-enabled project choose Host on port 7777 and start Play. Copy the fingerprint from the host Console. In a second editor with a compatible project select Client, enter `127.0.0.1:7777` and the copied fingerprint, then start Play. Check both logs and stop the client before the host.

### Check which scene will run

For the starter game, check this top-level field in Orbit/project.rveproject. A standalone run loads the configured start scene even if another scene is open in the editor.

```toml
start_scene = "/scenes/main.rvescene"
```

### Test terrain in both Play modes

**Minimal embedded test.** Create Ground with **GameObject → Terrain**. Add a Sphere collider and a Dynamic rigid body to an object at position `[2,3,2]`. Leave Process off and press Play: the body falls onto Ground. Stop, clear Ground's Collides checkbox and start Play again: the body falls through. Undo the checkbox edit after stopping. A mesh renderer is optional for physics; add a model if you want to watch the body.

**Saved scene transition.** Save a terrain scene as `Assets/scenes/terrain.rvescene`, register it as an enabled `[[scenes]]` entry, and save its terrain assets. In another scene attach `Assets/scripts/load-terrain.lua` below, declared in `[[assets]]`, to an object with a Lite Script component. With Process off, start Play and check the transition and terrain collision. Stop, switch Process on and repeat with the matching player installed. The separate player receives saved terrain files; unsaved scene edits use the editor's temporary snapshot.

```lua
local LoadTerrain = {}
function LoadTerrain:on_start()
  rve.scene.load("/scenes/terrain.rvescene")
end
return LoadTerrain
```

## Pitfalls

A failed scripts build or invalid network settings can prevent startup. Check Console before retrying. Save the intended start scene before exporting.

## See also

[Build a player](building-from-editor.md) · [Shortcuts](shortcuts.md)
