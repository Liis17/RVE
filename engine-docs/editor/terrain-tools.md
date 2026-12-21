# Terrain chunks

Use the editor to create a terrain and change its footprint on the X/Z grid.

## Concepts

The scene object references a terrain manifest. Chunk data and layer textures live in companion folders.

## Reference

### New Terrain and Terrain Chunks

**GameObject → Terrain** opens a naming dialog. Confirm a fresh asset name to create a root terrain with an initial chunk at `(0, 0)` and a default layer. Select the object and find **Terrain Chunks** in Inspector. X and Z are integer chunk coordinates. Click **+** to add the coordinate, select a row to copy its coordinates to the controls, or click **×** on that row to remove it. The editor allows up to 1,024 chunks per terrain. Stop Play before editing. Project → Create → Terrain also offers a named terrain asset. Save terrain changes before moving or deleting its manifest, chunk folder or textures.

### Collision settings

Select the terrain object in Hierarchy. **Collides** defaults to on and creates static collision for its chunks. **Physics Material** defaults to **Default** (friction 0.5, bounciness 0); choose a `.rvephysmat` asset to use it for every chunk. Both controls support Undo/Redo and are disabled during Play. The material reference is added to scene assets. These are object settings, not layer settings: two objects using one terrain asset may select different collision settings.

## Examples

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

An unloaded asset cannot be edited. Use unoccupied coordinates. Chunk edits share scene undo history. During an active brush stroke, terrain GPU updates are published at most once every 33 ms. Releasing the stroke publishes pending changes on the next frame without that delay. Undo, Redo, Inspector edits and chunk edits outside a stroke publish once per frame. Updates contain at most 16 chunks; larger updates continue in following frames.

## See also

[Scene editing](scene-editing.md)
