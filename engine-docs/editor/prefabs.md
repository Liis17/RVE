# Prefab editing

A prefab stores a reusable subtree. An instance can keep local overrides while sharing its source with other instances.

## Reference

| Action | Result |
|---|---|
| Hierarchy → Create Prefab on an owned object | Save its subtree as a `.rveprefab` and replace it with an instance |
| Open Prefab | Edit the source document. Save it before returning to the scene |
| Revert / Revert All | Drop an individual override or reset the instance's overrides |
| Apply to Prefab | Write overrides into the shared asset and clear the applied overrides |
| Unpack | Break the instance link for independent structural edits |
| Scene Assets → Add Prefab | Register a prefab with this scene, including assets only spawned by scripts |
| Project Prefabs → Add Prefab | Register a heavy prefab in `prefabs.rveprefabs`. Save the list separately. Reload discards pending list edits |

Both lists accept drops from Project. Review the archive and maximum count for each registration. An empty maximum means no limit. Scene Assets marks entries used by instances and prevents their removal until those instances are removed.

## Examples

**Reuse a lamp.** Create an empty parent, place a point light under it and choose Create Prefab on the parent. Duplicate the instance, move the copy and save. Change a light property on the copy and use Revert to restore the inherited value.

**Prepare a script-spawned lamp.** Open the destination scene, drag the lamp prefab from Project into Scene Assets and save the scene. For a heavy prefab instead, add the asset to Project Prefabs, set its archive and maximum count, click Save and verify the registration with Reload.

## Pitfalls

Locked instance components require editing the prefab or unpacking. Applying an override changes the shared asset. Check other instances before applying.

## See also

[Scene editing](scene-editing.md)
