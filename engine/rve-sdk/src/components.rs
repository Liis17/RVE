//! Guest wrappers for scene component changes added in ABI v19: lights, mesh renderers, particle
//! emitters, environments, LOD groups, audio source settings and spatial clip options.
//!
//! Each method calls one host callback. A `false` or missing callback means the host refused the
//! change, so the world keeps its previous value.

use crate::abi;
use crate::{AcousticGroupMode, AudioError, Context, Object, audio_status};
use std::collections::BTreeMap;
use std::ffi::c_void;

/// Light kind for [`Object::light`] and [`Object::set_light`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Directional,
    Point,
    Spot,
}

impl LightKind {
    fn code(self) -> u32 {
        match self {
            Self::Directional => abi::RVE_LIGHT_DIRECTIONAL,
            Self::Point => abi::RVE_LIGHT_POINT,
            Self::Spot => abi::RVE_LIGHT_SPOT,
        }
    }
}

/// Failure of a scene component change made by a guest script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentError {
    /// The host predates ABI v19 and provides no such callback.
    Unavailable,
    /// The host refused the change: the object lacks the component or a value is out of range.
    Rejected,
}

impl std::fmt::Display for ComponentError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "component callback is unavailable in this host",
            Self::Rejected => "the host refused the component change",
        })
    }
}

fn component_status(ok: bool) -> Result<(), ComponentError> {
    if ok {
        Ok(())
    } else {
        Err(ComponentError::Rejected)
    }
}

/// Most LOD levels a script can read in one call; a scene with more levels reports `Rejected`.
pub const MAX_LOD_READ: usize = 16;

/// Device-wide volumetric fog quality for [`Context::set_fog_quality`]. Needs ABI v34.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FogQuality {
    /// No fog is rendered, including volumes with their own quality.
    Off,
    Low,
    Medium,
    High,
}

impl FogQuality {
    fn code(self) -> u32 {
        match self {
            Self::Off => abi::RVE_FOG_QUALITY_OFF,
            Self::Low => abi::RVE_FOG_QUALITY_LOW,
            Self::Medium => abi::RVE_FOG_QUALITY_MEDIUM,
            Self::High => abi::RVE_FOG_QUALITY_HIGH,
        }
    }

    fn from_code(code: u32) -> Option<Self> {
        match code {
            abi::RVE_FOG_QUALITY_OFF => Some(Self::Off),
            abi::RVE_FOG_QUALITY_LOW => Some(Self::Low),
            abi::RVE_FOG_QUALITY_MEDIUM => Some(Self::Medium),
            abi::RVE_FOG_QUALITY_HIGH => Some(Self::High),
            _ => None,
        }
    }
}

impl Context<'_> {
    /// Device-wide fog quality visible to this call, including a change made earlier in it.
    /// Needs ABI v34.
    pub fn fog_quality(&self) -> Option<FogQuality> {
        let callback = self.host.fog_get_quality?;
        let mut code = 0;
        // SAFETY: the output slot is valid during this synchronous callback.
        unsafe { callback(self.host.call_ctx(), &mut code) }
            .then(|| FogQuality::from_code(code))
            .flatten()
    }

    /// Selects the device-wide fog quality until the player exits. Needs ABI v34.
    pub fn set_fog_quality(&mut self, quality: FogQuality) -> Result<(), ComponentError> {
        let callback = self
            .host
            .fog_set_quality
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        component_status(unsafe { callback(self.host.call_ctx(), quality.code()) })
    }
}

impl Object {
    /// Reads one light of the given kind, or `None` when the object has no such light.
    pub fn light(&self, ctx: &Context<'_>, kind: LightKind) -> Option<abi::RveLightState> {
        let callback = ctx.host.light_get?;
        let mut out = abi::RveLightState::default();
        // SAFETY: the output points to a live stack value for this synchronous callback.
        let found = unsafe { callback(ctx.host.call_ctx(), self.handle, kind.code(), &mut out) };
        found.then_some(out)
    }

    /// Writes one light of the given kind, including the object's enabled flag.
    pub fn set_light(
        &self,
        ctx: &mut Context<'_>,
        kind: LightKind,
        light: &abi::RveLightState,
    ) -> Result<(), ComponentError> {
        let callback = ctx.host.light_set.ok_or(ComponentError::Unavailable)?;
        // SAFETY: the value points to a live value for this synchronous callback.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, kind.code(), light) })
    }

