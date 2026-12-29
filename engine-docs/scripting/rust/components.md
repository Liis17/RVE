# Components and animation

Read before editing to preserve unrelated fields. Attach a mesh for the visibility examples. Camera and lighting records use the abi module.

`CameraSettings::default()` uses a 60 degree field of view, near and far planes of 0.1 and 1000, render scale 1, clear RGB [0.1, 0.1, 0.12], exposure 0 EV, FXAA and ACES. Conversion from `abi::RveCameraSettings` is fallible. Unknown enum codes return `Err(())`.

## Concepts

Use the object handle to address a component on a specific scene instance. Read its current value before staging a change.

## Reference

### AntiAliasing

Camera anti-aliasing mode supported by the renderer.

```rust
use rve_sdk::abi::{
    RVE_ANTI_ALIASING_DLSS,
    RVE_ANTI_ALIASING_FSR,
    RVE_ANTI_ALIASING_FXAA,
    RVE_ANTI_ALIASING_NONE,
    RVE_ANTI_ALIASING_TAA,
};

#[derive(Default)]
#[repr(u32)]
pub enum AntiAliasing {
    /// FXAA 3.11 quality output pass.
    #[default]
    Fxaa = RVE_ANTI_ALIASING_FXAA,
    /// Bilinear output filtering.
    None = RVE_ANTI_ALIASING_NONE,
    /// Temporal anti-aliasing and upscaling.
    Taa = RVE_ANTI_ALIASING_TAA,
    /// AMD FidelityFX upscaling; falls back to TAA when the backend is unavailable.
    Fsr = RVE_ANTI_ALIASING_FSR,
    /// NVIDIA DLSS upscaling; falls back to TAA when the backend is unavailable.
    Dlss = RVE_ANTI_ALIASING_DLSS,
}
```

### AntiAliasing::from_code

Converts a stable ABI code into a supported anti-aliasing mode.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### AntiAliasing::code

Returns the stable ABI code for this mode.

```rust
pub const fn code(self) -> u32;
```

### Tonemapper

HDR-to-display tone mapping operator.

```rust
use rve_sdk::abi::{
    RVE_TONEMAPPER_ACES,
    RVE_TONEMAPPER_NEUTRAL,
    RVE_TONEMAPPER_NONE,
};

#[derive(Default)]
#[repr(u32)]
pub enum Tonemapper {
    /// ACES fitted curve.
    #[default]
    Aces = RVE_TONEMAPPER_ACES,
    /// Khronos PBR Neutral curve.
    Neutral = RVE_TONEMAPPER_NEUTRAL,
    /// Clamp HDR values directly to the display range.
    None = RVE_TONEMAPPER_NONE,
}
```

### Tonemapper::from_code

Converts a stable ABI code into a supported tonemapper.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### Tonemapper::code

Returns the stable ABI code for this tonemapper.

```rust
pub const fn code(self) -> u32;
```

### CameraSettings

Flattened projection, render, and color settings for one scene camera.

```rust
use rve_sdk::{AntiAliasing, Tonemapper};

pub struct CameraSettings {
    /// Perspective field of view in degrees, measured on the narrow window side.
    pub fov_deg: f32,
    /// Near clip plane distance.
    pub near: f32,
    /// Far clip plane distance.
    pub far: f32,
    /// Render resolution scale in `(0, 1]`.
    pub render_scale: f32,
    /// Linear scene clear color.
    pub clear_color: [f32; 3],
    /// Manual exposure in EV.
    pub exposure_ev: f32,
    /// Spatial output filtering mode.
    pub anti_aliasing: AntiAliasing,
    /// HDR-to-display tone mapping operator.
    pub tonemapper: Tonemapper,
}
```

### AnimationMarker

Owned animation marker data delivered by the script host.

```rust
pub struct AnimationMarker {
    /// Marker name.
    pub marker: String,
    /// Motion that crossed the marker.
    pub motion: String,
    /// Clip containing the marker.
    pub clip: String,
}
```

### AnimationError

Animation operation failure in guest code.

