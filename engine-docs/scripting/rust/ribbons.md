# Ribbons and trails

Change the ribbon of a spline and draw trails from scripts.

## Concepts

See [ribbons and trails](../../scenes/ribbons.md) for the components and their limits. The material, source and distances come from the scene. The component must already be on the object: a script cannot add or remove it.

Settings are visible to later calls in the same callback. Points and commands are applied in the order of the calls when the callback ends, after the settings. Up to 256 trail commands fit in one callback. The calls work on a dedicated server, where nothing is drawn.

Ribbon and trail methods first appeared in ABI 41. Precise trail points require ABI 42. Older hosts reject newer modules at load time. If a compatible host omits a callback, the corresponding method returns `RibbonError::Unavailable`.

## Precise trail points

Use `object.add_trail_point64(ctx, [x, y, z], normal)` with `[f64; 3]` and a `Vec3` normal on ABI 42. This uses the same active-object and `points` source requirements as the original method.

## Reference

### SplineMesh

```rust
pub struct SplineMesh {
    pub visible: bool,
    pub width: f32,
    pub color: [f32; 4],
}
```

`width` is above 0 in world metres. `color` is a linear RGBA multiplier with nonnegative RGB and alpha from 0 to 1.

### Trail

```rust
pub struct Trail {
    pub emitting: bool,
    pub width: f32,
    pub lifetime: f32,
    pub fade_time: f32,
    pub color: [f32; 4],
}
```

`lifetime` is above 0 seconds and `fade_time` is from 0 to `lifetime`. `width` acts only on trails with the `points` source.

### RibbonError

```rust
pub enum RibbonError {
    Unavailable,
    Rejected,
}
```

`Rejected` means that the object does not exist or has no such component, a value is outside its limits, the trail has another source, the object is inactive, the callback used up its commands or cannot change the world.

### Object::spline_mesh

```rust
pub fn spline_mesh(&self, ctx: &Context<'_>) -> Result<Option<SplineMesh>, RibbonError>;
```

Returns `None` when the object has no `spline_mesh`.

### Object::set_spline_mesh

```rust
pub fn set_spline_mesh(
    &self,
    ctx: &mut Context<'_>,
    mesh: &SplineMesh,
) -> Result<(), RibbonError>;
```

Writes all fields. Read the current value first to change one of them.

### Object::trail

```rust
pub fn trail(&self, ctx: &Context<'_>) -> Result<Option<Trail>, RibbonError>;
```

Returns `None` when the object has no `trail_renderer`.

### Object::set_trail

```rust
pub fn set_trail(&self, ctx: &mut Context<'_>, trail: &Trail) -> Result<(), RibbonError>;
```

Writes all fields and keeps the points. Turning `emitting` off ends the section.

### Object::add_trail_point

```rust
pub fn add_trail_point(
    &self,
    ctx: &mut Context<'_>,
    position: Vec3,
    normal: Vec3,
) -> Result<(), RibbonError>;
```

Adds a contact point in world space to a trail with the `points` source. The normal must not be zero and the object must be active. A trail that does not emit ignores the point.

### Object::break_trail

```rust
pub fn break_trail(&self, ctx: &mut Context<'_>) -> Result<(), RibbonError>;
```

Ends the section. The next point starts a new one without a bridge.

### Object::clear_trail

```rust
pub fn clear_trail(&self, ctx: &mut Context<'_>) -> Result<(), RibbonError>;
```

Removes all points at once.

## Examples

### Cut a groove in the ground

Follow the tip of the sword from the [scene example](../../scenes/ribbons.md#sword-with-a-groove-and-an-arc) and cast a short ray down every 5 centimetres. This is the complete `Scripts/src/lib.rs`. Attach the script `Groove` to the `sword` object.

```rust
use rve_sdk::{Context, Params, Script, Vec3};

const STEP: f32 = 0.05;
const MAX_RAYS: f32 = 32.0;
const REACH: f32 = 0.15;

#[derive(Default)]
struct Groove {
    previous: Option<Vec3>,
}

impl Script for Groove {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        let (Some(groove), Some(tip)) = (ctx.find("groove"), ctx.find("sword_tip")) else {
            return;
        };
        let Some([x, y, z]) = tip.world_position(ctx) else {
            return;
        };
        let to = Vec3::new(x, y, z);
        let from = self.previous.replace(to).unwrap_or(to);
        let delta = to - from;
        let rays = (delta.length() / STEP).ceil().clamp(1.0, MAX_RAYS) as u32;
        for ray in 1..=rays {
            let origin = from + delta * (ray as f32 / rays as f32);
            let hit = ctx.physics().raycast(
                [origin.x, origin.y + REACH, origin.z],
                [0.0, -1.0, 0.0],
                2.0 * REACH,
            );
            let result = match hit {
                Ok(Some(hit)) => {
                    let [px, py, pz] = hit.point;
                    let [nx, ny, nz] = hit.normal;
                    groove.add_trail_point(ctx, Vec3::new(px, py, pz), Vec3::new(nx, ny, nz))
                }
                _ => groove.break_trail(ctx),
            };
            if let Err(error) = result {
                ctx.log_warn(error.to_string());
                return;
            }
        }
    }
}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::<Groove>::default())
}

rve_sdk::export_scripts! { "Groove" => create }
```

### Turn the arc on

```rust
use rve_sdk::{Context, RibbonError, Trail};

fn set_swinging(ctx: &mut Context<'_>, swinging: bool) -> Result<(), RibbonError> {
    let object = ctx.object();
    if let Some(trail) = object.trail(ctx)? {
        object.set_trail(ctx, &Trail { emitting: swinging, ..trail })?;
    }
    Ok(())
}
```

The same calls in [Lua](../lua/ribbons.md).

## Pitfalls

- Without `break_trail` a lost contact is joined to the next one when they are closer than `break_distance`.
- A sword with a collider can be hit by its own rays. Use `raycast_with_options` and pass the sword as `ignore`. Without a collider this option is an error.
- Keep the groove on its own object. Removing an object removes its trail at once.

## See also

[Ribbons in scenes](../../scenes/ribbons.md) · [Physics](physics.md) · [Splines](splines.md)