    /// Whether the mesh renderer is drawn; `None` without a mesh renderer.
    pub fn mesh_visible(&self, ctx: &Context<'_>) -> Option<bool> {
        let callback = ctx.host.mesh_get_visible?;
        let mut visible = false;
        // SAFETY: the output points to a live stack value for this synchronous callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut visible) }.then_some(visible)
    }

    /// Shows or hides the mesh renderer. Hidden meshes leave the frame.
    pub fn set_mesh_visible(
        &self,
        ctx: &mut Context<'_>,
        visible: bool,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .mesh_set_visible
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, visible) })
    }

    /// Replaces the material factors that have their `has_*` flag set.
    pub fn set_mesh_material_params(
        &self,
        ctx: &mut Context<'_>,
        params: &abi::RveMeshMaterialParams,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .mesh_set_material_params
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the params point to a live value for this synchronous callback.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, params) })
    }

    /// Overrides Lit wetness on all parts; finite values are clamped to [0, 1]. No asset reload.
    pub fn set_mesh_wetness(
        &self,
        ctx: &mut Context<'_>,
        value: f32,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .mesh_set_wetness
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the host callback is valid for this synchronous script call (ABI v31).
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, value) })
    }

    /// Overrides ripple strength on the Lit water film. Finite values clamp to [0, 1].
    /// The value is streamed per object; this neither wets dry areas nor reloads a material.
    pub fn set_mesh_ripple_strength(
        &self,
        ctx: &mut Context<'_>,
        value: f32,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .mesh_set_ripple_strength
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the host callback is valid for this synchronous script call (ABI v32).
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, value) })
    }

    /// Replaces the material of every mesh part with the scene's `.rvemat` at `path`. The path must
    /// be declared in `[[assets]]`; otherwise the host refuses the call.
    pub fn set_material_path(
        &self,
        ctx: &mut Context<'_>,
        path: &str,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .mesh_set_material_path
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the path string remains valid for this synchronous callback.
        component_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                abi::RveStr::from_str_ref(path),
            )
        })
    }

    /// Whether the emitter is spawning particles; `None` without a particle emitter.
    pub fn particles_playing(&self, ctx: &Context<'_>) -> Option<bool> {
        let callback = ctx.host.particles_get_playing?;
        let mut playing = false;
        // SAFETY: the output points to a live stack value for this synchronous callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut playing) }.then_some(playing)
    }

    /// Starts or stops particle spawning; live particles keep simulating.
    pub fn set_particles_playing(
        &self,
        ctx: &mut Context<'_>,
        playing: bool,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .particles_set_playing
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, playing) })
    }

    /// Restarts the emitter cycle at the end of the current frame.
    pub fn restart_particles(&self, ctx: &mut Context<'_>) -> Result<(), ComponentError> {
        self.particles_command(ctx, abi::RVE_PARTICLE_RESTART, 0)
    }

    /// Emits `count` particles at once (`1..=RVE_MAX_PARTICLE_BURST`).
    pub fn emit_particles(&self, ctx: &mut Context<'_>, count: u32) -> Result<(), ComponentError> {
        self.particles_command(ctx, abi::RVE_PARTICLE_BURST, count)
    }

    fn particles_command(
        &self,
        ctx: &mut Context<'_>,
        kind: u32,
        count: u32,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .particles_command
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, kind, count) })
    }

    /// Reads the environment intensity and sky; `None` without an environment component.
    pub fn environment(&self, ctx: &Context<'_>) -> Option<abi::RveEnvironmentState> {
        let callback = ctx.host.environment_get?;
        let mut out = abi::RveEnvironmentState::default();
        // SAFETY: the output points to a live stack value for this synchronous callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut out) }.then_some(out)
    }

    /// Writes the environment intensity and, when `has_sky` is set, the procedural sky.
    pub fn set_environment(
        &self,
        ctx: &mut Context<'_>,
        state: &abi::RveEnvironmentState,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .environment_set
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the state points to a live value for this synchronous callback.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, state) })
    }

    /// Reads the volumetric fog; `None` without a `volumetric_fog` component. Needs ABI v34.
    pub fn fog(&self, ctx: &Context<'_>) -> Option<abi::RveFogState> {
        let callback = ctx.host.fog_get?;
        let mut out = abi::RveFogState::default();
        // SAFETY: the output points to a live stack value for this synchronous callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut out) }.then_some(out)
    }

    /// Replaces the parameters of the volumetric fog. Read them with [`Object::fog`] first to
    /// change only some. Needs ABI v34.
    pub fn set_fog(
        &self,
        ctx: &mut Context<'_>,
        state: &abi::RveFogState,
    ) -> Result<(), ComponentError> {
        let callback = ctx.host.fog_set.ok_or(ComponentError::Unavailable)?;
        // SAFETY: the state points to a live value for this synchronous callback.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, state) })
    }

    /// Reads LOD distances (at most [`MAX_LOD_READ`] levels) and the cull distance.
    pub fn lod(&self, ctx: &Context<'_>) -> Option<(Vec<f32>, Option<f32>)> {
        let callback = ctx.host.lod_get?;
        let mut distances = [0.0_f32; MAX_LOD_READ];
        let mut count = 0_usize;
        let mut has_cull = false;
        let mut cull = 0.0_f32;
        // SAFETY: all outputs point to live stack values for this synchronous callback.
        let found = unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                distances.as_mut_ptr(),
                MAX_LOD_READ,
                &mut count,
                &mut has_cull,
                &mut cull,
            )
        };
        if !found || count > MAX_LOD_READ {
            return None;
        }
        Some((distances[..count].to_vec(), has_cull.then_some(cull)))
    }

    /// Replaces the LOD distances (one per level) and the optional cull distance.
    pub fn set_lod(
        &self,
        ctx: &mut Context<'_>,
        distances: &[f32],
        cull_distance: Option<f32>,
    ) -> Result<(), ComponentError> {
        let callback = ctx.host.lod_set.ok_or(ComponentError::Unavailable)?;
        // SAFETY: the slice is valid for `distances.len()` reads during this synchronous callback.
        component_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                distances.as_ptr(),
                distances.len(),
                cull_distance.is_some(),
                cull_distance.unwrap_or(0.0),
            )
        })
    }

    /// Reads the audio source settings; `None` without an audio source component.
    pub fn audio_source(&self, ctx: &Context<'_>) -> Option<abi::RveAudioSourceState> {
        let callback = ctx.host.audio_get_source?;
        let mut out = abi::RveAudioSourceState::default();
        // SAFETY: the output points to a live stack value for this synchronous callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut out) }.then_some(out)
    }

    /// Replaces the audio source settings; the clip and `[[assets]]` stay as the scene defines.
    pub fn set_audio_source(
        &self,
        ctx: &mut Context<'_>,
        settings: &abi::RveAudioSourceState,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .audio_set_source
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the settings point to a live value for this synchronous callback.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, settings) })
    }

    /// Reads the audio source's initial sound-event parameters; `None` without a source or on a
    /// host before ABI v29.
    pub fn audio_source_params(&self, ctx: &Context<'_>) -> Option<BTreeMap<String, f32>> {
        let callback = ctx.host.audio_get_source_params?;
        let mut collector = AudioParamCollector::default();
        // SAFETY: collector remains alive until the host finishes visiting its borrowed values.
        let found = unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                Some(collect_audio_param),
                (&mut collector as *mut AudioParamCollector).cast(),
            )
        };
        (found && !collector.invalid).then_some(collector.params)
    }

    /// Replaces the audio source's initial sound-event parameters. Needs ABI v29.
    pub fn set_audio_source_params(
        &self,
        ctx: &mut Context<'_>,
        params: &BTreeMap<String, f32>,
    ) -> Result<(), AudioError> {
        if params.values().any(|value| !value.is_finite()) {
            return Err(AudioError::InvalidInput);
        }
        let callback = ctx
            .host
            .audio_set_source_params
            .ok_or(AudioError::Unavailable)?;
        let params = params
            .iter()
            .map(|(name, value)| abi::RveAudioEventParam {
                name: abi::RveStr::from_str_ref(name),
                value: *value,
            })
            .collect::<Vec<_>>();
        // SAFETY: the slice remains valid for the duration of this synchronous callback.
        component_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                params.as_ptr(),
                params.len(),
            )
        })
        .map_err(|_| AudioError::Rejected)
    }

    /// Sets a live parameter on this source's current `.rvesound` voice. Unknown names and
    /// out-of-range values are reported asynchronously by the audio core. Needs ABI v29.
    pub fn set_sound_param(
        &self,
        ctx: &mut Context<'_>,
        name: &str,
        value: f32,
    ) -> Result<(), AudioError> {
        if !value.is_finite() {
            return Err(AudioError::InvalidInput);
        }
        let callback = ctx
            .host
            .audio_set_source_param
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: name remains valid during this synchronous callback.
        audio_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                abi::RveStr::from_str_ref(name),
                value,
            )
        })
    }

    /// Sets the mode of acoustic group `name` inside this object's top-level prefab instance.
    /// The host rejects objects outside a prefab instance. Needs ABI v30.
    pub fn set_acoustic_group(
        &self,
        ctx: &mut Context<'_>,
        name: &str,
        mode: AcousticGroupMode,
    ) -> Result<(), AudioError> {
        if name.is_empty() {
            return Err(AudioError::InvalidInput);
        }
        let callback = ctx
            .host
            .object_set_acoustic_group
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: name remains valid during this synchronous callback.
        audio_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                abi::RveStr::from_str_ref(name),
                mode.code(),
            )
        })
    }
}

