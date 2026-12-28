# Splines

Read and edit the spline of an object and find places along it.

## Concepts

See [splines](../../scenes/splines.md) for kinds, `t`, distance and limits. Points are local to the object. Queries return world positions and metres. The same calls work on a dedicated server. Spline methods require script ABI 39 or later. Older hosts reject ABI 39 modules at load time. If a compatible host omits a spline callback, the corresponding method returns `SplineError::Unavailable`.

Point indices start at 0. Edits are visible to later calls in the same callback. A query uses the object's current transform, including changes from callbacks that already finished. An object spawned in the same callback cannot be used yet.

## Precise samples

`Object::sample_spline64(ctx, t)` and `Object::sample_spline_distance64(ctx, distance)` return `Result<Option<SplineSample64>, SplineError>` with `position: [f64; 3]`. Sampling uses pending curve edits and the committed world transform, including parent rotation and scale. The absolute point is in metres. Control points, tangent, length, distance and parameter retain single precision.

## Reference

### Spline

```rust
pub struct Spline {
    pub kind: SplineKind,
    pub closed: bool,
    pub points: Vec<SplinePoint>,
}
```

Holds up to 1024 points. The default is an open Catmull-Rom curve without points.

### SplineKind

```rust
pub enum SplineKind {
    Linear,
    CatmullRom,
    Bezier,
}
```

### SplinePoint

```rust
pub struct SplinePoint {
    pub position: Vec3,
    pub in_tangent: Vec3,
    pub out_tangent: Vec3,
}
```

The tangents are offsets from the position and act only on `Bezier`.

### SplinePoint::new

```rust
pub const fn new(position: Vec3) -> Self;
```

Returns a point without tangents.

### SplineSample

```rust
pub struct SplineSample {
    pub position: Vec3,
    pub tangent: Vec3,
    pub t: f32,
    pub distance: f32,
}
```

`position` is in world space and `tangent` is a unit world direction, zero when the curve has none. `t` and `distance` are the values after clamping or wrapping.

### SplineError

```rust
pub enum SplineError {
    Unavailable,
    Rejected,
}
```

`Rejected` means that the object does not exist, a value is not finite, an index or the point count is out of range, or the callback cannot change the world.

### Object::spline

```rust
pub fn spline(&self, ctx: &Context<'_>) -> Result<Option<Spline>, SplineError>;
```

Returns a copy of the spline, `None` when the object has none.

### Object::set_spline

```rust
pub fn set_spline(&self, ctx: &mut Context<'_>, spline: &Spline) -> Result<(), SplineError>;
```

Replaces the whole spline or creates it.

### Object::remove_spline

```rust
pub fn remove_spline(&self, ctx: &mut Context<'_>) -> Result<(), SplineError>;
```

Succeeds also when there was no spline.

### Object::insert_spline_point

```rust
pub fn insert_spline_point(
    &self,
    ctx: &mut Context<'_>,
    index: usize,
    point: SplinePoint,
) -> Result<(), SplineError>;
```

Inserts before `index`. An index equal to the point count appends. Fails without a spline.

### Object::set_spline_point

```rust
pub fn set_spline_point(
    &self,
    ctx: &mut Context<'_>,
    index: usize,
    point: SplinePoint,
) -> Result<(), SplineError>;
```

### Object::remove_spline_point

```rust
pub fn remove_spline_point(&self, ctx: &mut Context<'_>, index: usize) -> Result<(), SplineError>;
```

### Object::spline_length

```rust
pub fn spline_length(&self, ctx: &Context<'_>) -> Result<Option<f32>, SplineError>;
```

Returns the world length in metres, `None` without a spline or points.

### Object::sample_spline

```rust
pub fn sample_spline(&self, ctx: &Context<'_>, t: f32) -> Result<Option<SplineSample>, SplineError>;
```

`t` from 0 to 1 is split evenly between the segments. An open curve clamps it, a closed one wraps it.

### Object::sample_spline_distance

```rust
pub fn sample_spline_distance(
    &self,
    ctx: &Context<'_>,
    distance: f32,
) -> Result<Option<SplineSample>, SplineError>;
```

The distance is in world metres from the first point, clamped or wrapped the same way.

## Examples

### Move along a spline

Move a cube around the object `loop` from the [scene example](../../scenes/splines.md#closed-bézier-loop) at two metres per second. This is the complete `Scripts/src/lib.rs`. Attach the script `Follow` to the cube.

```rust
use rve_sdk::{Context, Params, Script};

#[derive(Default)]
struct Follow {
    distance: f32,
}

impl Script for Follow {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        let Some(path) = ctx.find("loop") else { return };
        self.distance += 2.0 * dt;
        match path.sample_spline_distance(ctx, self.distance) {
            Ok(Some(sample)) => {
                self.distance = sample.distance;
                let position = sample.position;
                ctx.object()
                    .set_world_position(ctx, [position.x, position.y, position.z]);
            }
            Ok(None) => {}
            Err(error) => ctx.log_warn(error.to_string()),
        }
    }
}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::<Follow>::default())
}

rve_sdk::export_scripts! { "Follow" => create }
```

### Build a route at run time

```rust
use rve_sdk::{Context, Script, Spline, SplineKind, SplinePoint, Vec3};

struct Route;

impl Script for Route {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let object = ctx.object();
        let route = Spline {
            kind: SplineKind::Linear,
            closed: false,
            points: vec![
                SplinePoint::new(Vec3::new(0.0, 0.0, 0.0)),
                SplinePoint::new(Vec3::new(4.0, 0.0, 0.0)),
            ],
        };
        if let Err(error) = object.set_spline(ctx, &route) {
            ctx.log_warn(error.to_string());
        }
    }
}
```

The same calls in [Lua](../lua/splines.md).

## Pitfalls

- `sample_spline` moves at an uneven speed when `t` grows evenly. Use the distance for constant speed.
- `spline` copies all points. Do not call it every frame only to read a position.
- A distance query measures the whole curve. Many objects on splines with hundreds of points cost noticeable time.

## See also

[Splines in scenes](../../scenes/splines.md) · [World and objects](world-and-objects.md) · [Vectors and rotations](math.md)
