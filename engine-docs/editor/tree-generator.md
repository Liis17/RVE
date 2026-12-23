# Tree Generator

Create a reusable tree or bush with a live 3D preview.

![Tree Generator showing a PS1 tree, preview wind and branch controls](tree-generator.png)

## Concepts

In **Project**, choose **Create → Tree** and enter a name. The editor saves a Round Tree and opens a floating window. Dock the window if you prefer. Double-click a `.rvetree` or choose **Edit Tree** in its Inspector to edit it, or reopen **Window → Tree Generator**.

## Reference

- **Preset** replaces the whole description. Choose Round Tree, Bush, Oak, Pine, PS1 Tree, PS1 Bush or PS1 Pine.
- **Style** switches between Realistic and PS1 while retaining your settings. **Randomize** changes the seed. Reuse a seed with the same settings to reproduce a tree.
- **Trunk**, **Branches**, **Foliage**, **Bark**, **Leaves** and **Wind** edit the [model parameters](../rendering/trees.md#reference). Add or remove branch levels to control the silhouette.
- Drag to orbit, scroll to zoom and use **Fit** to frame the tree. Preview wind starts at 6 m/s and ranges from 0 to 25 m/s. It does not change scene wind.
- The status bar shows vertex and triangle counts and generation time. **Undo** and **Redo** work within the tree document. With the window focused use Ctrl+Z, Ctrl+Y and Ctrl+S on Windows or Command+Z, Command+Y and Command+S on macOS.
- **Save** updates the asset and scene. **Revert** restores saved parameters. **Place in Scene** creates a Mesh Renderer at the scene camera target. It requires a saved file and an open scene outside Play.

## Examples

### Place a round tree

Open a scene. Create a Tree named `Round` in the root of Project and click **Place in Scene**. Save the scene. The object uses `/Round.rvetree`.

### Make pixelated shrubs

Create a Tree named `Hedge` in a Project folder named `trees`. Pick **PS1 Bush**, click **Randomize**, adjust density and inspect the silhouette with preview wind disabled. Click **Save**, then **Place in Scene**. Duplicate the object for a row of shrubs sharing `/trees/Hedge.rvetree`.

## Pitfalls

An asterisk marks unsaved edits. Opening another tree offers Save, Discard or Cancel. When the file changes externally, **Reload from disk** accepts the external version. **Keep edits** lets the next save overwrite that version. If generation fails, the last successful preview of the same document may remain visible. Fix the reported problem before saving.

## See also

[Scene editing](scene-editing.md) · [Tree models](../rendering/trees.md)
