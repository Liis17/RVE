# Skeletal animation

Attach `animator` to a non-static object with a `mesh_renderer`. The model supplies the skeleton. Its FBX animation stacks and optional additional FBX files supply motions.

## Concepts

Use a clip for a single action, a blend tree for a continuous control such as speed, or motion matching to select poses using a movement goal. Keep bone names consistent across exports. A skinned LOD can use its own bind matrices but must map its bones to the base skeleton by name.

## Reference

All fields below belong to `[objects.animator]`. Lists default to empty. Use finite numbers. Identifiers start with an ASCII letter or underscore and continue with ASCII letters, digits or underscores.

| Field | Meaning |
|---|---|
| `clips` | Declared additional FBX paths. The filename without extension becomes the clip name. Stems must be unique ignoring ASCII case. |
| `default_motion` | Optional nonempty motion name for startup. `play_on_start=true` permits automatic playback. |
| `looping=true`, `speed=1` | Default repeat mode and nonnegative playback multiplier. |
| `blend_trees` | Each table requires identifier `name`, identifier `parameter` and 1–16 `points`. Each point requires nonempty `clip` and finite `threshold` in strictly increasing order. Intermediate values mix neighboring clips. |
| `matching` | Each table requires identifier `name` and 1–256 `clips`. `bones=[]` accepts up to 16 nonempty skeleton node names. Positive `search_interval=0.1` and nonnegative `blend_time=0.1` are seconds. Nonnegative `pose_weight`, `velocity_weight` and `trajectory_weight` each default to 1. |
| `matching.clips` | Each entry requires nonempty `clip`. Model-space `velocity=[0,0,0]` in m/s, `looping=true` and empty `tag` by default. A nonempty tag must be an identifier. Tagged goals filter candidates by tag. |
| `markers` | Each entry requires nonempty `clip`, identifier `name` and nonnegative `time` in seconds. Duplicate triples fail validation. `marker_min_weight=0.5` (0–1) filters events from low-weight clips. |

Use distinct motion names across trees and matching entries. Avoid collisions with external clip stems. Structural errors reject the scene. Verify clip names against the exported animation stacks as well.

## Examples

### Play an embedded clip

Use `Assets/models/hero.fbx` containing a skinned model and an `Idle` stack. Append to the [minimal scene](scene-files.md).

```toml
[[assets]]
path = "/models/hero.fbx"
[[objects]]
id = "hero"
[objects.transform]
position = [0.0, -1.0, -4.0]
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
default_motion = "Idle"
```

### Blend walking and running

Use this block instead, with matching FBX exports under `Assets/anims/`. The two motion definitions let you choose either speed control or a movement goal.

```toml
[[assets]]
path = "/models/hero.fbx"
[[assets]]
path = "/anims/walk.fbx"
[[assets]]
path = "/anims/run.fbx"
[[objects]]
id = "hero"
[objects.transform]
position = [0.0, -1.0, -4.0]
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
clips = ["/anims/walk.fbx", "/anims/run.fbx"]
default_motion = "Travel"
[[objects.animator.blend_trees]]
name = "Travel"
parameter = "speed"
points = [{clip="walk", threshold=1.0}, {clip="run", threshold=4.0}]
[[objects.animator.matching]]
name = "Stride"
clips = [{clip="walk", velocity=[0.0,0.0,-1.0]}, {clip="run", velocity=[0.0,0.0,-4.0]}]
[[objects.animator.markers]]
clip = "walk"
name = "FootDown"
time = 0.0
```

### Play once and return to locomotion

Save `Assets/scripts/intro.lua`, declare `/scripts/intro.lua` in scene assets and append `[[objects.lite_scripts]]` with `path = "/scripts/intro.lua"` to the hero above.

```lua
local Intro = {}
function Intro:on_start()
  local hero = rve.find(self.object.id)
  hero:set_animation_parameter("speed", 2.5)
  hero:play_animation("walk", {fade=0.2, loop=false, ["then"]="Travel"})
end
return Intro
```

To switch to matching, call `hero:play_animation("Stride")` and `hero:set_animation_goal({x=0,y=0,z=-3})` in the same callback. Read the selected clip with `hero:get_animation_match()`. Listen for `animation_finished` in `on_message` and markers in `on_animation_marker`.

For Rust, use this standalone `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with `name = "Intro"` instead of the Lua script.

```rust
use rve_sdk::{Context, Params, PlayAnimationOptions, Script};

struct Intro;
impl Script for Intro {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let hero = ctx.object();
        let options = PlayAnimationOptions {
            fade: 0.2, looping: Some(false), then: Some("Travel"),
        };
        if hero.play_animation(ctx, "walk", options).is_err() {
            ctx.log_warn("Cannot play walk");
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Intro))
}
rve_sdk::export_scripts! { "Intro" => create, }
```

## See also

[Lua animation controls](../scripting/lua/README.md) · [Rust animation controls](../scripting/rust/README.md) · [Models](assets.md)
