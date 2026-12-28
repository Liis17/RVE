# Shortcuts and Scene navigation

Use Ctrl on Windows and Command on macOS for **Mod**. Numpad view reversal uses physical Ctrl on both platforms.

## Concepts

Focus determines the shortcut target. View changes move the editor camera, also [during Play](play-mode.md). Object edits enter scene history and require a save.

## Reference

### Keyboard and pointer controls

| Input | Action |
|---|---|
| Mod+S | Save the current scene or active UI document |
| Mod+Z / Mod+Y or Mod+Shift+Z | Undo / redo in the active editor |
| Mod+X / Mod+C / Mod+V | Cut or copy selected object subtrees / paste editor object data. Also in the **Edit** menu |
| Mod+D / Delete / F2 | Duplicate / delete / rename |
| Enter / Escape | Confirm a text edit where supported / clear scene selection in edit mode or cancel an active interaction |
| Mod+C / Mod+X in Console | Copy selected log text |
| Enter in the embedded Play command field | Submit the command |
| Backquote | Toggle console |
| Escape during captured Play | Release the cursor |
| F / numpad decimal | Frame selection |
| W / E / R | Move / rotate / scale outside fly navigation |
| Right drag | Look around. Use W/S forward/back, D/A right/left, E/Q up/down while flying |
| Alt+left drag | Orbit |
| Middle drag or Mod+Alt+left drag | Pan |
| Wheel | Zoom in Mouse mode |
| Right mouse button + wheel | Scroll down to fly faster or up to slow down without zooming |
| Mod during gizmo drag | Temporarily snap |
| Mod+click / Shift+click | Toggle membership / add in Scene or select a range in Hierarchy |
| Numpad 1 / 3 / 7 | Front / right / top. With Ctrl use back / left / bottom |
| Numpad 2 / 8 / 4 / 6 | Rotate down / up / left / right by 15° per step |
| Numpad 9 / 0 | Opposite view / align editor view to Game |
| Left drag with a terrain brush | Paint one stroke (one Undo entry) |
| Shift with Raise/Lower / Paint Foliage | Lower / erase foliage |
| Physical Ctrl+click with Flatten | Sample terrain-local target height |
| `[` / `]` with a terrain brush | Divide / multiply radius by 1.1, within brush limits |
| Escape during terrain preview | Stop preview, retain generator settings window; text/dialog handling takes priority |
| Escape in generation confirmation | Cancel confirmation; calculation uses its Cancel button and Uploading cannot be cancelled |
| Escape with a terrain tool | Finish the stroke and switch to None; Undo reverts its edits |
| Shift+click with spline Edit Points | Insert a point on the curve |
| Shift while dragging a spline handle | Leave the opposite handle in place |
| Delete / Escape with spline Edit Points | Delete the selected point / leave the mode |
| Shift / Alt on UI anchor preset | Also set pivot / position |

**Edit → Scene Navigation** defaults to Auto. Point scrolling orbits, Shift pans, line scrolling zooms. In Trackpad mode swipe to orbit, Shift+swipe to pan, pinch or Mod+swipe to zoom. Mouse forces wheel zoom outside right-button flight.

### Context menus

Right-click an object or empty space in Hierarchy, an asset or folder in Project, a component header in Inspector, or a dock tab. Windows menus show command icons when the system icon font is available. macOS uses native menus.

- Right-click an object in Hierarchy and choose **Lights → Point Light** to add a child.
- Right-click a folder in Project and choose **Create → Material** to create a material there.

### Scene camera and overlays

**Camera** on the right of the Scene toolbar controls the editor camera, including during Play. **Speed** ranges from 0.1 to 200 world units per second (default 6). **FOV** ranges from 10° to 150° on the narrower axis (default 60°). While holding the right mouse button, scroll down one line to multiply Speed by 1.2 or up one line to divide it by 1.2. A translucent indicator at the center of Scene shows the multiplier relative to 6 for two seconds after a wheel or slider change.

**Post Process** accepts one `.postprocess` file. Drag it from Project onto **Camera** or its Post Process area, or search by path without regard to case. **Current folder** lists direct children of the open Project folder. **Other folders** includes subfolders. **None** restores the default effects. Missing or invalid files use defaults and report an error in Console. Scene keeps depth of field and motion blur disabled.

Closing the editor normally or switching projects saves **View**, all six **Overlays** switches and Camera settings locally per project. Reopening restores them. Wireframe requires GPU support. These controls leave Game, scene files and camera transforms unchanged in the project.

## Examples

### Adjust flight speed

Hold the right mouse button over Scene, press W and scroll down one line. The indicator shows **1.2×** when starting at the default speed. Release the button and open **Camera** to see the new Speed.

### Preview a look

In Project, open the folder containing a `.postprocess` asset. Open **Scene → Camera**, set FOV to 75° and type part of the asset name into **Search post effects**. Select it under **Current folder**. Switch to Game to compare with the game camera. Return to Scene and select **None** to remove the preview.

### Inspect without editing

1. Open the starter main.rvescene and select Cube in **Hierarchy**.
2. Press F, then numpad 7. Orbit in **Scene** with Alt+left drag. The saved cube transform remains unchanged.

```toml
[objects.transform]
position = [0.0, 1.0, 0.0]
```

### Move by two snap steps

1. Select Cube, choose **Global**, turn **Snap** off and press W.
2. Hold Mod while dragging the positive X handle two default steps. Use Mod+Z to check the original, Mod+Y to restore the move and Mod+S to save main.rvescene.

```toml
[objects.transform]
position = [1.0, 1.0, 0.0]
```

## Pitfalls

Cut removes objects only after the clipboard accepted the copy, as one Undo entry. The clipboard does not store prefab instances: Cut reports an error in Console and removes nothing when the selected subtree contains one. Copy leaves such instances out. Cut and Paste are unavailable during Play, Copy still works. In a text field all three act on the text. **Edit → Paste** is enabled when the clipboard held editor objects at the time the menu was opened.

In Scene, clicks can pass through cutouts in masked meshes. For example, click between grass blades to select the water behind them, or click a visible blade to select the grass. Wireframe, Overdraw and views without depth data use triangle intersections. Blended surfaces remain selectable by geometry even at zero opacity.

Text fields, modal dialogs and Game input can take keyboard focus. During Play, F and numpad view keys do not move the Scene camera while the pointer is over Game. Release the right mouse button before switching gizmos. On Windows select Trackpad manually if Auto interprets swipes as wheel input.

## See also

[Scene editing](scene-editing.md), [Terrain tools](terrain-tools.md)