#[derive(Default)]
struct AudioParamCollector {
    params: BTreeMap<String, f32>,
    invalid: bool,
}

unsafe extern "C" fn collect_audio_param(user_data: *mut c_void, param: abi::RveAudioEventParam) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: `audio_source_params` passes a live pointer to its stack collector.
    let collector = unsafe { &mut *user_data.cast::<AudioParamCollector>() };
    // SAFETY: the host keeps the name bytes alive for this visitor call.
    match unsafe { param.name.to_str() } {
        Ok(name) if param.value.is_finite() => {
            collector.params.insert(name.to_owned(), param.value);
        }
        _ => collector.invalid = true,
    }
}

impl Object {
    /// Reads the audio source's streaming and fade-in settings; `None` without an audio source
    /// or on a host before ABI v26.
    pub fn audio_playback(&self, ctx: &Context<'_>) -> Option<abi::RveAudioPlayback> {
        let callback = ctx.host.audio_get_source_playback?;
        let mut out = abi::RveAudioPlayback::default();
        // SAFETY: the output points to a live stack value for this synchronous callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut out) }.then_some(out)
    }

    /// Replaces the audio source's streaming and fade-in settings; they apply to its next start.
    pub fn set_audio_playback(
        &self,
        ctx: &mut Context<'_>,
        playback: &abi::RveAudioPlayback,
    ) -> Result<(), ComponentError> {
        let callback = ctx
            .host
            .audio_set_source_playback
            .ok_or(ComponentError::Unavailable)?;
        // SAFETY: the settings point to a live value for this synchronous callback.
        component_status(unsafe { callback(ctx.host.call_ctx(), self.handle, playback) })
    }
}

