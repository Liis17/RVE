# Terrain surface queries

Read the height, slope and material mix under a world-space X/Z point on one [terrain object](../../scenes/terrain.md). Queries are synchronous and read-only. They never request loading or change vegetation, rendering or collision.

## Concepts

Use the object's handle, even if two objects share a manifest. Each object's translation applies independently on all three axes. A tick sees one CPU snapshot. Query from `on_start` onwards. Old `on_destroy` callbacks see the old scene, and replacement callbacks start with the new snapshot. A failed replacement keeps the original view.

The player, packed games and separate-process Play stream verified full chunks, including neighbors. An exact result takes priority even when approximation is allowed. GPU uploads and collision bodies have independent lifetimes. Small embedded Play terrains have complete resources. Embedded Play waits for terrain Save and can query surfaces with collision disabled. On large maps it retains a bounded set of recently unloaded chunks as coarse L0 pages. With `true`, a point on one of these pages can return a surface with `approximate = true`. Without a resident full chunk or an allowed L0 page, a covered point returns `nil, "not_loaded"`. Changing scenes replaces these pages with the new scene's snapshot.

A [dedicated server](../../physics/terrain-collision.md#dedicated-server) keeps complete data for small scenes. Streaming scenes share a window of up to 128 full chunks around observers and bodies, including terrain with collision disabled. This window is independent of the collision bodies. The server selects the chunks containing observer and body positions before neighboring chunks. It shares slots across connected players and terrain resources. On a seam the owning chunk must be present. A point outside coverage returns `nil, "outside"`. A covered point without its full chunk returns `nil, "not_loaded"` even if approximation is allowed, since the server has no L0 pages. A query never requests a read.

In a regional RVTF v2 build, `sample(..., true)` can approximate only from resident L0 pages (up to 64 per terrain snapshot). A distant point inside coverage can still return `nil, "not_loaded"`. Sampling never starts a load. For a terrain of up to 1,024 chunks, you can explicitly list `<stem>.chunks/far.rvetfar` in scene assets to keep far samples across the whole terrain in a built game. The builder then regenerates RVTF v1 for all scenes sharing that terrain. The graphical player requires regional RVTF v2 for larger terrains. Remove explicit legacy references for those terrains.

Height, X/Z and the terrain origin use double precision in metres. The returned unit normal uses single precision. Height, geometric normal and weights come from the same triangle. With fractional grid coordinates `fx >= fz` the triangle uses corners 00, 11 and 10. Otherwise it uses 00, 01 and 11. The far grid spans four cells per side. At a boundary, test the lower cell first on X, then on Z for each X. The first cell in manifest coverage owns the point even if only another neighbor is loaded.

## Reference

### `rve.terrain.sample`

`rve.terrain.sample(terrain, x, z [, allow_approximate])` returns `surface, nil` on success. The optional boolean defaults to `false`. Pass `true` to accept the far grid when exact data is absent.

| Field | Value |
|---|---|
| `surface.height` | World Y in metres |
| `surface.normal` | Table with `x`, `y` and `z`. A flat surface has `normal.y == 1` |
| `surface.layers` | Array of up to eight `{id, weight}` tables sorted by increasing numeric layer ID. Positive barycentric weights sum to one within rounding error |
| `surface.approximate` | `true` only for a far-grid sample |

Returns `nil, "outside"` outside coverage or `nil, "not_loaded"` when the requested data is unavailable.

### `rve.terrain.is_loaded`

`rve.terrain.is_loaded(terrain, x, z)` returns a boolean. Only an available exact sample gives `true`. Both functions require a live object with a terrain component and finite numeric coordinates. A wrong object or argument type, NaN or infinity raises a Lua error.

## Examples

Save each example as a separate [lite script](lifecycle.md). Give the terrain object ID `ground` and make sure its surface covers the origin.

### Inspect the ground at startup

```lua
local Probe = {}
function Probe:on_start()
    local ground = assert(rve.find("ground"))
    local s, reason = rve.terrain.sample(ground, 0, 0)
    if s then
        rve.log("Height " .. s.height .. ", first layer " .. s.layers[1].id)
    else
        rve.log(reason)
    end
end
return Probe
```

### Keep a marker above gentle slopes

Attach this to a movable visual marker with no rigid body. Another script can move it horizontally. The marker uses a larger clearance for coarse previews and keeps its position on steep slopes.

```lua
local Marker = {}
function Marker:on_update(dt)
    local ground = rve.find("ground")
    if not ground then return end
    local p = self.object:get_world_position()
    local ready = rve.terrain.is_loaded(ground, p.x, p.z)
    local s = rve.terrain.sample(ground, p.x, p.z, not ready)
    if not s or s.normal.y < 0.8 then return end
    p.y = s.height + (s.approximate and 1.5 or 0.25)
    self.object:set_world_position(p)
end
return Marker
```

## Pitfalls

- A hole or a point beyond the outer edges is outside coverage. If an editor resource is missing with collision disabled, coverage is unknown and the result is not loaded.
- Far data can smooth cliffs and mix different layers. Use exact queries for placement and gameplay. A failed chunk read may leave the far grid usable. A confirmed content hash mismatch disables both results for that chunk until the resource is replaced.
- Readiness can change between ticks. Never wait in a callback for a chunk to load.

## See also

[Terrain in Rust](../rust/terrain.md) · [Terrain collision](../../physics/terrain-collision.md)
