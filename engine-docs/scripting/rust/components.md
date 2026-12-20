# Components and animation

Read before editing to preserve unrelated fields. Attach a mesh for the visibility examples. Camera and lighting records use the abi module.

`CameraSettings::default()` uses a 60 degree field of view, near and far planes of 0.1 and 1000, render scale 1, clear RGB [0.1, 0.1, 0.12], exposure 0 EV, FXAA and ACES. Conversion from `abi::RveCameraSettings` is fallible. Unknown enum codes return `Err(())`.

## Reference

### AntiAliasing

Camera anti-aliasing mode supported by the renderer.

```rust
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

### AntiAliasing::code

Returns the stable ABI code for this mode.

```rust
pub const fn code(self) -> u32;
```

### Tonemapper

HDR-to-display tone mapping operator.

```rust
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

### Tonemapper::code

Returns the stable ABI code for this tonemapper.

```rust
pub const fn code(self) -> u32;
```

### CameraSettings

Flattened projection, render, and color settings for one scene camera.

```rust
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

### Object::set_animation_weight

Sets the manual weight of one motion; the other motions keep their weights.

```rust
pub fn set_animation_weight(&self, ctx: &mut Context<'_>, motion: &str, weight: f32, fade: f32) -> Result<(), AnimationError>;
```

### Object::set_animation_parameter

Sets one blend tree parameter on this object's animator.

```rust
pub fn set_animation_parameter(&self, ctx: &mut Context<'_>, name: &str, value: f32) -> Result<(), AnimationError>;
```

### Object::set_animation_speed

Sets the speed of this object's animator; zero freezes all motions.

```rust
pub fn set_animation_speed(&self, ctx: &mut Context<'_>, speed: f32) -> Result<(), AnimationError>;
```

### Object::stop_animation

Stops every motion of this object's animator at once.

```rust
pub fn stop_animation(&self, ctx: &mut Context<'_>) -> Result<(), AnimationError>;
```

### Object::camera_settings

Returns this object's camera settings, or `None` if it is not a camera or the host does not provide ABI v2 camera callbacks.

```rust
pub fn camera_settings(&self, ctx: &Context<'_>) -> Option<CameraSettings>;
```

### Object::set_camera_settings

Stages this object's camera settings. Returns false when the host lacks ABI v2 camera callbacks, the object is not a camera, or the settings are invalid or read-only.

```rust
pub fn set_camera_settings(&self, ctx: &mut Context<'_>, settings: CameraSettings) -> bool;
```

### Object::post_process

Returns this camera's post-process settings in the flat ABI v12 layout. `None` when the object is not a camera or the host does not provide ABI v12 post-process callbacks.

```rust
pub fn post_process(&self, ctx: &Context<'_>) -> Option<RvePostProcessSettings>;
```

### Object::set_post_process

Stages this camera's post-process settings. Returns false when the host lacks ABI v12 callbacks, the object is not a camera, or the settings are out of range.

```rust
pub fn set_post_process(&self, ctx: &mut Context<'_>, settings: &RvePostProcessSettings) -> bool;
```

### Object::screen_shader_count

Number of screen shader slots of this camera; `None` when the object is not a camera or the host does not provide ABI v14 callbacks.

```rust
pub fn screen_shader_count(&self, ctx: &Context<'_>) -> Option<u32>;
```

### Object::screen_shader

Returns one screen shader slot (zero-based). `None` when the slot does not exist.

```rust
pub fn screen_shader(&self, ctx: &Context<'_>, slot: u32) -> Option<RveScreenShaderState>;
```

### Object::set_screen_shader

Stages enabled flag and parameters of one screen shader slot (zero-based). Returns false when the host lacks ABI v14 callbacks, the object is not a camera or the slot does not exist.

```rust
pub fn set_screen_shader(&self, ctx: &mut Context<'_>, slot: u32, state: &RveScreenShaderState) -> bool;
```

### Object::activate_camera

Stages this object as the active scene camera.

```rust
pub fn activate_camera(&self, ctx: &mut Context<'_>) -> bool;
```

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

### Object::set_light

Writes one light of the given kind, including the object's enabled flag.

```rust
pub fn set_light(&self, ctx: &mut Context<'_>, kind: LightKind, light: &abi::RveLightState) -> Result<(), ComponentError>;
```

### Object::mesh_visible

Whether the mesh renderer is drawn; `None` without a mesh renderer.

```rust
pub fn mesh_visible(&self, ctx: &Context<'_>) -> Option<bool>;
```

### Object::set_mesh_visible

Shows or hides the mesh renderer. Hidden meshes leave the frame.

```rust
pub fn set_mesh_visible(&self, ctx: &mut Context<'_>, visible: bool) -> Result<(), ComponentError>;
```

### Object::set_mesh_material_params

Replaces the material factors that have their `has_*` flag set.

```rust
pub fn set_mesh_material_params(&self, ctx: &mut Context<'_>, params: &abi::RveMeshMaterialParams) -> Result<(), ComponentError>;
```

### Object::set_mesh_wetness

Overrides Lit wetness on all parts; finite values are clamped to [0, 1]. No asset reload.

```rust
pub fn set_mesh_wetness(&self, ctx: &mut Context<'_>, value: f32) -> Result<(), ComponentError>;
```

### Object::set_mesh_ripple_strength

Overrides ripple strength on the Lit water film. Finite values clamp to [0, 1]. The value is streamed per object; this neither wets dry areas nor reloads a material.

```rust
pub fn set_mesh_ripple_strength(&self, ctx: &mut Context<'_>, value: f32) -> Result<(), ComponentError>;
```

### Object::set_material_path

Replaces the material of every mesh part with the scene's `.rvemat` at `path`. The path must be declared in `[[assets]]`; otherwise the host refuses the call.

```rust
pub fn set_material_path(&self, ctx: &mut Context<'_>, path: &str) -> Result<(), ComponentError>;
```

### Object::particles_playing

Whether the emitter is spawning particles; `None` without a particle emitter.

```rust
pub fn particles_playing(&self, ctx: &Context<'_>) -> Option<bool>;
```

### Object::set_particles_playing

Starts or stops particle spawning; live particles keep simulating.

```rust
pub fn set_particles_playing(&self, ctx: &mut Context<'_>, playing: bool) -> Result<(), ComponentError>;
```

### Object::restart_particles

Restarts the emitter cycle at the end of the current frame.

```rust
pub fn restart_particles(&self, ctx: &mut Context<'_>) -> Result<(), ComponentError>;
```

### Object::emit_particles

Emits `count` particles at once (`1..=RVE_MAX_PARTICLE_BURST`).

```rust
pub fn emit_particles(&self, ctx: &mut Context<'_>, count: u32) -> Result<(), ComponentError>;
```

### Object::environment

Reads the environment intensity and sky; `None` without an environment component.

```rust
pub fn environment(&self, ctx: &Context<'_>) -> Option<abi::RveEnvironmentState>;
```

### Object::set_environment

Writes the environment intensity and, when `has_sky` is set, the procedural sky.

```rust
pub fn set_environment(&self, ctx: &mut Context<'_>, state: &abi::RveEnvironmentState) -> Result<(), ComponentError>;
```

### Object::lod

Reads LOD distances (at most `MAX_LOD_READ` levels) and the cull distance.

```rust
pub fn lod(&self, ctx: &Context<'_>) -> Option<(Vec<f32>, Option<f32>)>;
```

### Object::set_lod

Replaces the LOD distances (one per level) and the optional cull distance.

```rust
pub fn set_lod(&self, ctx: &mut Context<'_>, distances: &[f32], cull_distance: Option<f32>) -> Result<(), ComponentError>;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().set_mesh_visible(ctx, false);
    }
}
```

```rust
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

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