impl Context<'_> {
    /// Starts a clip like [`Context::play_clip_spatial`] with streaming and fade-in options.
    /// Needs ABI v26.
    pub fn play_clip_playback(
        &mut self,
        path: &str,
        params: &abi::RveAudioPlayExParams,
        playback: &abi::RveAudioPlayback,
    ) -> Result<u64, AudioError> {
        let callback = self
            .host
            .audio_play_clip_playback
            .ok_or(AudioError::Unavailable)?;
        let mut voice = 0;
        // SAFETY: path, params, playback and output storage remain valid during this script call.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(path),
                params,
                playback,
                &mut voice,
            )
        })?;
        Ok(voice)
    }

    /// Starts a clip with spatial options: follow object, distances, blend and mono.
    pub fn play_clip_spatial(
        &mut self,
        path: &str,
        params: &abi::RveAudioPlayExParams,
    ) -> Result<u64, AudioError> {
        let callback = self
            .host
            .audio_play_clip_ex
            .ok_or(AudioError::Unavailable)?;
        let mut voice = 0;
        // SAFETY: path, params and output storage remain valid during this script call.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(path),
                params,
                &mut voice,
            )
        })?;
        Ok(voice)
    }

    /// Pins a voice's emitter at `position` and stops following its object.
    pub fn set_voice_position(&mut self, voice: u64, position: [f32; 3]) -> Result<(), AudioError> {
        if !position.iter().all(|axis| axis.is_finite()) {
            return Err(AudioError::InvalidInput);
        }
        let callback = self
            .host
            .audio_set_voice_position
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: the position points to a live value for this synchronous callback.
        audio_status(unsafe { callback(self.host.call_ctx(), voice, &position) })
    }

    pub fn set_voice_position64(
        &mut self,
        voice: u64,
        position: [f64; 3],
    ) -> Result<(), AudioError> {
        if !position.iter().all(|axis| axis.is_finite()) {
            return Err(AudioError::InvalidInput);
        }
        let callback = self
            .host
            .audio_set_voice_position64
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: the position points to a live value for this synchronous callback.
        audio_status(unsafe { callback(self.host.call_ctx(), voice, &position) })
    }
}
