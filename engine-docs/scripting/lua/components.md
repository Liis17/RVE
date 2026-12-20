# Rendering components

Read and change mesh visibility from a scene object.

## Concepts

Mesh visibility is separate from [object activity](world-and-objects.md). A hidden mesh can still have active scripts. For materials, LOD, particles, lights, environments, cameras, post-processing and screen shaders see [rendering](rendering.md).

## Reference

### Camera

See [camera settings and post-processing](rendering.md) for the camera example below.

### `object:is_visible`

`object:is_visible()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a boolean for a mesh renderer. Missing meshes and non-live objects give nil.

### `object:set_visible`

`object:set_visible(visible)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `visible` | boolean | required | true or false |

Stages a mesh visibility change and returns true. A non-live object gives false. Missing mesh renderers, invalid types and read-only calls raise errors.

## Examples

Save as `Assets/scripts/components1.lua` and attach [as a lite script](lifecycle.md). Attach to a mesh.

```lua
local S = {}
function S:on_start()
  self.object:set_visible(true)
end
return S
```

Save as `Assets/scripts/components2.lua` and attach [as a lite script](lifecycle.md). Attach to a camera to enable bloom.

```lua
local S = {}
function S:on_start()
  local c = self.object
  if c:get_post_process() then
    c:set_post_process({bloom={enabled=true,intensity=0.2}})
    c:activate_camera()
  end
end
return S
```

Save as `Assets/scripts/components3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Respond to a toggle message on an object with a mesh renderer.

```lua
local S = {}
function S:on_message(sender,name,value)
  if name ~= "toggle" then return end
  local visible = self.object:is_visible()
  if visible ~= nil then self.object:set_visible(not visible) end
end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(v) = ctx.object().mesh_visible(ctx) { ctx.log_info(v.to_string()); }
    }
}
```

## Pitfalls

Check explicitly for nil. A hidden mesh returns false and can be shown again.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
