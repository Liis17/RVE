# Terrain chunks

Use the editor to create a terrain and change its footprint on the X/Z grid.

## Reference

**GameObject → Terrain** creates a root terrain with an initial chunk at `(0, 0)` and a default layer. Select the object and find **Terrain Chunks** in Inspector. X and Z are integer chunk coordinates. Click **+** to add the coordinate, select a row to copy its coordinates to the controls, or click **×** on that row to remove it. The editor allows up to 1,024 chunks per terrain. Stop Play before editing. Project → Create → Terrain also offers a named terrain asset. Save terrain changes before moving or deleting its manifest, chunk folder or textures.

## Examples

**Extend one edge.** Create Terrain, enter X = 1 and Z = 0 and click +. Verify the count is two. Save the scene and reopen it to check both coordinates.

**Make a square.** Starting with just the initial chunk, add `(1, 0)`, `(0, 1)` and `(1, 1)`. Remove `(1, 1)` to make an L. Undo once to restore the square and save.

## Pitfalls

An unloaded asset cannot be edited. Use unoccupied coordinates. Chunk edits share scene undo history. The editor has no height sculpting or layer painting brush in this version.

## See also

[Scene editing](scene-editing.md)
