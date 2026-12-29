# Navigation

Find paths over the navigation mesh baked for the current scene.

## Concepts

Bake the [navigation mesh](../../scenes/navigation.md) first. A path is a list of world points on the surface; walk from one to the next in straight lines. On a small mesh the query returns its result in the same call. A [large mesh](../../scenes/navigation.md#concepts) is read in the background: until the answer is ready the query returns `NavError::Unavailable`, and a later call with the same points returns the path. It works on the dedicated server. All types except `Context` are in `rve_sdk::navigation`. Needs script ABI 36.

## Precise path points

`ctx.navigation().find_path64(from, to)` takes two `[f64; 3]` points and returns `Result<NavPath64, NavError>`. Each element in `points` is an absolute `[f64; 3]` in metres.

The 256-point limit and complete and partial statuses still apply. For a streamed map, repeat the request with the same endpoints while the result is unavailable. A manually installed single-precision `NavGraph` always reports unavailable for this method. Use `find_path` for that graph.

## Reference

### Context::navigation

```rust
pub fn navigation(&self) -> Navigation<'_>;
```

Returns access to the mesh of the current scene for this callback. Never fails; a missing mesh is reported by the query.

### Navigation

```rust
pub struct Navigation<'a> { /* private fields */ }
```

Borrowed access valid during one callback.

### Navigation::find_path

```rust
pub fn find_path(&self, from: Vec3, to: Vec3) -> Result<NavPath, NavError>;
```

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `from` | [`Vec3`](math.md#vec3) | Required | Finite world position near the feet of the agent |
| `to` | [`Vec3`](math.md#vec3) | Required | Finite world position |

Returns a path or the reason there is none. During a scene change `on_destroy` of the old scene still sees the old mesh, and `on_start` of the new scene sees the new one.

### NavPath

```rust
pub struct NavPath {
    pub status: NavPathStatus,
    pub points: Vec<Vec3>,
}
```

`points` holds 1–256 world points from the start to the end, both included, placed on the surface.

### NavPathStatus

```rust
pub enum NavPathStatus {
    Complete,
    Partial,
}
```

`Complete` reaches the goal. `Partial` ends at the reachable point closest to the goal, because the goal is unreachable or off the mesh.

### NavError

```rust
pub enum NavError {
    Unavailable,
    StartOffMesh,
    SearchLimit,
    PathTooLong,
    InvalidPoint,
}
```

| Variant | Meaning |
|---|---|
| `Unavailable` | The scene has no usable mesh, a large mesh has no answer yet, reading it failed, or the script is still being created. Query from `on_start` or later and repeat the call with the same points |
| `StartOffMesh` | No surface under `from` within the baked agent height |
| `SearchLimit` | The search made 65,536 steps without an answer |
| `PathTooLong` | The path needs more than 256 points |
| `InvalidPoint` | A coordinate is not finite, which the host checks before looking for a mesh, or it is far outside any possible world |

Implements `std::error::Error` and `Display`.

## Examples

Use the [Probe crate](getting-started.md) and replace its implementation in `Scripts/src/lib.rs`. Keep the factory and export. Attach Probe to an object standing on the mesh.

### Check whether a point is reachable

```rust
use rve_sdk::{Context, Script, Vec3};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let object = ctx.object();
        let Some([x, y, z]) = object.world_position(ctx) else { return };
        match ctx.navigation().find_path(Vec3::new(x, y, z), Vec3::new(6.0, 0.0, 0.0)) {
            Ok(path) => ctx.log_info(format!("{:?}, points: {}", path.status, path.points.len())),
            Err(error) => ctx.log_warn(format!("No path: {error}")),
        }
    }
}
```

### Follow a path

Walk to the object `target` at two metres per second and look for a new path twice a second. This is the complete `Scripts/src/lib.rs`; attach the script `Guard`.

```rust
use rve_sdk::{Context, Params, Script, Vec3};

#[derive(Default)]
struct Guard {
    wait: f32,
    points: Vec<Vec3>,
    next: usize,
}

impl Script for Guard {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        let object = ctx.object();
        let Some([x, y, z]) = object.world_position(ctx) else { return };
        let mut position = Vec3::new(x, y, z);
        self.wait -= dt;
        if self.wait <= 0.0 {
            self.wait = 0.5;
            let target = ctx.find("target").and_then(|target| target.world_position(ctx));
            if let Some([x, y, z]) = target {
                if let Ok(path) = ctx.navigation().find_path(position, Vec3::new(x, y, z)) {
                    self.points = path.points;
                    self.next = 1;
                }
            }
        }
        let mut step = 2.0 * dt;
        while let Some(&goal) = self.points.get(self.next) {
            let offset = goal - position;
            let distance = offset.length();
            if distance > step {
                position = position + offset * (step / distance);
                break;
            }
            position = goal;
            step -= distance;
            self.next += 1;
        }
        object.set_world_position(ctx, [position.x, position.y, position.z]);
    }
}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::<Guard>::default())
}

rve_sdk::export_scripts! { "Guard" => create }
```

The same calls in [Lua](../lua/navigation.md).

## Pitfalls

- An object pivot in the middle of a tall body can be higher above the floor than the agent height. Subtract the pivot offset before the query.
- A path is a snapshot. Moving bodies and spawned objects are not on the mesh; combine paths with a [character controller](physics.md#charactercontroller) for collisions.
- Each query costs time on the scripts thread. Spread queries of many agents over several frames.
- On a large mesh keep the start and the goal and repeat the call with the same values until the answer comes. The current position of a moving object starts a new search each time, and a long search may then never deliver its answer. See the [Lua example](../lua/navigation.md#collect-the-answer-on-a-large-mesh).
- Points are 32-bit numbers. 10,000 km from the origin they are rounded to about 1 metre, although the search itself is exact.
- Libraries built with ABI 36 do not load on older hosts.

## See also

[Navigation mesh](../../scenes/navigation.md) · [Physics](physics.md) · [World and objects](world-and-objects.md)
