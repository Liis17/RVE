# Terrain chunks

Use the editor to create a terrain and change its footprint on the X/Z grid.

## Concepts

The scene object references a terrain manifest. Chunk data and layer textures live in companion folders.

## Reference

### New Terrain and Terrain Chunks

**GameObject → Terrain** opens a naming dialog. Confirm a fresh asset name to create a root terrain with an initial chunk at `(0, 0)` and a default layer. Select the object and find **Terrain Chunks** in Inspector. X and Z are integer chunk coordinates. Click **+** to add the coordinate, select a row to copy its coordinates to the controls, or click **×** on that row to remove it. The editor allows up to 1,024 chunks per terrain. Stop Play before editing. Project → Create → Terrain also offers a named terrain asset. Save terrain changes before moving or deleting its manifest, chunk folder or textures.

## Examples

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

An unloaded asset cannot be edited. Use unoccupied coordinates. Chunk edits share scene undo history. The editor has no height sculpting or layer painting brush in this version.

## See also

[Scene editing](scene-editing.md)
