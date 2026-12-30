# Terrain tools

Create terrain, edit its footprint, sculpt heights and paint layers or foliage in Scene.

## Concepts

The scene object references a terrain manifest. Chunk data and layer textures live in companion folders.

## Reference

### New Terrain and Terrain Chunks

**GameObject → Terrain** opens a naming dialog. Confirm a fresh asset name to create a root terrain with an initial chunk at `(0, 0)` and a default layer. Select the object and find **Terrain Chunks** in Inspector. X and Z are integer chunk coordinates. Click **+** to add the coordinate, select a row to copy its coordinates to the controls, or click **×** on that row to remove it. The list displays the visible rows of the manifest. A distant chunk remains part of the terrain even after its decoded data leaves memory. Stop Play before editing. Project → Create → Terrain also offers a named terrain asset. Save terrain changes before moving or deleting its manifest, chunk folder or textures.

### Working with large terrain

Opening a large terrain indexes its occupied coordinates. Full detail follows Scene, Game and the active tool. Distant areas use coarser pages. If Scene and Game together need more terrain views or paths than the page budget permits, the editor can load an older terrain of up to 1024 chunks in small background batches. This does not change the files. Larger terrains require enough space for both views. Reduce simultaneous placements or terrain paths if the editor reports insufficient capacity. An optional capture can be refused independently.

When the camera moves, the renderer may need larger buffers for visible terrain patches. The old buffers stay in memory until their replacements are ready. If a capture would exceed the shared GPU budget, the editor cancels that capture and redraws the panels. If Scene and Game themselves exceed the budget, the editor shows a warning in Console and keeps the controls available. Close other previews or reduce the number of terrain instances, then retry.

A brush, pick or outline waits for exact samples. A missing coordinate is a gap. A damaged listed file requires repair. Restore the named source and use **Retry**.

One stroke makes one Undo entry. The editor keeps compressed versions under `.rve/editor/terrain-versions` in your project, outside Assets. Save preserves Undo and Redo. Removing a layer or foliage type updates the existing footprint in the background. Allow free space for the previous data and the proposed replacement.

