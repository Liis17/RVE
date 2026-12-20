# UI Editor

Author a `.rveui` document in Project, then attach it to a scene object.

## Concepts

The visual tree and TOML draft represent one document. A UI Canvas component links it to the scene.

## Reference

### Document and element controls

- Choose **Create → UI Canvas** in Project or double-click an existing document. Select a preview Resolution, use Zoom (0.1–3) or Fit.
- **+ Element** offers panel, text, button, toggle, slider, progress_bar, input_field, scroll_view, dropdown, grid, horizontal and vertical. A button includes a text child. Select an element to duplicate, delete or edit it.
- Set the parent to Canvas or another element. Anchor presets can also change pivot with Shift and position with Alt. **Stretch to parent** fills the parent. Use **Apply element** for pending edits.
- Use **Declare PNG / TTF / OTF** to register a resource. **Add image element** uses an image resource. **From visual document** refreshes the TOML draft. **Apply TOML** parses it into the document. Fix reported errors before saving.
- Save, Undo and Redo target the active UI document. On external changes choose **Reload from disk** or **Keep edits**. Switching unsaved documents offers Save, Discard and Cancel.

## Examples

### Save a label

1. At the Assets root in **Project**, choose **Create → UI Canvas** and name it hud.
2. In **UI Editor**, choose **+ Element → text**, enter Ready, click **Apply element** and **Save**.

```text
Assets/hud.rveui
```

### Attach the label

1. In main.rvescene create an empty object. Choose **Inspector → Add Component → UI Canvas** and select hud.rveui.
2. Keep it visible, save the scene and check **Game**. Inspect the binding on the new object in main.rvescene.

```toml
[objects.ui_canvas]
document = "/hud.rveui"
```

**Show a label.** Create `Assets/hud.rveui`, add text, enter `Ready`, apply and save. In the scene create an empty object. Choose Inspector → Add Component → UI Canvas and select `/hud.rveui`. Keep it visible, save the scene and check Game.

**Build a menu.** Create `Assets/menu.rveui`. Add a panel and stretch it to Canvas. Add a button with the panel as parent, select the button's text child and change its string to `Start`. Apply the edits and compare two resolutions with Fit. Save, assign the document to a UI Canvas on a scene object and check Game.

## Pitfalls

Saving the UI file and saving the scene binding are separate steps. A button caption alone does not implement a game action.

## See also

[Scene editing](scene-editing.md) · [Shortcuts](shortcuts.md)
