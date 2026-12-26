# Characters

Explore a training yard with two native controllers. The player starts facing north (−Z). The guard watches you from the right and waits for a command. Seeing or hearing you never starts a chase.

Run these commands from `build/` in the repository root with Python 3 and Cargo.

```sh
python ../examples/characters/prepare.py
cargo run -p rve-build -- check characters
cargo run -p rve-player -- --project characters
```

The script assembles `build/characters` from this example, the editor's Mika model and 29 motion clips, the New Project cube and the bevelled block from Sword Effects. Running it again leaves an identical project untouched. If you edited the copy, use `--output <empty-directory>` and point the player at that directory.

## Try it

Walk with **WASD**, look with the mouse, hold **Left Shift** to run and press **Space** to jump. **C** or **Left Ctrl** toggles crouch. **V** switches between first and third person. **Esc** releases the cursor and a left click captures it again.

| Key | What happens |
|---|---|
| **F** | Toggle the guard's smile and gaze. Try this before moving. |
| **P** | Walk the guard around the four white squares with a pause at each one. |
| **H** / **X** | Chase the player at a run / stop the guard. |
| **N** / **M** | Spawn a second guard patrolling the teal line on the right / remove that guard. |
| **O** | Log the first guard's state, visibility, distance, light and effective sight range. |
| **B** / **G** | Emit a perception signal at the player / the first white square on the right. |

Open the development console with **Backquote** to see sight changes, navigation events and signals the guard heard. Close it before using the controls. Try **B** near the guard, then again behind the coral wall. These signals do not play audio.

On the left, climb the six steps or take the teal ramp to the same landing. Crouch under the amber beam. On the right, push the small amber crate or jump up the two fixed crates.

## Where to look

`Assets/scripts/yard.lua` sends commands to `npc` and the spawned `/prefabs/npc.rveprefab`. The native `player_controller` handles movement and camera input. The inactive camera named **Yard overview** frames the course.

`Assets/scenes/main.rvenav` is baked for the standing capsule. After changing static colliders or navigation settings, save the scene, stop Play, clear the selection and choose **Scene → Navigation → Bake Navigation** in the Inspector. Keep the updated scene and its adjacent `.rvenav` together. The check command validates inputs without rebaking.
