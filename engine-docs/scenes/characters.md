# Native player and NPC controllers

Use **Player Controller** for a playable character with a camera. Use **NPC Controller** for a character that takes orders from a script. Both use the same native Rust movement and pose system. Walking, jumping and camera control work without a Lua script. The player has no NPC behavior.

## Create a character

1. Open a scene with a floor [collider](../physics/simulation.md). Right-click empty space in **Hierarchy** and choose **Player Controller**. The command is also available under **GameObject**.
2. Select the new root. Its position is the capsule center. For a floor at Y = 0, keep the default Y = 0.86 m. Move the root clear of walls and other actors.
3. Save and enter Play. Focus **Game**, walk forward and press **V** to see the body in third person. The first player's camera becomes active. For another player, activate its Camera child to give it local input.
4. Stop Play and create **NPC Controller** the same way. It comes with Vision and Hearing. It stays idle until a script gives it movement or navigation commands.

Each command creates a root with a physics capsule and a Mika child with Mesh Renderer and Animator. Only the player also gets a Camera child. The editor copies missing files to `Assets/Characters/Mika/` and reuses existing files. Undo removes the scene edit. The shared files and project input settings remain available to other scenes.

## Player controls

Creating a player adds missing actions to the project's default input context, creating `game` for an empty configuration. Existing bindings, including empty slots, take precedence. An action with the wrong kind prevents creation.

| Action | Keyboard and mouse | Gamepad |
|---|---|---|
| `PlayerMove` | W, A, S, D | Left stick |
| `PlayerLookMouse` | Mouse motion while locked | — |
| `PlayerLookStick` | — | Right stick |
| `PlayerRun` | Hold left Shift | Hold left stick button |
| `PlayerCrouch` | Left Ctrl or C to toggle | East |
| `PlayerJump` | Space | South |
| `PlayerView` | V to toggle first and third person | North |
| `PlayerReleaseCursor` | Escape | — |
| `PlayerCaptureCursor` | Left click | — |

