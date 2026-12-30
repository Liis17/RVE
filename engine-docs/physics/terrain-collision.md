# Terrain collision

Terrain provides static collision for bodies, character controllers and physics queries in the player, headless server and embedded editor Play.

## Concepts

An active terrain object with `collides = true` creates one static body per loaded collision chunk. Two objects referencing the same terrain each have their own bodies. Each body uses the object's collision layer and optional physical material. Collision follows the same two triangles per cell as the visible height surface, including the chunk's height base and the object's translation. Missing chunks have no surface.

### Pending collision

The player loads collision around the camera and along the next second of motion of dynamic and kinematic bodies, with a 32 m margin. A distant crate can rest on terrain even when only the coarse surface is visible. Embedded Play loads required collision chunks before the simulation step on large maps. It checks the collision matrix for each placement, including controller sweeps, newly spawned bodies and bodies kept across scene changes. A camera can still load nearby chunks on any layer. If the required supports would exceed 4,096 active terrain bodies across the scene, Play reports the limit before installing an incomplete set. Small embedded Play terrains keep all collision chunks ready.

A disabled collider neither requests terrain nor holds its body in place. Re-enabling it restores both checks on the next physics step. A dynamic body whose swept bounds intersect a pending chunk and its height range stays in place until collision arrives. It acts as a static obstacle, stays fixed when a joint moves the other body, and resumes with its saved velocity. Changing velocity or applying an impulse that changes motion makes the body check its new path. Repeating the current velocity preserves the blocked path. Forces applied during the hold are discarded. Teleports, including network corrections, and collider changes still apply. Bodies entirely above or below the range can move.

Character movement pauses at a pending surface, including recovery from penetration, step probes, sliding and downward snapping. The controller requests support without replaying the move. With step height and snap distance both zero, a stationary controller checks the capsule itself and any actual recovery motion. Dynamic bodies also check their motion after impacts, during CCD and before contact or joint corrections. A kinematic platform can move ahead of loading and leave a passenger behind. Raycasts, overlaps and shape casts cannot find terrain in pending chunks. A damaged chunk stays pending until reload.

## Reference

### Scene settings

