# Scene editing and Inspector

Build an object hierarchy in edit mode. The last selected object is active. Inspector and frame selection use that object.

## Concepts

Use **GameObject** to create an empty object, Camera, Directional Light, Point Light, Spot Light, Terrain, Environment, Volumetric Fog or a mesh from an FBX, a glTF (`.gltf`, `.glb`) or a [tree model](../rendering/trees.md). Only one Environment is available. Hierarchy also offers Cube, Pyramid, Sphere and Capsule primitives. First use creates reusable models under `Assets/RVE Primitives/`.

## Reference

### Hierarchy

Select objects in Hierarchy or Scene. Drag a Hierarchy entry onto a parent to organize the subtree. Copy and duplicate include descendants. Deleting a parent also deletes its descendants.

Right-click empty space in Hierarchy for **Player Controller** or **NPC Controller**. See [native characters](../scenes/characters.md) for the generated hierarchy, default controls and model setup.

### Inspector

Use Inspector for name, ID, active state, tag, layer and local Transform. Distinguish a display name from the ID used for references. Mark stationary objects Static. **Apply to children** extends the setting down the subtree. Clearing Static clears descendants. Change prefab static flags in the prefab.

**Position** is in metres relative to the parent. Type values such as `10000000.01` directly: Inspector keeps centimetres at any supported distance and changes only the axis you edit. Leaving a field without typing keeps its value. Text that is not a number or a value outside the supported range keeps the last valid position. On save the editor writes `position` or, when 32-bit floats cannot hold the value, [`position_parts`](../scenes/scene-files.md#precise-positions). Values that exceed the 512 m sector, such as 600.1, usually need `position_parts`; 100.1 and 2000.25 do not.

Console shows one warning when a scene with such positions opens or when the first one appears after an edit. The scene is drawn, edited and simulated exactly, while scripts and networking still use 32-bit coordinates.
### Transform tools

Choose **Move**, **Rotate** or **Scale**. Drag a handle along its axis. **Global** uses world axes and **Local** follows object orientation. **Snap** defaults to steps of 0.5 units, 15 degrees and 0.1 scale. Edit each step in the toolbar (minimum 0.001). Translation and rotation count steps from the grab point. Axis scaling of one object rounds its scale to multiples with a minimum of one step. For a group and for the center handle the shared factor is snapped instead. Handles work with 32-bit offsets, so type exact coordinates in Inspector. Rotating or scaling a single object keeps its exact position.

With several objects selected, all three tools work around the group center: **Rotate** and **Scale** change positions as well as rotation or scale. **Scale** always uses the axes of the active object, also in **Global**. A selected child of a selected parent is transformed only through its parent. If an object is not aligned with the dragged scale axis, its position is exact, but its own scale is approximated along its local axis, because a transform cannot store shear. The center handle has no such limit.
### Add Component

Use **Add Component** for supported components. Existing sections expose fields, asset pickers and removal where permitted. Transform is required. Undo and redo scene edits through Edit. Save after checking Game.

| Inspector area | What to check |
|---|---|
| Camera | Active camera, cursor behavior, camera settings and post-processing assets. Configure anti-aliasing and screen shaders on assigned settings |
| Mesh Renderer and LOD Group | Model, materials and detail levels. Select a material or shader in Project for Material Preview. Orbit by dragging and compare Plane, Cube and Sphere. **Mode** of LOD Group switches between Distance and Screen Size thresholds. Changing it replaces all thresholds with defaults for the new mode |
| Lights and Environment | Choose the light type, adjust illumination and check Game. Use environment settings for the scene background |
| Collider, Rigid Body, Character Controller | Check shape, motion and layer assignment together |
| Player Controller, NPC Controller | Tune movement, jump and step lengths. Set the player's view or the NPC's arrival and path update settings |
| Vision, Hearing | Add independently to any object. Set range and sampling interval, then configure detection or sound attenuation |
| Rigid Body → CCD | Auto checks fast relative motion. On checks any motion. Off allows the body to be a sweep target. Only dynamic bodies initiate checks. |
| Joint | Offered for objects with a Dynamic rigid body. Choose Kind and drag the second object into Connected, or leave None for the world. See [Joint editing](#joint-editing) |
| Spline | Choose Kind, edit the points in the list or press Edit Points to move them in Scene. See [Spline editing](#spline-editing) |
| Spline Mesh and Trail Renderer | Set the material, size and texture scale. See [Ribbons and trails](#ribbons-and-trails) |
| Audio Source, Audio Zone, Acoustic Shape and Acoustic Probes | Assign the clip or sound event, check attenuation and acoustic geometry. Use Bake acoustics after relevant changes |
| Animator and Particle Emitter | Configure clips, markers and blend trees or emitter properties |
| Volumetric Fog | Set the box size, density, opacity, animation and lighting. Keep Quality on Global to follow Project Settings or choose Low, Medium or High for this object. See [volumetric fog](../rendering/volumetric-fog.md) |
| Network Identity and Network Transform | Review network identity and transform replication on networked objects |
| UI Canvas | Choose a saved UI document and check visibility and layer |
| Lua Script / Rust Script | Select a Lua asset or enter the registered Rust script name and click Add. Set declared parameters on the object. Numeric sliders require two distinct finite bounds |

### Joint editing

**Joint** shows the fields used by the selected kind. See [joints](../physics/joints.md) for their meaning.

| Control | Behavior |
|---|---|
| Kind | Fixed, Ball Socket, Hinge, Distance or Spring. Settings of other kinds are kept |
| Connected | Object with a Collider. Drag it from Hierarchy, pick it with the round button or clear it to use the world |
| Anchor | Point in the object's local space |
| Connected Anchor | Off uses the point where Anchor is at the start. On edits a local point of the connected object or a world position |
| Limits, Break Force, Break Torque | The checkbox turns the value on. New limits start at −45° and 45°, break values at 1000 |
| Motor Max Torque | Zero turns the motor off |
| Collide Connected | Allow contacts between the two objects |

Scene draws the joint of selected objects: a cross at each anchor, lines from the bodies through the anchors and the hinge axis. Enable **Colliders** to draw all joints.

Renaming an object ID updates joints that refer to it. Duplicating both objects connects the copies. Pasting an object into a scene without its connected object drops the joint. Deleting an object, or removing its Collider, also removes joints to it in the same Undo entry. Removing the last Dynamic body of a joined pair is rejected until the joint is removed.

For a minimal joint, add Collider and Rigid Body to a cube, then **Add Component → Joint** and press Play: the cube stays in place. For a door, add a post with a Collider, set Kind to Hinge, drag the post into Connected, move Anchor to the edge of the door and enable Limits.

### Spline editing

**Add Component → Spline** creates a Catmull-Rom curve with two points. See [splines](../scenes/splines.md) for the kinds.

| Control | Behavior |
|---|---|
| Kind | Linear, Catmull-Rom or Bezier. The first switch to Bezier creates handles that keep the current shape |
| Closed | Join the last point to the first |
| Length | World length in metres with the scale of the object and its parents |
| Edit Points | Turn point editing in Scene on or off |
| Add | Add a point after the last one |
| + / × | Insert a point in the middle of the next segment / delete the point |
| In / Out | Handles of a Bezier point, as offsets from it |

Scene draws the line of every spline. Turn **Splines** off in **Overlays** to see only those of selected objects. A selected object also shows its points and Bezier handles.

With **Edit Points** on and the Scene tab visible, clicks and drags in Scene act on the points of the active object:

| Action | Result |
|---|---|
| Click a point or handle | Select it. The Move arrows appear at it with any tool chosen. Clicking elsewhere clears the point selection |
| Drag an arrow or plane | Move the point or handle as one Undo entry. Global, Local and Snap work as for objects |
| Drag a Bezier handle | The opposite handle turns with it and keeps its length. Hold Shift to leave it in place |
| Shift+click the line | Insert a point there. A Bezier curve keeps its shape |
| Delete | Delete the selected point. The object is not deleted, even without a selected point |
| Escape | Leave the mode and keep the object selected |

Selecting another object, opening another scene, hiding the Scene tab, choosing a terrain tool, a modal window and Play also leave the mode. The point selection is cleared when the number of points changes, including after Undo and Redo.

### Ribbons and trails

**Add Component → Spline Mesh** draws a [strip along the spline](../scenes/ribbons.md). If the object has no Spline, one with two points is added in the same Undo entry. Scene and Game show the strip at once, also while points are dragged. Removing Spline removes Spline Mesh too.

**Add Component → Trail Renderer** adds a trail. **Source** chooses between Points from a script and Blade. For Blade of a selected object, Scene draws a line between **Blade start** and **Blade end**. Trails grow only in Play, stop with Pause and disappear when Play ends.

Material accepts a Lit `.rvemat`. An empty field gives white Lit. The preview of an object being placed does not show ribbons.

### Mesh particles

In Particle Emitter, set **Render mode** to **Mesh** to emit copies of the model from Mesh Renderer on the same object. Inspector then hides the settings that only affect billboards, shows **Casts shadow** and limits Capacity to 4096. Without a Mesh Renderer the choice is unavailable, and removing Mesh Renderer from such an emitter is rejected with an explanation.

Scene shows an **FX** marker instead of the model. For the **Segment** shape of a selected emitter it also draws the spawn line and its direction. Size keys can be edited in **Size over life**.

For a minimal setup, add Mesh Renderer with a block model and Particle Emitter to one object, then set Render mode to Mesh. For debris on the ground, set Shape to Segment, Gravity Y to −9.81 and enable Collision, then watch it in Game. See [mesh particles](../scenes/components.md#mesh-particles) for material and collision limits.

### Particle emitter wind

In Particle Emitter → Motion, **Wind Influence** edits `wind_influence`: a finite multiplier from 0 to 4, default 0. Zero disables scene wind for this emitter. Each completed drag creates one Undo entry; Redo restores it. The field is unavailable during Play.

For a minimal setup, select an object with Particle Emitter and set Wind Influence to 1 to use the scene wind. For drifting smoke, add Scene Wind with Strength 3, then set the smoke emitter's Wind Influence to 0.5; save and check Game. Undo once restores the emitter's previous influence.

### Scene wind

Clear the object and Project asset selection to show **Scene → Wind** in Inspector.
**Add Wind** adds scene-wide wind; **Remove Wind** removes it. The controls are disabled during Play and are unavailable in prefabs.

| Control | Range | Default |
|---|---|---|
| Direction | 0–360 degrees clockwise from +Z; 360 wraps to 0 | 0 |
| Strength | 0–50 metres per second | 0 |
| Gust Strength | 0–1 | 0 |
| Gust Frequency | 0–4 Hz | 0.5 |

Each completed drag occupies one Undo entry. Add, remove and field edits support Undo/Redo. Save stores `[wind]` in the scene; Play snapshots include unsaved wind settings. Scene and Game frames use the current world's wind, including changes made by scripts during Play. Wind affects vegetation and particle emitters with nonzero `wind_influence`.

### Scene navigation

Clear the object and Project asset selection to show **Scene → Navigation** in Inspector, below wind. **Add Navigation** adds the `[navigation]` section; **Remove Navigation** removes it. The controls are disabled during Play and are unavailable in prefabs.

| Control | Range | Default |
|---|---|---|
| Agent Radius | 0–10 metres | 0.4 |
| Agent Height | 0.1–20 metres | 1.8 |
| Max Climb | 0–5 metres, less than Agent Height | 0.3 |
| Max Slope | 0–89 degrees | 45 |
| Cell Size | 0.05–10 metres | 0.2 |
| Cell Height | 0.01–5 metres | 0.1 |
| Layers | one or more of 32 layers | All |

**Bake Navigation** writes `<scene>.rvenav` next to the scene in the background; **Cancel** stops it. The status line shows the polygon count or the error, and Console receives the same result. Bake again after changing static colliders or terrain: Play warns about a stale mesh and runs without path queries. See [Navigation mesh](../scenes/navigation.md).

## Examples

### Move the starter cube

1. Select Cube in **Hierarchy**. In **Inspector**, change the Y position in **Transform** to 3.
2. Choose **File → Save**. Check the transform under cube in main.rvescene.

```toml
[objects.transform]
position = [0.0, 3.0, 0.0]
```

### Restore the jump binding

1. In a copy of main.rvescene remove the existing Lua binding from Cube.
2. Choose **Add Component → Lua Script**, select jump.lua, set height and duration and save. These values belong under the cube object.

```toml
[[objects.lite_scripts]]
path = "/scripts/jump.lua"
params = { height = 2.0, duration = 0.8 }
```

**Light a prop.** Open the starter scene, create a point light, set position to `(0, 3, 0)` and compare Game with the light enabled and disabled. Undo the last change and save.

**Rebuild the starter script bindings.** In a copy of the starter scene, use objects without the corresponding binding or remove the old bindings first.

1. Select cube. Choose Add Component → Lua Script → `/scripts/jump.lua` from `Assets/scripts`. Set height to 2 and duration to 0.8.
2. Select camera. Choose Add Component → Rust Script, type `Orbit` and click Add. Set radius to 6, height to 2.2 and speed to 20. Save, allow the starter project's scripts to build and run Play.

### Add a steady breeze

Open your scene, clear the selection, click **Add Wind**, set Strength to 3 and save. Run Play to preview wind-responsive vegetation.

### Compare gusts

In the same scene set Direction to 90, Strength to 7, Gust Strength to 0.6 and Gust Frequency to 1.2. Run Play, stop, and undo each completed edit to compare with the previous breeze. Save to keep the chosen settings.

## Pitfalls

Editing assigned camera settings can save the shared file immediately and rewrite TOML formatting and comments. Scene undo cannot be relied on to revert external files. In **Autosave found**, Restore opens recovered work and Discard rejects it. Use Save As to compare with the original.

## See also

[Shortcuts](shortcuts.md) · [Prefabs](prefabs.md) · [Terrain](terrain-tools.md) · [Play](play-mode.md)