The first three actions use `vector2`. The rest use `button`. Edit the [project input settings](../project/settings.md#input) to change defaults. Keep these names in every context that should drive the player. Missing actions produce no input. For per-user changes, [rebind a slot](../input/keyboard-and-mouse.md#user-bindings) or reset to project defaults. Mouse motion uses degrees per pixel. Stick input uses a turn rate of 180 degrees per second at full deflection.

## Inspector and scene fields

A character root needs `[objects.character_controller]` and exactly one of `[objects.player_controller]` or `[objects.npc_controller]` for native movement. Keep it non-static, without a parent, collider or rigid body. The editor sets radius to 0.43 m, cylinder height to 0.84 m, step height to 0.24 m, snap distance to 0.20 m and skin to 0.01 m. Use character commands for these roots. Direct physics movement, jump and capsule replacement from scripts are rejected.

### Shared movement

Edit the root's **Movement**, **Jump and fall** and **Step length** groups. In a scene file these fields belong to the controller's `locomotion` table. Values are finite and positive except that `jump_windup` can be zero.

| Fields | Defaults | Effect |
|---|---|---|
| `walk_speed`, `run_speed`, `crouch_speed` | 2.325, 4.83, 0.83 | Horizontal speeds in m/s |
| `acceleration`, `braking`, `turn_speed_deg` | 28, 36, 620 | Acceleration and braking in m/s², turn limit in degrees/s |
| `crouch_height_ratio`, `crouch_time` | 0.50 / 0.84, 0.35 | Fraction of cylinder height retained, at most 1, and transition time in seconds. A low ceiling blocks standing up |
| `jump_windup`, `jump_speed` | 0.105, 4.35 | Delay in seconds and upward speed in m/s |
| `gravity`, `terminal_speed`, `heavy_landing_speed` | 12.5, 9, 6 | Downward acceleration in m/s², fall speed limit and heavy landing threshold in m/s |
| `walk_step_length`, `run_step_length`, `crouch_step_length` | 1.05, 1.65, 0.55 | Metres from one footfall to the next. Actual travel drives step timing |

You can measure separate diagonal and sideways clips on any replacement rig. Each pair contains speed in m/s followed by the distance in metres between opposite footfalls. Provide all three pairs for each table you add. Values must be finite and positive. When either table is present, running must be faster than walking in every direction, including straight travel. The controller interpolates in body space between 0°, 45° and 90°. Left and right share the same measurements, as do forward and backward. An omitted table uses the straight settings.

```toml
[objects.player_controller.locomotion.diagonal]
walk = [1.33, 0.532]
run = [2.82, 0.846]
crouch = [0.80, 0.454]

[objects.player_controller.locomotion.sideways]
walk = [1.02, 0.34]
run = [2.04, 0.544]
crouch = [0.65, 0.325]
```

### Player camera

`camera` names a separate direct child with a [camera component](../rendering/cameras.md). The default ID is `camera` if the field is omitted. The generated camera starts with the pointer hidden and locked. **View** (`mode`) selects `first_person` (default) or `third_person` on that same camera. Only the active player's view takes local input. In third person you can orbit while standing still.

| Inspector | Scene field | Default |
|---|---|---|
| Sensitivity | `sensitivity` | 0.115 degrees/pixel |
| Initial pitch | `initial_pitch_deg` | 7 degrees. Use −89 to 80. Negative angles look down. The camera keeps subsequent input when changing views. |
| First person | `first_person_offset` | [0, 1.52, -0.135] m |
| Third person | `third_person_offset` | [0, 1.01, 0] m |
| Distance | `third_person_distance` | 2.45 m |
| Probe radius | `camera_radius` | 0.265 m |
| Return speed | `camera_return_speed` | 9 per second |

Offsets start at the standing feet, with −Z forward at zero yaw. Crouching lowers the view. The third-person camera sweeps a sphere from the pivot, moves inward immediately at an obstacle and returns smoothly when clear. Use finite offsets and positive values for distance, sensitivity, radius and return speed.

During a cutaway with a different active camera you can turn a stationary player towards a prop by setting the root's Y rotation each update. The motor still respects `turn_speed_deg`. The original camera keeps its viewing direction when reactivated. The head follows the body during a cutaway unless you supply a look target.

The controller adjusts the tempo of motion matching as you move. A one-shot clip such as picking up a cup retains its own speed even while the character slows to a stop. Chain it back to the profile's matching motion using `then`. The script's `set_animation_speed` multiplier applies to both.

### NPC navigation

Bake a [navigation mesh](navigation.md) for the scene. Use world positions at ground level. **Arrival radius** (`arrival_radius`, 0.2 m) controls proximity to a goal. **Repath interval** (`repath_interval`, 0.25 s) limits how often a moving goal can trigger another search. Both must be positive.

When a navigation tile is still loading, the NPC waits for the original path request to finish. If the target moved, the NPC checks its new position before reporting arrival. A missing map or a permanent read error ends the command with a failure.

A script chooses a destination, a repeating patrol with waits, or an object to chase. Vision and Hearing never start or switch these commands. Read the status and events in [Lua](../scripting/lua/characters.md) or [Rust](../scripting/rust/characters.md).

| Situation | What to expect |
|---|---|
| No command or following a path | Idle or moving |
| Reached a destination | Arrival ends a single trip |
| Reached a patrol point | A stop event, then a wait before the next point. The route wraps |
| Caught up with a target | Arrival on entering reach. Chase stays active and can resume movement |
| Reached only the accessible end | Partial completion. The requested point remains unreachable |
| No usable mesh or path query failed | Failure with a reason, such as unavailable navigation or start off mesh |
| Chase target disappeared or became inactive | Target lost |
| Stopped or superseded an active command | Stopped or replaced event |

The mesh describes static geometry. A moving obstacle can still block the capsule.

### Independent sensors

Use **Add Component → Vision** or **Hearing** on any object, including a stationary observer. Both sample on the CPU without a GPU or a rendered frame. Range is in metres and interval in seconds. Both must be positive.

| Table | Defaults and behavior |
|---|---|
| `[objects.vision]` | `range = 15`, `interval = 0.1`, `angle_deg = 90` (greater than 0, at most 360), local `eye_offset = [0,0,0]` (the generated NPC uses [0,0.6,0]). The cone faces local −Z. Register each target from a script. `occlusion = true` tests the line of sight against physics geometry |
| `[objects.vision]` detection | `crouch_multiplier = 0.25` and `shadow_multiplier = 0.4` reduce detection range. Motion increases visibility in shade according to `speed_sensitivity = 1` (nonnegative). Light is estimated from scene lights and physics rays. Watch for appearance and loss |
| `[objects.hearing]` | `range = 20`, `interval = 0.1`, `threshold = 1` (positive), `occluded_multiplier = 0.35`. Listens for footsteps, jumps, landings and script-emitted noises. Obstacles attenuate strength. The source ignores its own noise |

All sensor multipliers are in [0, 1]. Playing audio alone does not emit a gameplay noise.

## Replace Mika

Mika is a placeholder with one outfit, one skeleton and 29 clips. **Animation** on the root shows the model object and motion. You can edit **Rig height** and **Brace motion** there. To replace them, edit the scene or prefab with Play stopped.

1. Declare your model and clip paths in `[[assets]]`. Update the model child's `mesh_renderer.model` and [Animator](animation.md) `clips`. Keep the child's origin at the soles. Use unit scale on the root and model.
2. In the controller's `profile` table, set `model` to the direct child's object ID. Set `motion` to a matching entry on that child (default `locomotion`). Omitting `model` allows a capsule without a visual model.
3. Update `matching.bones` and every candidate's clip name, model-space velocity and tag. Mika uses both feet and the pelvis for matching. Use `stand` for idle, walk and run, `crouch` for low idle and crouched travel, and `air` for launch and fall. Keep `brace` as a separate motion for wall contact, or set `profile.brace = ""` to disable that layer while keeping hand and palm corrections.
4. Map bone names in the profile. Use left then right for `feet`, `hands`, `palms`, `blink`, `gaze`, `brow` and `smile`. Map `pelvis`, `spine`, `head`, `jaw` and `hem` individually. `hair` runs from base to tip. Missing procedural bones skip their correction. A missing matching bone or clip can disable the matching motion.
5. Set `yaw_offset_deg` for the exported forward axis. Mika faces +Z and uses 180 degrees. Set `rig_height` to the positive standing height in metres (Mika uses 1.713). Adjust the capsule, camera, speeds and step lengths separately.

For one-second walk cycles, use `walk`, `run` or `crouch` followed by an underscore and `f`, `fr`, `r`, `br`, `b`, `bl`, `l` or `fl`. For example, `walk_fr` moves diagonally forward and right. These names let foot placement follow clip time. Other names use the step phase.

### Measure replacement legs and add secondary motion

For a rig with different proportions, measure the standing hip and ankle heights above the ground. Sum the thigh and shin bone lengths for `length`. All three values are positive finite metres within `rig_height`. The ankle must be below the hip. With these measurements the solver uses the actual walk-to-run blend to lift the feet, even on short sideways running cycles. Without them the original Mika proportions and cycle-length curve apply.

```toml
[objects.player_controller.profile.leg]
hip_height = 0.877
ankle_height = 0.082
length = 0.800

[[objects.player_controller.profile.springs]]
bone = "Fringe"
frequency_hz = 2.7
gain = 0.35
limit_deg = 6.0
```

Each optional spring adds a damped rotation to one bone as the character accelerates, turns or lands. Use a unique bone outside the other procedural channels. Set `frequency_hz` to 0.5–10, `gain` to 0–4 and `limit_deg` above 0 and at most 90. You can set individual names to `""` in `jaw`, `hem`, `palms`, `hair`, `blink`, `gaze`, `brow` and `smile` to omit those corrections. Keep the required pelvis, spine, head, foot and hand mappings. For NPCs replace `player_controller` with `npc_controller` in the examples.

For multiple skinned meshes on one character, follow [pose inheritance](animation.md). Keep the matching motion on the source model.

### Pose and first-person limits

Foot placement and one bracing hand use physics rays while grounded. The two-bone solver needs two parents above each foot or hand and clamps unreachable targets. Check reach, stairs and wall contacts on a different rig. Facial rotations use the parent bone's axes.

Split the head and hair into separate skinned parts from the body. The active first-person camera hides a whole part only when **all** nonzero skin weights belong to `profile.head` or its descendants on that player's model. Mixed parts remain visible. Hidden parts still participate in shadow passes. The usual material rules apply, so `Blend` parts cast no shadow. Third person and other characters retain the head.

## Examples

### Adjust a generated NPC

Edit these existing tables on the NPC root. Keep the generated profile and model child.

```toml
[objects.npc_controller]
arrival_radius = 0.35
repath_interval = 0.5

[objects.npc_controller.locomotion]
walk_speed = 1.8
walk_step_length = 0.85
```

### Adapt a profile to another rig

On a player root with a model child named `visual`, replace the existing `profile` table. This example assumes a 1.8 m model facing −Z, a matching entry named `travel` and no separate brace motion. Update the matching bones on the child too. Omitted fields keep Mika's default names.

```toml
[objects.player_controller.profile]
model = "visual"
motion = "travel"
brace = ""
rig_height = 1.8
yaw_offset_deg = 0.0
pelvis = "Hips"
head = "Skull"
feet = ["LeftFoot", "RightFoot"]
hands = ["LeftHand", "RightHand"]
```

### Make a reusable guard

Create an NPC in the scene, then use **Hierarchy → Create Prefab** to [save the hierarchy as a prefab](../editor/prefabs.md). Include the model child. Register it as a [fast or heavy prefab](prefabs.md) and spawn it when ready. Each copy animates independently in Play and the player. A player hierarchy includes a camera, so place it as a scene instance instead of spawning it.

## Pitfalls

When replacing a clip, remove its old path from the Animator clip list as well as the matching candidates. The build keeps referenced files. See [automatic character assets](../build/archives.md#automatic-character-assets) for the rules.

## See also

[Physics capsule](../physics/simulation.md#character-controller) · [Animation](animation.md) · [Lua commands](../scripting/lua/characters.md) · [Rust commands](../scripting/rust/characters.md)
