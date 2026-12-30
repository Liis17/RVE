# Terrain surface queries

Read the height, slope and material mix under a world-space X/Z point on one [terrain object](../../scenes/terrain.md). Queries are synchronous and read-only. They never request loading or change vegetation, rendering or collision.

## Concepts

Use the object's handle, even if two objects share a manifest. Each object's translation applies independently on all three axes. A tick sees one CPU snapshot. Query from `on_start` onwards. Old `on_destroy` callbacks see the old scene, and replacement callbacks start with the new snapshot. A failed replacement keeps the original view.

The player, packed games and separate-process Play stream verified full chunks, including neighbors. An exact result takes priority even when approximation is allowed. GPU uploads and collision bodies have independent lifetimes. Small embedded Play terrains have complete resources. Embedded Play waits for terrain Save and can query surfaces with collision disabled. On large maps it retains a bounded set of recently unloaded chunks as coarse L0 pages. With `true`, a point on one of these pages can return a surface with `approximate = true`. Without a resident full chunk or an allowed L0 page, a covered point returns `Err(TerrainError::NotLoaded)`. Changing scenes replaces these pages with the new scene's snapshot.

A [dedicated server](../../physics/terrain-collision.md#dedicated-server) keeps complete data for small scenes. Streaming scenes share a window of up to 128 full chunks around observers and bodies, including terrain with collision disabled. This window is independent of the collision bodies. The server selects the chunks containing observer and body positions before neighboring chunks. It shares slots across connected players and terrain resources. On a seam the owning chunk must be present. A point outside coverage returns `Err(TerrainError::Outside)`. A covered point without its full chunk returns `Err(TerrainError::NotLoaded)` even if approximation is allowed, since the server has no L0 pages. A query never requests a read.

In a regional RVTF v2 build, `sample(..., true)` can approximate only from resident L0 pages (up to 64 per terrain snapshot). A distant point inside coverage can still return `Err(TerrainError::NotLoaded)`. Sampling never starts a load. For a terrain of up to 1,024 chunks, you can explicitly list `<stem>.chunks/far.rvetfar` in scene assets to keep far samples across the whole terrain in a built game. The builder then regenerates RVTF v1 for all scenes sharing that terrain. The graphical player requires regional RVTF v2 for larger terrains. Remove explicit legacy references for those terrains.

Height, X/Z and the terrain origin use double precision in metres. The returned unit normal uses single precision. Height, geometric normal and weights come from the same triangle. With fractional grid coordinates `fx >= fz` the triangle uses corners 00, 11 and 10. Otherwise it uses 00, 01 and 11. The far grid spans four cells per side. At a boundary, test the lower cell first on X, then on Z for each X. The first cell in manifest coverage owns the point even if only another neighbor is loaded.

## Reference

### Context::terrain

`ctx.terrain()` returns a callback-scoped `rve_sdk::terrain::Terrain<'_>`. Use [ABI 40](abi.md) or later. All result types below are in `rve_sdk::terrain`.

### Terrain::sample

```rust
pub fn sample(&self, terrain: Object, x: f64, z: f64, allow_approximate: bool)
    -> Result<TerrainSample, TerrainError>;
```

Pass `false` for exact data. Only `true` allows a far-grid fallback.

### TerrainSample

| Field | Meaning |
|---|---|
| `height: f64` | World Y in metres |
| `normal: Vec3` | Upward unit normal. Flat ground has `normal.y == 1.0` |
| `layers: Vec<TerrainLayer>` | Up to eight nonzero layers sorted by increasing ID |
| `approximate: bool` | True only for a far-grid sample |

### TerrainLayer

`id: u8` identifies the manifest layer. The positive barycentric values `weight: f64` sum to one within rounding error.

### Terrain::is_loaded

```rust
pub fn is_loaded(&self, terrain: Object, x: f64, z: f64) -> Result<bool, TerrainError>;
```

Returns `Ok(true)` only if an exact sample is available. Outside coverage and missing data both give `Ok(false)`.

### TerrainError

| Variant | Cause |
|---|---|
| `Outside` | No manifest cell covers this point |
| `NotLoaded` | No permitted sample is available |
| `InvalidObject` | The handle is stale or the object lacks a terrain component |
| `InvalidPoint` | NaN or infinity in X or Z |
| `Unavailable` | Missing host callback or unsupported response |

## Examples

Use the [script crate setup](getting-started.md). Each example replaces `Scripts/src/lib.rs` in full. Give the terrain object ID `ground` and make sure its surface covers the origin.

### Inspect the ground at startup

```rust
use rve_sdk::{Context, Params, Script};

struct Probe;
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let Some(ground) = ctx.find("ground") else { return };
        match ctx.terrain().sample(ground, 0.0, 0.0, false) {
            Ok(s) => ctx.log_info(format!("Height {}, first layer {}", s.height, s.layers[0].id)),
            Err(error) => ctx.log_warn(error.to_string()),
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Probe))
}
rve_sdk::export_scripts! { "Probe" => create }
```

### Keep a marker above gentle slopes

Attach `Marker` to a movable visual object without a rigid body. The marker follows horizontal movement, allows extra clearance for coarse previews and keeps its position on steep slopes.

```rust
use rve_sdk::{Context, Params, Script};

struct Marker;
impl Script for Marker {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let Some(ground) = ctx.find("ground") else { return };
        let marker = ctx.object();
        let Some([x, _, z]) = marker.world_position(ctx) else { return };
        let terrain = ctx.terrain();
        let Ok(ready) = terrain.is_loaded(ground, x.into(), z.into()) else { return };
        let Ok(s) = terrain.sample(ground, x.into(), z.into(), !ready) else { return };
        if s.normal.y >= 0.8 {
            let clearance = if s.approximate { 1.5 } else { 0.25 };
            marker.set_world_position(ctx, [x, (s.height + clearance) as f32, z]);
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Marker))
}
rve_sdk::export_scripts! { "Marker" => create }
```

## Pitfalls

- A hole or a point beyond the outer edges is outside coverage. If an editor resource is missing with collision disabled, coverage is unknown and the result is not loaded.
- Far data can smooth cliffs and mix different layers. Use exact queries for placement and gameplay. A failed chunk read may leave the far grid usable. A confirmed content hash mismatch disables both results for that chunk until the resource is replaced.
- Readiness can change between ticks. Never wait in a callback for a chunk to load.

## See also

[Terrain in Lua](../lua/terrain.md) · [Terrain collision](../../physics/terrain-collision.md)