**Save Terrain** and scene Save prepare changes in the background. You can cancel before the commit begins. A brush-only save leaves the manifest file intact. Save writes changed chunks and updates the [derived far data](../scenes/terrain.md#derived-far-data) including affected neighboring regions. An unchanged directory rescan keeps history. When a source changes outside the editor while you have unsaved edits, resolve the conflict before saving. If a new chunk would overwrite an existing file, move the conflicting file to a safe location before retrying. Retrying alone preserves the file. Autosave covers the scene document only.

### Scene texture preview

Select a terrain object or its manifest in Inspector. Under **Scene textures**, choose **Compressed** to preview the [player texture formats](../scenes/terrain.md#layer-and-grass-textures) for layers and grass cards. **Original** is the default. Preparation runs in the background and Scene keeps drawing the original until upload finishes. If preparation fails, check the error and click **Retry**.

The choice applies to instances of this manifest in the current scene session. It creates no edit or Undo entry. Game, Play and generator previews keep the original textures. During comparison both material sets occupy GPU memory and share the same chunks. Identical grass cards share one preview texture. On hardware without a required BC format, a background worker prepares one fallback mip chain at a time. The editor checks the combined memory needed by the original, generator previews and comparison materials, including resources still in use by the GPU. If a preview exceeds the budget, close other previews and retry once their uploads finish. Smaller layer images also reduce memory use. Hiding Scene cancels pending work and releases the comparison materials. Reopening Scene resumes the selected preview.

The editor checks [original layer dimensions and memory](../scenes/terrain.md#layer-and-grass-textures) before loading the maps, including unsaved images. If a texture reload fails, Scene can keep drawing the previous original. Fix the source and retry the terrain upload. Compression resumes after the replacement succeeds.

### Terrain Generator

Select a terrain outside Play and choose **Terrain Tools → Generate…** for noise, heightmap or real-world generation, preview and ordered layer/foliage rules. See [Terrain generation](terrain-generation.md) for all settings, application, Save, Undo and MCP workflows, and [Real-world terrain](real-world-terrain.md) for importing GeoTIFF heights and OpenStreetMap data. Brushes and Edit Chunks are blocked while preview is active. Cancel/Esc stops preview while keeping its settings window; Generate All overwrites brush edits in replaced data.

### Scene Terrain Tools

Select an object with a loaded terrain outside Play to show **Terrain Tools** in Scene. **None** (the initial selection) restores normal selection and gizmos. **Edit Chunks** enables the add/remove markers; it is in this panel, rather than Overlays. The remaining tools use a circular brush. Settings persist for the editor session.

| Setting | Range and meaning | Initial value |
|---|---|---|
| Radius | 0.1 to min(128, 128 × Cell Size), metres | 10, clamped by the control to the terrain limit |
| Strength | 0–1, influence per dab | 0.5 |
| Hardness | 0–1, fraction of radius with full influence | 0.5 |
| Spacing | 0.05–2, distance between dabs divided by radius | 0.25 |
| Flatten Height | Any finite terrain-local height in metres; storage quantization still applies | 0 |
| Noise Scale | 0.001 to the largest finite double, metres | 10 |
| Layer | An existing manifest layer; unavailable IDs cannot be selected | ID 0 if present, otherwise first layer |
| Foliage Type | An existing manifest foliage type | ID 0 if present, otherwise first type |
| Density | Integer 1–255, target cell density | 255 |

Dabs follow pointer travel at `Spacing × Radius`, carrying unused distance between segments. Holding still does not repeatedly apply dabs. Let `d` be distance from the dab centre and `r` the radius. Falloff is zero at or beyond `r`, one inside `Hardness × r`, and `1 - t²(3 - 2t)` between them, where `t = (d/r - Hardness)/(1 - Hardness)`. In the following table, `w = Strength × falloff`, `h` is the current height and `round` rounds to the nearest integer. Heights are quantized to Height Step after each dab.

| Tool | Per-dab behavior |
|---|---|
| Raise/Lower | `h + 0.1 × r × w`; hold Shift for `h - 0.1 × r × w` |
| Smooth | `h + (mean - h) × w`; mean uses existing vertices in the 3×3 neighborhood before the dab |
| Flatten | `h + (Flatten Height - h) × w`; physical Ctrl+click samples the surface height without painting |
| Noise | Adds `0.1 × r × w × noise(x/Noise Scale, z/Noise Scale)` using deterministic four-octave value noise in terrain-local X/Z, normalized to [-1, 1] |
| Paint Layer | Selected weight becomes `round(old + (255 - old) × w)`; other weights are normalized so the sum remains 255 |
| Paint Foliage | Cell centres receive the selected type with density `round(old + (Density - old) × w)`; old is zero for a different type. Shift temporarily selects Erase Foliage |
| Erase Foliage | Density becomes `round(old × (1 - w))`, independent of type; zero clears the cell |

Left-click and drag on the terrain to paint. `[` divides radius by 1.1 and `]` multiplies it by 1.1 within its limits, while the pointer is over Scene and a text field is not taking keyboard input. Alt navigation and flying suppress painting. Esc finishes the current stroke and switches to None; use Undo to revert it.

A changed stroke creates one scene Undo entry. Releasing the left button, leaving the Scene painting area, losing window focus, switching tools or selection, saving, starting Play, another scene edit, scene changes or resource reload finish the stroke. While a contour sample is loading, painting waits for the exact surface. The contour has gaps outside coverage. A read or budget error rolls back the entire active stroke and requires releasing the button before painting again. Autosave waits until the stroke ends. Empty strokes create no history entry.

### Foliage Types and rendering

In the terrain manifest Inspector (also available through the Terrain component), expand **Foliage Types**. **Add Foliage Type** assigns the first unused ID in 0–254 and the name `Foliage <id>`; at most 255 types fit. Edit the name to rename it; blank names are rejected. **Remove** removes the type and clears all its cells. Add, rename and remove support scene Undo/Redo, including restoring cleared cells. These controls are unavailable during Play.

The Inspector exposes the following schema fields. Numeric edits accept only finite values; invalid manifests remain unapplied and show an error. Each completed drag is one Undo entry and recreates the terrain resource. Asset fields use the same Project drag/drop and selection list as other Inspector asset paths.

| Field | Range / default |
|---|---|
| Kind | Not set (default), Card, Mesh |
| Density | 0–64; 1 |
| Scale Min / Max | 0.01–100, min ≤ max; 1 / 1 |
| Random Yaw | Boolean; true |
| Align to Normal | 0–1; 0 |
| Max Distance | 1–2000 m; 80 for card, 300 for mesh |
| Fade Distance | 0–Max Distance; 10% of Max Distance |
| Casts Shadow | Boolean; false for card, true for mesh |
| Billboard Distance (mesh) | 0–2000 m; 60 for `.rvetree`, 0 for FBX and glTF. Farther instances are drawn as two crossed pictures of the model; 0 or a value from Max Distance on turns them off |
| Wind Bend | 0–4; 1 for card, 0.3 for mesh. Disabled for `.rvetree`, which bends by its own wind data |
| Texture (card) | Required PNG asset path |
| Alpha Cutoff (card) | 0–1; 0.5 |
| Width / Height (card) | 0.01–20 m; 1 / 1 |
| Model (mesh) | Required static `.fbx`, `.gltf`, `.glb` or `.rvetree` asset path |
| Material Part N (mesh) | Ordered material overrides; empty list uses model materials |

Changing Kind clears the previous kind's asset and card-only fields. Choose the required Texture or Model to complete the change; until then the draft is invalid and the scene keeps the previous manifest. New types use schema defaults. Selecting another Model updates Billboard Distance to that model's default unless you have changed it. A type without Kind shows a warning; resource loading failures reported by the renderer also appear beside the type.

For a minimal card, add a type, choose Card and select a grass PNG in Texture. For an FBX tree, choose Mesh, select the static model, then use Add Part Material in part order to override its materials and adjust Scale Min / Max to 0.8 / 1.2.

For a forest, create a tree with [Tree Generator](tree-generator.md), add a type, choose Mesh and select the `.rvetree` in Model. Set Density to 0.04 (one tree per 25 m² at full painted density) and Max Distance to 1500, and keep Billboard Distance at 60. Trees farther than Max Distance are not drawn, so raise it for a forest seen from afar. See [performance advice](../rendering/trees.md#performance).


Scene and Game render foliage directly from the terrain map: card types use their PNG texture, and mesh types use their static FBX, glTF or `.rvetree` model and standard Lit Opaque/Mask material slots. A type with missing or unsupported resources is skipped with a warning in Console. Set its resource paths in the terrain manifest before painting. Changes to types or reloaded PNG, FBX, `.rvetree` and material assets recreate the terrain renderer resource. The pictures for distant billboards are prepared in the background; until they are ready the previous foliage stays visible, and a newly opened terrain appears after them. Foliage has no collision.

### Collision settings

Select the terrain object in Hierarchy. **Collides** defaults to on and creates static collision for its chunks. **Physics Material** defaults to **Default** (friction 0.5, bounciness 0); choose a `.rvephysmat` asset to use it for every chunk. Both controls support Undo/Redo and are disabled during Play. The material reference is added to scene assets. These are object settings, not layer settings: two objects using one terrain asset may select different collision settings.

## Examples

### Sculpt a hill

Create Ground with **GameObject → Terrain**, select it and choose **Raise/Lower**. Set Radius to 20 and Strength to 0.5. Drag across its surface, release and Undo once to restore the whole stroke; Redo and save to keep it.

### Paint a meadow

Select Ground, expand **Foliage Types** in Inspector and click **Add Foliage Type**. Rename it Meadow and save. Choose Card in Kind and select an existing PNG asset in Texture. Choose **Paint Foliage**, select Meadow, set Radius to 15, Strength to 1 and Density to 180. Drag over the hill; hold Shift to erase its edge. Inspect the rendered cards in Scene or Game, then save. Paint and erase update the foliage map and its rendered vegetation.

### Configure collision and material

**Minimal: visible scenery without collision.** Create a terrain named Ground, select its object, turn Collides off, save and start Play. The surface remains visible and bodies fall through it. Stop, Undo the checkbox edit and start Play again to restore collision.

**Material: a shared ground surface.** Create `Assets/ground.rvephysmat` with the complete contents below. Select Ground, keep Collides on and choose `ground.rvephysmat` under Physics Material. Undo returns the previous selection; Redo restores it. Save the scene, rename the material in Project with **Update references** enabled, then reopen the scene to verify the renamed selection. Delete warns about its scene references and leaves broken references if you continue.

```toml
static_friction = 0.7
dynamic_friction = 0.6
bounciness = 0.0
```

See [Terrain collision](../physics/terrain-collision.md) for the 4,096 active chunk-body scene limit, component restrictions and complete scenes.

### Create an island

1. Choose **GameObject → Terrain**. In **New Terrain**, name the asset Island and confirm.
2. Select the new root in **Hierarchy**. Check **Terrain Chunks (1)** in **Inspector** and save the scene. Look for these files in a fresh project.

```text
Assets/Island.rveterrain
Assets/Island.layers/default.png
Assets/Island.chunks/c_0_0.rvetchunk
```

### Extend one edge

1. In **Terrain Chunks**, set X to 1 and Z to 0. Click **+**.
2. Check that the count is 2 and choose **File → Save**. Reopen the scene and select each row to check its coordinates.

```text
Assets/Island.chunks/c_0_0.rvetchunk
Assets/Island.chunks/c_1_0.rvetchunk
```

**Extend one edge.** Create Terrain, enter X = 1 and Z = 0 and click +. Verify the count is two. Save the scene and reopen it to check both coordinates.

**Make a square.** Starting with just the initial chunk, add `(1, 0)`, `(0, 1)` and `(1, 1)`. Remove `(1, 1)` to make an L. Undo once to restore the square and save.

## Pitfalls

Each stroke is limited to 64 intersected chunks. A dab's grid is limited to 4,096 samples on either axis and 1,048,576 samples total; a path segment cannot exceed 4,096 dab intervals. No chunks are created by painting outside the footprint. The same stroke limits apply on large terrain. Height, layer and foliage brushes operate on local full-resolution data and the required neighboring chunks.

A chunk whose height span would exceed 65,535 Height Step quanta, or whose eight-slot layer palette is full, is skipped together with its shared vertices. A warning appears in Terrain Tools and the log; other eligible chunks can still change. Reduce the height range or free a palette slot before retrying. Invalid numbers, unknown layer/type IDs and budget violations reject the operation. Play disables editing and uses unsaved terrain edits when started.

An unloaded asset cannot be edited. Use unoccupied coordinates. Chunk edits share scene undo history. Small terrains publish up to 16 chunks per update with at least 33 ms between updates during an active stroke. Releasing the stroke removes that delay. Large terrains update a complete set of visible pages together when ready. A material change keeps the previous view until the replacement covers the distant areas still in view. If preparation fails, the last successful view stays visible. Repair the source and select **Retry**.

## See also

[Terrain generation](terrain-generation.md), [Real-world terrain](real-world-terrain.md), [Tree models](../rendering/trees.md), [Scene editing](scene-editing.md), [Shortcuts](shortcuts.md), [MCP tools](mcp-tools.md#terrain_brush)