Use the [terrain component](../scenes/components.md#terrain) on a static root object with zero rotation and unit scale. Declare its `.rveterrain` and optional `.rvephysmat` in `[[assets]]`.

| Setting | Default | Behavior |
|---|---|---|
| `collides: bool` | `true` | Create chunk bodies; `false` leaves terrain visible without collision |
| `physics_material: path` | absent | `.rvephysmat` for every chunk; absent means static and dynamic friction 0.5, bounciness 0 |
| Object `layer: integer` | `0` | Collision matrix and query layer filters apply to every chunk |

Terrain cannot also have `collider`, `rigid_body` or `character_controller`. It cannot be a prefab or use `keep_on_load`. Invalid combinations or unresolved materials reject scene loading. Startup scene-load errors exit with code 2.

Deactivating a terrain removes all its chunk bodies. Reactivation of fully loaded terrain restores the prepared bodies if they fit within 4,096. Otherwise that placement stays without collision and the engine logs a warning. A streamed placement registers its coverage even if it must wait for slots. A failed scene preparation retains the current scene.

### Dedicated server

The server loads the whole scene's terrain when both conditions hold.

- Distinct manifest paths total at most 1,024 chunks, including inactive objects and objects with collision disabled.
- Active colliding placements with valid origins total at most 4,096 potential chunk bodies. Each copy counts separately.

Above either threshold the entire scene streams automatically. Startup still checks every chunk, including shared edges and corners, before installing the supports needed by the initial physics scene. A required set that cannot fit fails startup. For example, 4,097 identical placements can start with no required support, but a required chunk on that path would need 4,097 bodies.

During play the server uses the positions of active replicas owned by connected peers, including children without colliders. This works independently of network interest filtering. Sleeping bodies keep their supports. The server checks current and blocked motion before looking one second ahead with a 32 m margin. Surface sampling and prediction use the current collider position even when a body is waiting to cross a gap. Pending character moves use the controller’s collision layer after all layer changes for that step. Missing collision needed now takes priority over surface samples for installed supports. The server reads local project files or packaged archives. If the resource queue is full or another read temporarily holds the memory budget, the server retries the background read after three ticks. Clients never supply terrain paths or receive terrain data.

The scene can hold up to 4,096 chunk bodies within the overall 16,384-body budget. Every ordinary body consumes a slot even with its collider disabled. For example, 12,289 ordinary bodies leave 4,095 slots. Copies share height data but each active colliding copy needs its own body. The server counts all ordinary bodies added before the next step, including those created after a terrain activation. If the budget shrinks, it cancels new chunk bodies first and then releases unused copies before giving up a working support. Missing copies wait for free slots. A committed terrain layer change applies to installed bodies, pending regions and future bodies in the same physics step. Under pressure the server drops predictive loads and preserves working supports where possible. Affected dynamic bodies and characters wait for missing collision while the rest of the scene continues. A changed or corrupt chunk stays unavailable until scene reload.

### Queries and callbacks

Use the existing [Lua and Rust physics queries](scripting.md). Raycasts and shape casts return the terrain **object**, not a chunk identifier. Overlap arrays contain one entry per intersected body: the same terrain object can appear more than once at a seam. Collision callbacks also identify the terrain object. Setting `ignore` to that object excludes **all** of its chunks. Layer masks apply normally; terrain bodies are not triggers.

Terrain has no collider component exposed by `get_collider` or `set_collider`; rigid-body commands cannot move it. Queries use the physics snapshot, so newly activated bodies become visible with a subsequent physics result. A query miss is `nil` in Lua or `Ok(None)` in Rust; overlap misses are empty arrays. Invalid input and geometry candidate/numerical limits report a query error rather than a partial result. See the query reference for each signature, options and errors.

## Examples

### Minimal colliding ground

In the editor choose **GameObject → Terrain**, name it Ground, and save its asset. This creates `Assets/Ground.rveterrain`, its first chunk and layer PNG. Save the following as `Assets/scenes/terrain.rvescene`, add `/scenes/terrain.rvescene` to the project's scene list, and open it. The falling sphere needs no rendering model to exercise collision.

```toml
[[assets]]
path = "/Ground.rveterrain"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ground"
static = true
[objects.terrain]
terrain = "/Ground.rveterrain"
[[objects]]
id = "ball"
[objects.transform]
position = [2.0, 3.0, 2.0]
[objects.collider]
shape = "sphere"
radius = 0.5
[objects.rigid_body]
kind = "dynamic"
mass = 1.0
```

Set `collides = false` below `terrain` and restart Play to let the ball fall through the visible ground. Restore `true` to enable collision again.

### Shared ground material and a seam

Add chunk `(1, 0)` to Ground in Inspector and save. Save this complete material as `Assets/ground.rvephysmat`:

```toml
static_friction = 0.7
dynamic_friction = 0.6
bounciness = 0.0
```

Save this scene as `Assets/scenes/seam.rvescene` and register it in the project. With Ground's default `cell_size = 1`, the seam is at X = 256. This scene creates two terrain bodies and a controller. Attach your movement script to `player` as described in [movement examples](scripting.md#examples).

```toml
[[assets]]
path = "/Ground.rveterrain"
[[assets]]
path = "/ground.rvephysmat"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ground"
static = true
[objects.terrain]
terrain = "/Ground.rveterrain"
collides = true
physics_material = "/ground.rvephysmat"
[[objects]]
id = "player"
[objects.transform]
position = [255.5, 1.0, 2.0]
[objects.character_controller]
radius = 0.35
height = 1.1
max_slope_deg = 45.0
use_gravity = true
```

### Minimal height probe: Lua and Rust

For Lua save `Assets/scripts/terrain-probe.lua`. In either ground scene declare that script in `[[assets]]` and attach `[[objects.lite_scripts]]` with `path = "/scripts/terrain-probe.lua"` to `camera`.

```lua
local Probe = {}
function Probe:on_start()
  local hit = rve.physics.raycast({x=2,y=50,z=2}, {x=0,y=-1,z=0}, 100)
  if hit then
    rve.log_info(hit.object.id .. " height=" .. tostring(hit.point.y))
  end
end
return Probe
```

Rust alternative: save as your script crate's `src/lib.rs`, build scripts, and attach `[[objects.heavy_scripts]]` with `name = "TerrainProbe"` to `camera`. Do not attach the Lua alternative as well unless both logs are desired. The crate uses the project's SDK dependency and build setup from [Rust scripts](../scripting/rust/README.md).

```rust
use rve_sdk::{Context, Params, Script};
struct TerrainProbe;
impl Script for TerrainProbe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Ok(Some(hit)) = ctx.physics().raycast([2.0, 50.0, 2.0], [0.0, -1.0, 0.0], 100.0) {
            ctx.log_info(format!("Terrain height: {}", hit.point[1]));
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(TerrainProbe)) }
rve_sdk::export_scripts! { "TerrainProbe" => create, }
```

### Check a seam and exclude the entire ground: Lua and Rust

Use the two-chunk scene above. Replace `terrain-probe.lua` with this script and attach it to `camera`. The small sphere intersects both flat chunk surfaces at the seam. The first log can include the same object twice; ignoring ground removes both entries. The downward cast reports ground.

```lua
local Probe = {}
function Probe:on_start()
  local ground = rve.find("ground")
  local center = {x=256,y=0.1,z=2}
  local hits = rve.physics.overlap_sphere(center, 0.5)
  rve.log_info("Chunk hits: " .. tostring(#hits))
  local ignored = rve.physics.overlap_sphere(center, 0.5, {ignore=ground})
  rve.log_info("After ignoring ground: " .. tostring(#ignored))
  local hit = rve.physics.sphere_cast({x=256,y=3,z=2}, 0.3, {x=0,y=-5,z=0})
  if hit then rve.log_info("Cast: " .. hit.object.id) end
end
return Probe
```

Rust alternative: replace `src/lib.rs`, rebuild scripts and keep the `TerrainProbe` attachment.

```rust
use rve_sdk::{Context, Params, QueryOptions, Script};
struct TerrainProbe;
impl Script for TerrainProbe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let Some(ground) = ctx.find("ground") else { return };
        let ignore = [ground];
        let options = QueryOptions { ignore: &ignore, ..Default::default() };
        let hits = ctx.physics().overlap_sphere([256.0, 0.1, 2.0], 0.5, QueryOptions::default());
        let ignored = ctx.physics().overlap_sphere([256.0, 0.1, 2.0], 0.5, options);
        if let (Ok(hits), Ok(ignored)) = (hits, ignored) {
            ctx.log_info(format!("Chunk hits: {}; ignored: {}", hits.len(), ignored.len()));
        }
        if let Ok(Some(hit)) = ctx.physics().sphere_cast(
            [256.0, 3.0, 2.0], 0.3, [0.0, -5.0, 0.0], 0.02, QueryOptions::default()
        ) {
            ctx.log_info(format!("Cast height: {}", hit.point[1]));
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(TerrainProbe)) }
rve_sdk::export_scripts! { "TerrainProbe" => create, }
```

## Pitfalls

Terrain contacts recover bodies penetrating below the height surface upward. This contact recovery is one-sided; shape casts and CCD still detect both sides. Raycasts also hit from above or below, and their normal follows triangle winding (upward for terrain), even for a ray from below. Triangle-mesh contacts remain two-sided.

- Chunk seams use separate contact manifolds. They are not welded into one collision mesh; match all shared heights. For a sphere whose center is on or above the triangle plane, contacts use the closest point, including edges and vertices. When its center is below the plane, recovery uses the upward surface orientation and signed plane distance. This preserves shallow vertical contacts on plateaus beside descending slopes.
- Sphere, box, capsule and convex hull can collide with terrain. Two nonconvex surfaces (terrain/terrain, terrain/triangle mesh or triangle mesh/triangle mesh) do not collide, including trigger pairs. A static triangle-mesh trigger above terrain can still detect convex bodies.
- [CCD](simulation.md#continuous-collision-detection) checks candidate triangles separately, so a floor contact does not hide a wall on the same mesh. The per-query triangle limit also applies to these sweeps. Dynamic bodies held during terrain streaming act as stationary obstacles.
- Large overlap shapes or sweeps over dense grids can exceed the budget of 16,384 candidate triangles per tested body pair and fail. Simulation can skip failed pairs and log degraded results. Reduce the query footprint or split the operation. Raycasts use grid traversal instead of the volume-query triangle budget.
- Terrain collision is frozen when the scene is prepared. Editing terrain during Play does not rebuild its physics; Stop and restart. Embedded Play starts with the saved editor snapshot. Each scene change pins the incoming terrain files before switching, including chunks outside the current view.
- Network play compares colliding terrain during the handshake: object position, active state and layer, physics material, cell size, heights and the set of chunks. A client whose terrain differs from the server is refused with the scene version mismatch reason. Texture layers, foliage and terrain with `collides = false` are not compared. The player reads all colliding chunks at network startup, including those outside the streaming radius. Distribute identical terrain files to all peers.

## See also

[Terrain format](../scenes/terrain.md) · [Simulation](simulation.md) · [Queries](scripting.md) · [Terrain Inspector](../editor/terrain-tools.md) · [Play](../editor/play-mode.md)
