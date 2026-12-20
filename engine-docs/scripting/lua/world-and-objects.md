# World and objects

Find objects, edit hierarchy and transforms, and request scene transitions.

## Reference

`rve.find(id)`, `rve.find_by_name(name)`, `rve.find_with_tag(tag)`, `rve.active_camera()` return an object table or nil. `rve.find_all(name)`, `rve.find_all_with_tag(tag)` return arrays. Object identity fields are `id` (optional string) and `name` (string). Use genuine returned tables. Copying fields loses identity.

- `object:is_alive()`, `object:is_pending()` return booleans. `object:parent() → object?`, `object:children() → object[]`, `object:set_parent(parentOrNil,keep_world=true)` change hierarchy and return success. Cycles invalidate the staged edits. Pass nil to detach.
- `object:is_active()`, `object:active_in_hierarchy()`, `object:keep_on_load()` read local, inherited and scene-persistence flags. `object:set_active(boolean)`, `object:set_keep_on_load(boolean)` return success.
- `object:tag() → string?`, `object:layer() → integer?`, `object:set_tag(text)`, `object:set_layer(index)` return success and access classification (layers 0–31). `object:has_component(name) → boolean`, `object:components() → string[]` inspect component names. Unknown names return false. Use `script:<path>` or `transform`, `camera`, `mesh_renderer`, `lod_group`, `directional_light`, `point_light`, `spot_light`, `environment`, `collider`, `rigid_body`, `character_controller`, `audio_source`, `animator`, `particle_emitter`, `network_identity`, `network_transform`, `ui_canvas`, `audio_zone`, `acoustic_shape`, `acoustic_probes`.
- `object:get_transform() → Transform?`, `object:set_transform(transform) → boolean` use userdata. Assign whole `position`, `rotation` (Euler degrees), `scale` vector tables after editing. `object:world_matrix() → number[16]?` reads the phase snapshot. `object:get_world_position()`, `object:get_world_rotation()` return optional vectors. `object:set_world_position(vector)`, `object:set_world_rotation(vector)` stage world changes and return success.
- `rve.prefabs.load(path)`, `rve.prefabs.unload(path)` request heavy prefab residency. `rve.prefabs.state(path) → string?` returns `resident`, `unloaded`, `loading`, `loaded`, `unloading`, `failed` or nil. `rve.spawn(path,options?) → object` stages a prefab root. Override `position`, `rotation`, `scale`, `velocity` with vectors, `name`, `id` with strings and `parent` with object or ID. Missing parents and invalid requests raise errors. Check pending status before component access.
- `rve.destroy(objectOrId,delay=0)`, `object:destroy(delay=0)` return success. Delay is in seconds. `rve.scene.current() → string` identifies the scene. `rve.scene.load(path)` requests a project scene. `rve.app.quit()` requests orderly exit on successful callback completion.

## Examples

Save as `Assets/scripts/world-and-objects1.lua` and attach [as a lite script](lifecycle.md). Inspect the owner.

```lua
local S = {}
function S:on_start()
  rve.log(self.object.name, #self.object:children())
end
return S
```

Save as `Assets/scripts/world-and-objects2.lua` and attach [as a lite script](lifecycle.md). Follow a scene object with ID target.

```lua
local S = {}
function S:on_late_update(dt)
  local target = rve.find("target")
  local p = target and target:get_world_position()
  if p then
    p.y = p.y + 2
    self.object:set_world_position(p)
  end
end
return S
```

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
