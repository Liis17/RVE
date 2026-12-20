# Prefab editing

A prefab stores a reusable subtree. An instance can keep local overrides while sharing its source with other instances.

## Concepts

An instance belongs to the scene. Its shared source is a separate asset. Scene Assets and Project Prefabs register assets at different scopes.

## Reference

### Instance actions and registration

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

### Create a reusable light

1. Choose **GameObject → Point Light**. In **Inspector**, set its ID to lamp.
2. Right-click it in **Hierarchy**, choose **Create Prefab** and save main.rvescene. Check both files.

```text
Assets/prefabs/lamp.rveprefab
Assets/scenes/main.rvescene
```

### Register the lamp

1. Open **Window → Project Prefabs**. Drag lamp.rveprefab from **Project** into the list.
2. Set the maximum count to 8. Click **Save**, then **Reload** and check the retained count. The list sits at the project root.

```text
prefabs.rveprefabs
Assets/prefabs/lamp.rveprefab
```

**Reuse a lamp.** Create an empty parent, place a point light under it and choose Create Prefab on the parent. Duplicate the instance, move the copy and save. Change a light property on the copy and use Revert to restore the inherited value.

**Prepare a script-spawned lamp.** Open the destination scene, drag the lamp prefab from Project into Scene Assets and save the scene. For a heavy prefab instead, add the asset to Project Prefabs, set its archive and maximum count, click Save and verify the registration with Reload.

## Pitfalls

Locked instance components require editing the prefab or unpacking. Applying an override changes the shared asset. Check other instances before applying.

## See also

[Scene editing](scene-editing.md)
