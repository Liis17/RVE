# Skeletal animation

Attach `animator` to a non-static object with a `mesh_renderer`. The model supplies the skeleton. Its FBX animation stacks or [glTF animations](assets.md#gltf-20) and optional additional FBX or glTF files supply motions.

## Concepts

Use a clip for a single action, a blend tree for a continuous control such as speed, or motion matching to select poses using a movement goal. Keep bone names consistent across exports. A skinned LOD can use its own bind matrices but must map its bones to the base skeleton by name.

## Reference

All fields below belong to `[objects.animator]`. Lists default to empty. Use finite numbers. Identifiers start with an ASCII letter or underscore and continue with ASCII letters, digits or underscores.

### `[objects.animator]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `inherit_pose` | bool | false | Use the direct parent's final pose. The parent must have its own animator. Leave all other animator fields at their defaults. |
| `clips` | paths | [] | Additional `.fbx`, `.gltf` or `.glb` motions with distinct stems |
| `default_motion` | string | absent | Nonempty startup motion |
| `play_on_start` | bool | true | Start automatically |
| `looping` | bool | true | Repeat playback |
| `speed` | number | 1 | Nonnegative playback rate |
| `blend_trees` | tables | [] | Named parameter blends |
| `matching` | tables | [] | Motion matching definitions |
| `markers` | tables | [] | Timed clip events |
| `marker_min_weight` | number | 0.5 | 0–1 minimum event weight |

The filename stem of each additional file becomes its clip name; a file with several animations adds `stem:animation` clips. glTF files have no marker data: add markers in the scene. Stems must be unique ignoring ASCII case.

### `[[objects.animator.blend_trees]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `name` | string | required | Unique motion identifier |
| `parameter` | string | required | Identifier of the numeric blend control |
| `points` | tables | required | 1–16 samples interpolated between adjacent thresholds |

### `blend_trees.points`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `clip` | string | required | Nonempty clip name |
| `threshold` | number | required | Strictly increasing parameter value |

### `[[objects.animator.matching]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `name` | string | required | Unique motion identifier |
| `bones` | strings | [] | Up to 16 nonempty skeleton node names |
| `search_interval` | number | 0.1 | Positive seconds between searches |
| `blend_time` | number | 0.1 | Nonnegative transition seconds |
| `pose_weight` | number | 1 | Nonnegative pose cost multiplier |
| `velocity_weight` | number | 1 | Nonnegative velocity cost multiplier |
| `trajectory_weight` | number | 1 | Nonnegative trajectory cost multiplier |
| `clips` | tables | required | 1–256 candidates |

### `matching.clips`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `clip` | string | required | Nonempty clip name |
| `velocity` | vec3 | [0,0,0] | Model-space velocity in m/s |
| `looping` | bool | true | Repeat candidate |
| `tag` | string | empty | Identifier for filtering tagged goals |

### `[[objects.animator.markers]]`

Runtime and editor Play deliver markers after late update in the script frame that advances the clip. A marker at the end of a one-shot clip runs before the next frame's `animation_finished` message.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `clip` | string | required | Nonempty source clip |
| `name` | string | required | Marker identifier |
| `time` | number | required | Nonnegative seconds from clip start, duplicate triples rejected |

Use distinct motion names across trees and matching entries. Avoid collisions with external clip stems. Structural errors reject the scene. Verify clip names against the exported animation stacks as well.

## Examples

### Play an embedded clip

Use `Assets/models/hero.fbx` containing a skinned model and an `Idle` stack. Save either scene as `Assets/scenes/main.rvescene`.

```toml
[[objects]]
id = "view"
[objects.camera]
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

### Switch models without restarting playback

Add this child to the `hero` example above. Keep the same model origin, axes and scale. Every joint in the child must match a joint in the parent by name. The child can use fewer joints, a different joint order and its own inverse bind matrices. A missing or incompatible skeleton produces a warning and leaves the mesh in its bind pose.

```toml
[[assets]]
path = "/models/hero_coat.glb"
[[objects]]
id = "hero_coat"
parent = "hero"
active = false
[objects.mesh_renderer]
model = "/models/hero_coat.glb"
[objects.animator]
inherit_pose = true
```

Several direct children can share one animator. A prefab root with `inherit_pose = true` needs a parent animator when instanced or spawned. Chaining inherited poses is invalid. In the editor, enable **Inherit parent pose** on the child's Animator.

Send playback, gesture, IK and bone commands to `hero`. It keeps advancing while its mesh is hidden. Children use the corrected pose immediately, ignore embedded clips and emit no animation events.

Set `active = false` on alternative models in the scene or prefab to avoid a frame with two bodies before the spawn script starts. Change both objects in the same callback. [`set_visible`](../scripting/lua/rendering.md) affects only that object's mesh. Keep the parent active so its children can follow its pose.

```lua
rve.find("hero"):set_visible(false)
rve.find("hero_coat"):set_active(true)
```

For interchangeable full bodies, keep one body visible. Separate pieces such as boots and hair can be visible together. In first person, leave `profile.model` pointing at the parent. The camera hides parts weighted entirely to the `profile.head` subtree on the parent and every visible mesh inheriting its pose. These parts still participate in the shadow pass.

### Blend walking and running

Use this block instead, with matching FBX exports under `Assets/anims/`. The two motion definitions let you choose either speed control or a movement goal.

```toml
[[objects]]
id = "view"
[objects.camera]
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
function Intro:on_message(sender, name, value)
  if name == "animation_finished" and value == "walk" then
    rve.log_info("Walk finished")
  end
end
return Intro
```

For motion matching replace the Lua file with this version. The latest selection is available after the animator updates.

```lua
local Intro = {}
function Intro:on_start()
  local hero = rve.find("hero")
  hero:play_animation("Stride")
  hero:set_animation_goal({x=0,y=0,z=-3})
end
function Intro:on_update(dt)
  self.selection = rve.find("hero"):get_animation_match()
end
function Intro:on_animation_marker(marker, motion, clip)
  rve.log_info(marker)
end
return Intro
```

For Rust, use this standalone `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with `name = "Intro"` instead of the Lua script.

```rust
use rve_sdk::{Context, Params, PlayAnimationOptions, Script};

struct Intro;
impl Script for Intro {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let hero = ctx.object();
        if hero.set_animation_parameter(ctx, "speed", 2.5).is_err() {
            ctx.log_warn("Cannot set speed");
            return;
        }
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

## Pitfalls

A valid motion identifier does not guarantee that the model exports that clip. Check the stack names, skeleton and marker weights when playback or events are missing. Rust playback and parameter writes return an error on refusal. Lua raises a script error for an invalid target or malformed options.

## See also

[Lua animation controls](../scripting/lua/README.md) · [Rust animation controls](../scripting/rust/README.md) · [Models](assets.md)