For a mesh with [`inherit_pose = true`](../../scenes/animation.md#switch-models-without-restarting-playback), call `play_animation`, `set_animation_weight`, `set_animation_parameter`, `set_animation_speed` and `stop_animation` on its direct parent. The host returns `AnimationError::Rejected` for playback commands sent to the child. Only the parent receives animation events.

```rust
pub enum AnimationError {
    /// The host predates ABI v10 and provides no animation callbacks.
    Unavailable,
    /// The host refused the request; the reason is reported in the host's script events.
    Rejected,
    /// A fade, weight, parameter or speed is not finite, or a fade or speed is negative.
    InvalidInput,
}
```

### PlayAnimationOptions

Options for `Object::play_animation`.

```rust
pub struct PlayAnimationOptions<'a> {
    /// Crossfade duration in seconds; zero switches at once.
    pub fade: f32,
    /// `None` keeps the component's default loop setting.
    pub looping: Option<bool>,
    /// Motion that starts when this one finishes.
    pub then: Option<&'a str>,
}
```

### Object::play_animation

Starts `motion` on this object's `animator` with a crossfade and optional loop and `then`.

```rust
pub fn play_animation(&self, ctx: &mut Context<'_>, motion: &str, options: PlayAnimationOptions<'_>) -> Result<(), AnimationError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `motion` | `&str` | Required |
| `options` | `PlayAnimationOptions<'_>` | Required |

### Object::set_animation_weight

Sets the manual weight of one motion; the other motions keep their weights.

```rust
pub fn set_animation_weight(&self, ctx: &mut Context<'_>, motion: &str, weight: f32, fade: f32) -> Result<(), AnimationError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `motion` | `&str` | Required |
| `weight` | `f32` | Required |
| `fade` | `f32` | Required |

### Object::set_animation_parameter

Sets one blend tree parameter on this object's animator.

```rust
pub fn set_animation_parameter(&self, ctx: &mut Context<'_>, name: &str, value: f32) -> Result<(), AnimationError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |
| `value` | `f32` | Required |

### Object::set_animation_speed

Sets the speed of this object's animator; zero freezes all motions.

```rust
pub fn set_animation_speed(&self, ctx: &mut Context<'_>, speed: f32) -> Result<(), AnimationError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `speed` | `f32` | Required |

### Object::stop_animation

Stops every motion of this object's animator at once.

```rust
pub fn stop_animation(&self, ctx: &mut Context<'_>) -> Result<(), AnimationError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::camera_settings

Returns this object's camera settings, or `None` if it is not a camera or the host does not provide ABI v2 camera callbacks.

```rust
pub fn camera_settings(&self, ctx: &Context<'_>) -> Option<CameraSettings>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_camera_settings

Stages this object's camera settings. Returns false when the host lacks ABI v2 camera callbacks, the object is not a camera, or the settings are invalid or read-only.

```rust
pub fn set_camera_settings(&self, ctx: &mut Context<'_>, settings: CameraSettings) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `settings` | `CameraSettings` | Required |

### Object::post_process

Returns this camera's post-process settings in the flat ABI v12 layout. `None` when the object is not a camera or the host does not provide ABI v12 post-process callbacks.

```rust
pub fn post_process(&self, ctx: &Context<'_>) -> Option<RvePostProcessSettings>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_post_process

Stages this camera's post-process settings. Returns false when the host lacks ABI v12 callbacks, the object is not a camera, or the settings are out of range.

```rust
pub fn set_post_process(&self, ctx: &mut Context<'_>, settings: &RvePostProcessSettings) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `settings` | `&RvePostProcessSettings` | Required |

### Object::screen_shader_count

Number of screen shader slots of this camera; `None` when the object is not a camera or the host does not provide ABI v14 callbacks.

```rust
pub fn screen_shader_count(&self, ctx: &Context<'_>) -> Option<u32>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::screen_shader

Returns one screen shader slot (zero-based). `None` when the slot does not exist.

```rust
pub fn screen_shader(&self, ctx: &Context<'_>, slot: u32) -> Option<RveScreenShaderState>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |
| `slot` | `u32` | Required |

### Object::set_screen_shader

Stages enabled flag and parameters of one screen shader slot (zero-based). Returns false when the host lacks ABI v14 callbacks, the object is not a camera or the slot does not exist.

```rust
pub fn set_screen_shader(&self, ctx: &mut Context<'_>, slot: u32, state: &RveScreenShaderState) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `slot` | `u32` | Required |
| `state` | `&RveScreenShaderState` | Required |

### Object::activate_camera

Stages this object as the active scene camera.

```rust
pub fn activate_camera(&self, ctx: &mut Context<'_>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### LightKind

Light kind for `Object::light` and `Object::set_light`.

```rust
pub enum LightKind {
    Directional,
    Point,
    Spot,
}
```

### ComponentError

Failure of a scene component change made by a guest script.

```rust
pub enum ComponentError {
    /// The host predates ABI v19 and provides no such callback.
    Unavailable,
    /// The host refused the change: the object lacks the component or a value is out of range.
    Rejected,
}
```

### MAX_LOD_READ

Most LOD levels a script can read in one call; a scene with more levels reports `Rejected`.

```rust
pub const MAX_LOD_READ: usize = 16;
```

### Object::light

Reads one light of the given kind, or `None` when the object has no such light.

```rust
pub fn light(&self, ctx: &Context<'_>, kind: LightKind) -> Option<abi::RveLightState>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |
| `kind` | `LightKind` | Required |

### Object::set_light

Writes one light of the given kind, including the object's enabled flag.

```rust
pub fn set_light(&self, ctx: &mut Context<'_>, kind: LightKind, light: &abi::RveLightState) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `kind` | `LightKind` | Required |
| `light` | `&abi::RveLightState` | Required |

### Object::mesh_visible

Whether the mesh renderer is drawn; `None` without a mesh renderer.

```rust
pub fn mesh_visible(&self, ctx: &Context<'_>) -> Option<bool>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_mesh_visible

Shows or hides the mesh renderer. Hidden meshes leave the frame.

```rust
pub fn set_mesh_visible(&self, ctx: &mut Context<'_>, visible: bool) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `visible` | `bool` | Required |

### Object::set_mesh_material_params

Replaces the material factors that have their `has_*` flag set.

```rust
pub fn set_mesh_material_params(&self, ctx: &mut Context<'_>, params: &abi::RveMeshMaterialParams) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `params` | `&abi::RveMeshMaterialParams` | Required |

### Object::set_mesh_wetness

Overrides Lit wetness on all parts; finite values are clamped to [0, 1]. No asset reload.

```rust
pub fn set_mesh_wetness(&self, ctx: &mut Context<'_>, value: f32) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `value` | `f32` | Required |

### Object::set_mesh_ripple_strength

Overrides ripple strength on the Lit water film. Finite values clamp to [0, 1]. The value is streamed per object; this neither wets dry areas nor reloads a material.

```rust
pub fn set_mesh_ripple_strength(&self, ctx: &mut Context<'_>, value: f32) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `value` | `f32` | Required |

### Object::set_material_path

Replaces the material of every mesh part with the scene's `.rvemat` at `path`. The path must be declared in `[[assets]]`; otherwise the host refuses the call.

```rust
pub fn set_material_path(&self, ctx: &mut Context<'_>, path: &str) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `path` | `&str` | Required |

### Object::particles_playing

Whether the emitter is spawning particles; `None` without a particle emitter.

```rust
pub fn particles_playing(&self, ctx: &Context<'_>) -> Option<bool>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_particles_playing

Starts or stops particle spawning; live particles keep simulating.

```rust
pub fn set_particles_playing(&self, ctx: &mut Context<'_>, playing: bool) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `playing` | `bool` | Required |

### Object::restart_particles

Restarts the emitter cycle at the end of the current frame.

```rust
pub fn restart_particles(&self, ctx: &mut Context<'_>) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::emit_particles

Emits `count` particles at once (`1..=RVE_MAX_PARTICLE_BURST`) from the object's place at the end of the current tick. See [a burst between two points](../../rendering/scene-controls.md#a-burst-between-two-points) for a line of debris.

```rust
pub fn emit_particles(&self, ctx: &mut Context<'_>, count: u32) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `count` | `u32` | Required |

### Object::environment

Reads the environment intensity and sky; `None` without an environment component.

```rust
pub fn environment(&self, ctx: &Context<'_>) -> Option<abi::RveEnvironmentState>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_environment

Writes the environment intensity and, when `has_sky` is set, the procedural sky.

```rust
pub fn set_environment(&self, ctx: &mut Context<'_>, state: &abi::RveEnvironmentState) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `state` | `&abi::RveEnvironmentState` | Required |

### FogQuality

Device-wide volumetric fog level. A component with its own quality keeps it unless the level is `Off`.

```rust
pub enum FogQuality {
    /// No fog is rendered, including volumes with their own quality.
    Off,
    Low,
    Medium,
    High,
}
```

### Context::fog_quality

Reads the device-wide fog level, including a change made earlier in the same callback. Returns `None` on hosts older than ABI v34.

```rust
pub fn fog_quality(&self) -> Option<FogQuality>;
```

No parameters.

### Context::set_fog_quality

Changes the device-wide fog level until the player exits or editor Play stops.

```rust
pub fn set_fog_quality(&mut self, quality: FogQuality) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `quality` | `FogQuality` | Required |

### Object::fog

Reads the volumetric fog; `None` without a `volumetric_fog` component or on hosts older than ABI v34.

```rust
pub fn fog(&self, ctx: &Context<'_>) -> Option<abi::RveFogState>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

`abi::RveFogState` has the fields, units, limits and defaults of the [`volumetric_fog` component](../../scenes/components.md#volumetric_fog). `size`, `color` and `wind` are `[f32; 3]`, `receive_shadows` is `bool`, the other settings are `f32`. `quality` is a `u32` code from the table below. `RveFogState::default()` matches a new component.

| `quality` constant in `abi` | Value | Meaning |
|---|---|---|
| `RVE_FOG_QUALITY_GLOBAL` | 0 | Use the device-wide level |
| `RVE_FOG_QUALITY_LOW` | 1 | Low |
| `RVE_FOG_QUALITY_MEDIUM` | 2 | Medium |
| `RVE_FOG_QUALITY_HIGH` | 3 | High |

`RVE_FOG_QUALITY_OFF` (4) belongs to the device-wide level. The component write rejects it.

### Object::set_fog

Replaces every volumetric fog setting. Read them with `Object::fog` first to change only some. The host rejects a missing component and values outside the component limits.

```rust
pub fn set_fog(&self, ctx: &mut Context<'_>, state: &abi::RveFogState) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `state` | `&abi::RveFogState` | Required |

### Object::lod

Reads LOD distances (at most `MAX_LOD_READ` levels) and the cull distance. Returns `None` without a LOD group and for a group with `mode = "screen_size"`.

```rust
pub fn lod(&self, ctx: &Context<'_>) -> Option<(Vec<f32>, Option<f32>)>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_lod

Replaces the LOD distances (one per level) and the optional cull distance. A group with `mode = "screen_size"` returns `Rejected`.

```rust
pub fn set_lod(&self, ctx: &mut Context<'_>, distances: &[f32], cull_distance: Option<f32>) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `distances` | `&[f32]` | Required |
| `cull_distance` | `Option<f32>` | Pass `None` to omit |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().set_mesh_visible(ctx, false);
    }
}
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let obj = ctx.object();
        if let Some(v) = obj.mesh_visible(ctx) {
            if let Err(e) = obj.set_mesh_visible(ctx, !v) {
                ctx.log_warn(e.to_string());
            }
        }
    }
}
```

Attach to a particle system. Space stops an active effect or restarts a stopped one.

```rust
use rve_sdk::{Context, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if !ctx.input().key_pressed(Key::Space) { return; }
        let obj = ctx.object();
        let change = match obj.particles_playing(ctx) {
            Some(true) => obj.set_particles_playing(ctx, false),
            Some(false) => obj.restart_particles(ctx),
            None => return,
        };
        if let Err(e) = change { ctx.log_warn(e.to_string()); }
    }
}
```

### Thin fog on demand

Attach Probe to an object with volumetric fog. Space halves its density. See [volumetric fog](../../rendering/volumetric-fog.md) for quality control.

```rust
use rve_sdk::{Context, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if !ctx.input().key_pressed(Key::Space) { return; }
        let object = ctx.object();
        let Some(mut fog) = object.fog(ctx) else { return };
        fog.density *= 0.5;
        if let Err(error) = object.set_fog(ctx, &fog) {
            ctx.log_warn(error.to_string());
        }
    }
}
```

### Adjust a motion and stop playback

Attach Probe to an animated object with a motion named `Walk`. Press Space to reduce its weight or Escape to stop playback.

```rust
use rve_sdk::{Context, Script, Key};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        let actor = ctx.object();
        let result = if ctx.input().key_pressed(Key::Space) {
            actor.set_animation_weight(ctx, "Walk", 0.5, 0.2)
        } else if ctx.input().key_pressed(Key::Escape) {
            actor.stop_animation(ctx)
        } else {
            return;
        };
        if let Err(error) = result {
            ctx.log_info(format!("Animation command failed: {error:?}"));
        }
    }
}
```

When saving graphics presets as numeric codes, check both values when loading them.

```rust
use rve_sdk::{AntiAliasing, Tonemapper};

fn encode(aa: AntiAliasing, tone: Tonemapper) -> [u32; 2] {
    [aa.code(), tone.code()]
}

fn decode([aa, tone]: [u32; 2]) -> Option<(AntiAliasing, Tonemapper)> {
    Some((AntiAliasing::from_code(aa)?, Tonemapper::from_code(tone)?))
}
```

## Pitfalls

Handle a missing component separately from a false flag. A successful write can still be discarded if the callback fails.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
