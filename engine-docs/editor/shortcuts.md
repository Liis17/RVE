# Shortcuts and Scene navigation

Use Ctrl on Windows and Command on macOS for **Mod**. Numpad view reversal uses physical Ctrl on both platforms.

## Reference

| Input | Action |
|---|---|
| Mod+S | Save the current scene or active UI document |
| Mod+Z / Mod+Y or Mod+Shift+Z | Undo / redo in the active editor |
| Mod+C / Mod+V | Copy selected object subtrees / paste editor object data |
| Mod+D / Delete / F2 | Duplicate / delete / rename |
| Enter / Escape | Confirm a text edit where supported / clear scene selection in edit mode or cancel an active interaction |
| Backquote | Toggle console |
| Escape during captured Play | Release the cursor |
| F / numpad decimal | Frame selection |
| W / E / R | Move / rotate / scale outside fly navigation |
| Right drag | Look around. Use W/S forward/back, D/A right/left, E/Q up/down while flying |
| Alt+left drag | Orbit |
| Middle drag or Mod+Alt+left drag | Pan |
| Wheel | Zoom in Mouse mode |
| Mod during gizmo drag | Temporarily snap |
| Mod+click / Shift+click | Toggle membership / add in Scene or select a range in Hierarchy |
| Numpad 1 / 3 / 7 | Front / right / top. With Ctrl use back / left / bottom |
| Numpad 2 / 8 / 4 / 6 | Rotate down / up / left / right by 15° per step |
| Numpad 9 / 0 | Opposite view / align editor view to Game |
| Shift / Alt on UI anchor preset | Also set pivot / position |

**Edit → Scene Navigation** defaults to Auto. Point scrolling orbits, Shift pans, line scrolling zooms. In Trackpad mode swipe to orbit, Shift+swipe to pan, pinch or Mod+swipe to zoom. Mouse forces wheel zoom.

## Examples

**Inspect a prop.** Click the prop, press F, orbit with Alt+left drag and press numpad 7 to inspect from above.

**Align a copy.** Select an object, press Mod+D, then W. Hold Mod and drag one axis two default steps for a one-unit offset. Undo with Mod+Z or save with Mod+S.

## Pitfalls

Text fields, modal dialogs and Game input can take keyboard focus. Release the right mouse button before switching gizmos. On Windows select Trackpad manually if Auto interprets swipes as wheel input.

## See also

[Scene editing](scene-editing.md)
