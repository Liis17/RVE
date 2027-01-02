# Volumetric fog

Fill a box with drifting fog for valleys, swamps, basements, smoke-filled rooms and visible light shafts.

## Concepts

Add a `volumetric_fog` [component](../scenes/components.md#volumetric_fog) to any object. In the editor use **GameObject → Volumetric Fog**, the Hierarchy create menu or **Add Component**. The box is centered on the object and follows its position, rotation and scale. `size` holds full dimensions in meters. Its Y component is the fog height. Selecting the object in the Scene view shows the box outline.

`density` and `opacity` are different controls. Density is the light extinction per meter. The background seen through `d` meters of uniform fog keeps `exp(-density * d)` of its light, so 0.15 hides about 78% behind 10 meters. Opacity limits the final coverage. At 0.6 even an endless fog layer leaves at least 40% of the background visible.

Animation comes from noise. `wind` moves the billows in world axes, `turbulence` changes their shape and `noise_strength` sets their contrast. With `noise_strength = 0` there are no billows and movement is invisible. `edge_softness` and `height_falloff` still shape the density. Fog follows scene time, so it stops when the time scale is 0.

Fog receives environment light at every quality level. The directional light reaches all levels, its shadows require Medium or High. Point and spot lights illuminate fog only at High. There a [projector](lighting-and-environment.md#objectsprojector) colors its beam with the picture.

## Reference

All component fields, defaults and limits are listed in the [component catalog](../scenes/components.md#volumetric_fog).

### Quality levels

| Level | Resolution | Ray steps | Noise | Sun shadows | Point and spot lights |
|---|---|---|---|---|---|
| Low | Quarter width and height | 12 | One layer | No | No |
| Medium | Half width and height | 24 | Two layers | Yes | No |
| High | Half width and height | 48 | Two layers | Yes | Up to 16 per screen region, with their shadows |

When more than 16 local lights reach one screen region and depth range, fog uses those that contribute most at the camera position. Meshes can still receive the others.

Resolution is relative to the camera's rendered image, after `render_scale`. All visible volumes of a view share one resolution. It is chosen by the best level among them, so one visible High volume makes Low volumes render at half resolution too. `receive_shadows = false` disables shadows of all lights inside that volume.

### `FogQuality`

Set the device-wide level in `bootstrap.rves` or in **Project Settings → General → Fog quality**.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| `FogQuality` | enum | Medium | Off, Low, Medium or High |

The component field `quality` selects how a volume uses it.

| Device-wide level | Component `global` | Component `low`, `medium` or `high` |
|---|---|---|
| Off | Hidden | Hidden |
| Low, Medium or High | Uses the device-wide level | Uses the component level |

Keep `global` for most volumes so players can choose a level. Use an explicit level for a volume that must keep its look, or for a background volume that never needs High.

### get_fog / fog

`object:get_fog()` · `object.fog(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with a `volumetric_fog` component. Required. |
| Result | Table with every component field / `abi::RveFogState`. |

Returns `nil` / `None` for a stale object or a missing component.

### set_fog / set_fog

`object:set_fog(table)` · `object.set_fog(ctx, &state)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with a `volumetric_fog` component. Required. |
| `table` / `state` | Lua changes only supplied fields. Rust replaces all fields. Limits match the component. |

Lua returns true on success, false for a stale object and raises an error for a missing component, an unknown field or an invalid value. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected`. An invalid value changes nothing.

### get_fog_quality / fog_quality

`rve.graphics.get_fog_quality()` · `ctx.fog_quality()`

No parameters. Returns `"off"`, `"low"`, `"medium"` or `"high"` / `Option<FogQuality>`. Rust returns `None` when the host does not provide fog control.

### set_fog_quality / set_fog_quality

`rve.graphics.set_fog_quality(quality)` · `ctx.set_fog_quality(quality)`

| Input | Type, default and limits |
|---|---|
| `quality` | `"off"`, `"low"`, `"medium"` or `"high"` / `FogQuality`. Required. |

Changes the device-wide level until the player exits. It survives scene changes and does not edit `bootstrap.rves`. In the editor it lasts until Play stops. Lua returns no value and raises an error for another name. Rust returns `Result<(), ComponentError>`.

## Examples

A minimal volume uses the default 10 × 4 × 10 meter box. Append it to a scene.

```toml
[[objects]]
id = "fog"
[objects.transform]
position = [0.0, 2.0, 0.0]
[objects.volumetric_fog]
```

For morning mist over a valley, use a wide box that thins out with height. Pair it with a shadowed sun from [lighting](lighting-and-environment.md) to see light shafts.

```toml
[[objects]]
id = "valley_mist"
[objects.transform]
position = [0.0, 4.0, 0.0]
[objects.volumetric_fog]
size = [120.0, 8.0, 120.0]
edge_softness = 6.0
height_falloff = 0.4
color = [0.9, 0.94, 1.0]
density = 0.08
opacity = 0.85
noise_scale = 12.0
noise_strength = 0.8
wind = [0.8, 0.0, 0.3]
turbulence = 0.2
anisotropy = 0.6
```

Lower the default level for weak devices in `bootstrap.rves`.

```text
WindowTitle=Orbit
FogQuality=Low
```

To thicken fog over ten seconds, save this as `Assets/scripts/fog_in.lua`, declare `/scripts/fog_in.lua` in scene assets and attach it as a [lite script](../scripting/lua/lifecycle.md) to the fog object.

```lua
local Script = {}
function Script:on_start()
    self.elapsed = 0
end
function Script:on_update(dt)
    if self.elapsed >= 10 then return end
    self.elapsed = math.min(self.elapsed + dt, 10)
    self.object:set_fog({density = 0.2 * self.elapsed / 10})
end
return Script
```

To apply a graphics menu choice, save this as `Assets/scripts/fog_quality.lua` and attach it to any object. F9 cycles through the levels, and the choice is kept in [save values](../scripting/lua/saves.md).

```lua
local Script = {}
local levels = {"off", "low", "medium", "high"}
function Script:on_start()
    local saved = rve.save.get("fog_quality")
    if saved then rve.graphics.set_fog_quality(saved) end
end
function Script:on_update()
    if not rve.input.key_pressed("F9") then return end
    local current = rve.graphics.get_fog_quality()
    for index, level in ipairs(levels) do
        if level == current then
            local next_level = levels[index % #levels + 1]
            rve.graphics.set_fog_quality(next_level)
            rve.save.set("fog_quality", next_level)
            return
        end
    end
end
return Script
```

The same controls in Rust use the [Probe project](../scripting/rust/getting-started.md). Replace the script implementation in `Scripts/src/lib.rs` and attach `Probe` to the fog object.

```rust
use rve_sdk::{Context, FogQuality, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let object = ctx.object();
        let Some(mut fog) = object.fog(ctx) else { return };
        fog.density = 0.3;
        fog.wind = [1.5, 0.0, 0.0];
        if let Err(error) = object.set_fog(ctx, &fog) {
            ctx.log_warn(error.to_string());
        }
    }

    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if !ctx.input().key_pressed(Key::F9) { return; }
        let next = match ctx.fog_quality() {
            Some(FogQuality::Off) => FogQuality::Low,
            Some(_) => FogQuality::Off,
            None => return,
        };
        if let Err(error) = ctx.set_fog_quality(next) {
            ctx.log_warn(error.to_string());
        }
    }
}
```

## Pitfalls

- Cost grows with the screen area covered by fog and with the number of overlapping volumes. A camera inside a volume pays for the whole image. Prefer one large volume to several overlapping ones.
- One view draws at most 16 volumes. When more are visible, the nearest ones are kept.
- Fog ends at the camera's far plane together with the scene. Raise `far` in the [camera settings](cameras.md) if a distant volume is cut off.
- Transparent meshes do not hide fog. Glass in front of a volume is fogged as if it stood behind it. Particles are drawn over fog.
- Fog has no motion vectors. Fast billows can leave trails with `taa`, `fsr` or `dlss`.
- Thin boxes and very dense fog need more ray steps. If banding appears, raise the quality, increase `edge_softness` or lower `density`.
- Wind follows world axes, not the object's rotation.
- Fog is visual only. It does not affect physics, sound or visibility tests, and the headless server does not draw it.

## See also

[Component catalog](../scenes/components.md) · [Lighting and environment](lighting-and-environment.md) · [Renderer settings](renderer-settings.md) · [Startup](../project/startup.md)
