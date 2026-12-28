# Projects and assets

A project directory contains the project settings, bootstrap settings and an `Assets` tree. The Project tab browses that tree.

## Concepts

The project root holds configuration. Project paths in the asset browser begin in Assets. Saving a scene copy leaves the configured start scene unchanged.


Terrain manifests may have an optional `.rveterraingen` settings sibling; see [Terrain generation](terrain-generation.md). Project rename/move/delete keeps this editor-only file with its manifest and chunks.

A `.rvegeo` file is an imported [real-world area](real-world-terrain.md), another editor-only source of the terrain generator. Generator settings refer to it by path, so rename or move it with **Update references** enabled. Create it with the generator's Import… button rather than Project import.

## Reference

### File and Project actions

- **File → New Project…** takes Project name and Parent folder. Choose a fresh destination. Names are trimmed and must be nonempty. Avoid control characters, `< > : " / \ | ? *`, trailing dots and reserved device names (CON, PRN, AUX, NUL, COM1–9, LPT1–9 including extensions).
- **Open Project…** takes the project directory. **Open Recent** retains up to ten projects. Their folders are checked in the background each time the list opens: an entry is unavailable while marked `(проверка…)` or `(не найден)`, and **Remove Missing** drops the ones that were not found. **New Scene**, **Open Scene…**, **Save** and **Save As…** operate on scene documents.
- Navigate folders in Project. Use **Import…** or drop external files into the destination. Inside Project, drag assets to folders to move them. Use the context menu to create assets, rename or delete entries. Check scene references after moving files. A [glTF model](../scenes/assets.md#gltf-20) reads its buffers and images by relative URIs: import them together with the `.gltf` into the same folders. Rename and move update these URIs, and **Convert to PNG** on a JPEG switches the models that use it to the new PNG. If the references cannot be updated, the source image stays and the new PNG is removed, so the conversion can be repeated; the PNG stays only when a model could not be restored and may already use it. An unreadable `.gltf` or `.glb` anywhere in `Assets/` blocks moving and conversion until it is repaired or deleted.
- Double-click a scene, prefab, UI document or pad preset to edit it. Select an asset for Inspector. Use **Open in Editor** on supported text assets.
- Changed scenes are eligible for recovery copies every 30 seconds. The editor keeps two generations per scene under `.rve/editor/autosave/v2/` and uses an untitled slot for new scenes. Save a recovered document explicitly.

### Project recovery and creation menu

If **Project needs repair** appears, review the proposed changes. **Repair** can create missing Assets, bootstrap settings and a Rust scripts crate or supply the missing heavy script setting. **Open without repair** leaves files alone. Missing prerequisites can still prevent Play or export.

Project search matches nested files and folders without regard to case. **Create** targets the selected folder, the parent of a selected file or the current folder. Choose Folder, Scene, Terrain, Camera Settings, Post Processing, Physics Material, Acoustic Material, Material, Shader, Pad Preset or UI Canvas.

## Examples

### Make a practice scene

1. Choose **File → New Project…**, enter OrbitLab, choose a **Parent folder** and click **Create**.
2. Open main.rvescene in **Project** and use **File → Save As…** to save practice.rvescene beside it.

```text
OrbitLab/project.rveproject
OrbitLab/bootstrap.rves
OrbitLab/Assets/scenes/main.rvescene
OrbitLab/Assets/scenes/practice.rvescene
```

### Import a model

1. In **Project**, open models and choose **Import…**. Select crate.fbx.
2. Choose **GameObject → Mesh**, select crate.fbx and save the scene. Check the new object in practice.rvescene.

```toml
[objects.mesh_renderer]
model = "/models/crate.fbx"
```

## Pitfalls

A recovery copy does not update the published scene. Resolve external file changes before overwriting a document. Keep imported originals and project settings under version control.

## See also

[Scene editing](scene-editing.md) · [Editor Settings](preferences.md)
