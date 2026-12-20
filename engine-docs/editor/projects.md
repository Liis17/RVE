# Projects and assets

A project directory contains the project settings, bootstrap settings and an `Assets` tree. The Project tab browses that tree.

## Reference

- **File → New Project…** takes Project name and Parent folder. Choose a fresh destination. Names are trimmed and must be nonempty. Avoid control characters, `< > : " / \ | ? *`, trailing dots and reserved device names (CON, PRN, AUX, NUL, COM1–9, LPT1–9 including extensions).
- **Open Project…** takes the project directory. **Open Recent** retains up to ten projects. **New Scene**, **Open Scene…**, **Save** and **Save As…** operate on scene documents.
- Navigate folders in Project. Use **Import…** or drop external files into the destination. Inside Project, drag assets to folders to move them. Use the context menu to create assets, rename or delete entries. Check scene references after moving files.
- Double-click a scene, prefab, UI document or pad preset to edit it. Select an asset for Inspector. Use **Open in Editor** on supported text assets.
- Changed scenes are eligible for recovery copies every 30 seconds. The editor keeps two generations per scene under `.rve/editor/autosave/v2/` and uses an untitled slot for new scenes. Save a recovered document explicitly.

### Project recovery and creation menu

If **Project needs repair** appears, review the proposed changes. **Repair** can create missing Assets, bootstrap settings and a Rust scripts crate or supply the missing heavy script setting. **Open without repair** leaves files alone. Missing prerequisites can still prevent Play or export.

Project search matches nested files and folders without regard to case. **Create** targets the selected folder, the parent of a selected file or the current folder. Choose Folder, Scene, Terrain, Camera Settings, Post Processing, Physics Material, Acoustic Material, Material, Shader, Pad Preset or UI Canvas.

## Examples

**Explore a starter.** Create `OrbitLab` in an existing folder. Open `Assets/scenes/main.rvescene`. Locate `Assets/models/cube.fbx`, `Assets/scripts/jump.lua` and the camera and post-process settings under `Assets/cameras`. Choose Save As and save `Assets/scenes/practice.rvescene` to experiment separately.

**Import a prop.** Open the models folder, choose Import and select a local `crate.fbx`. Once it appears, open GameObject → Mesh, choose that model, frame the new object and save. Reopen the scene and verify that the mesh is visible.

## Pitfalls

A recovery copy does not update the published scene. Resolve external file changes before overwriting a document. Keep imported originals and project settings under version control.

## See also

[Scene editing](scene-editing.md) · [Editor Settings](preferences.md)
