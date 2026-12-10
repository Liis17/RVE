#![allow(non_camel_case_types)]
#![allow(clippy::upper_case_acronyms)]

use std::ffi::{c_char, c_void};

pub const STEAMAUDIO_VERSION: u32 = (4 << 16) | (8 << 8) | 1;
pub const IPL_NUM_BANDS: usize = 3;

macro_rules! opaque_handles {
    ($($name:ident),+ $(,)?) => {
        $(pub type $name = *mut c_void;)+
    };
}

opaque_handles!(
    IPLContext,
    IPLSerializedObject,
    IPLEmbreeDevice,
    IPLOpenCLDevice,
    IPLRadeonRaysDevice,
    IPLTrueAudioNextDevice,
    IPLScene,
    IPLStaticMesh,
    IPLHRTF,
    IPLPanningEffect,
    IPLBinauralEffect,
    IPLAmbisonicsDecodeEffect,
    IPLDirectEffect,
    IPLReflectionEffectIR,
    IPLReflectionEffect,
    IPLReflectionMixer,
    IPLProbeArray,
    IPLProbeBatch,
    IPLEnergyField,
    IPLSimulator,
    IPLSource,
);

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLbool {
    IPL_FALSE = 0,
    IPL_TRUE = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLerror {
    IPL_STATUS_SUCCESS = 0,
    IPL_STATUS_FAILURE = 1,
    IPL_STATUS_OUTOFMEMORY = 2,
    IPL_STATUS_INITIALIZATION = 3,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLSIMDLevel {
    IPL_SIMDLEVEL_SSE2 = 0,
    IPL_SIMDLEVEL_SSE4 = 1,
    IPL_SIMDLEVEL_AVX = 2,
    IPL_SIMDLEVEL_AVX2 = 3,
    IPL_SIMDLEVEL_AVX512 = 4,
}

pub const IPL_SIMDLEVEL_NEON: IPLSIMDLevel = IPLSIMDLevel::IPL_SIMDLEVEL_SSE2;
// The C API uses enum bit flags; store them as i32 so callers can combine the bits.
pub const IPL_CONTEXTFLAGS_VALIDATION: i32 = 1 << 0;
pub const IPL_CONTEXTFLAGS_FORCE_32BIT: i32 = 0x7fff_ffff;

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLLogLevel {
    IPL_LOGLEVEL_INFO = 0,
    IPL_LOGLEVEL_WARNING = 1,
    IPL_LOGLEVEL_ERROR = 2,
    IPL_LOGLEVEL_DEBUG = 3,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLSceneType {
    IPL_SCENETYPE_DEFAULT = 0,
    IPL_SCENETYPE_EMBREE = 1,
    IPL_SCENETYPE_RADEONRAYS = 2,
    IPL_SCENETYPE_CUSTOM = 3,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLOcclusionType {
    IPL_OCCLUSIONTYPE_RAYCAST = 0,
    IPL_OCCLUSIONTYPE_VOLUMETRIC = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLHRTFType {
    IPL_HRTFTYPE_DEFAULT = 0,
    IPL_HRTFTYPE_SOFA = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLHRTFNormType {
    IPL_HRTFNORMTYPE_NONE = 0,
    IPL_HRTFNORMTYPE_RMS = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLHRTFInterpolation {
    IPL_HRTFINTERPOLATION_NEAREST = 0,
    IPL_HRTFINTERPOLATION_BILINEAR = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLSpeakerLayoutType {
    IPL_SPEAKERLAYOUTTYPE_MONO = 0,
    IPL_SPEAKERLAYOUTTYPE_STEREO = 1,
    IPL_SPEAKERLAYOUTTYPE_QUADRAPHONIC = 2,
    IPL_SPEAKERLAYOUTTYPE_SURROUND_5_1 = 3,
    IPL_SPEAKERLAYOUTTYPE_SURROUND_7_1 = 4,
    IPL_SPEAKERLAYOUTTYPE_CUSTOM = 5,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLAmbisonicsType {
    IPL_AMBISONICSTYPE_N3D = 0,
    IPL_AMBISONICSTYPE_SN3D = 1,
    IPL_AMBISONICSTYPE_FUMA = 2,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLAudioEffectState {
    IPL_AUDIOEFFECTSTATE_TAILREMAINING = 0,
    IPL_AUDIOEFFECTSTATE_TAILCOMPLETE = 1,
}

pub const IPL_DIRECTEFFECTFLAGS_APPLYDISTANCEATTENUATION: i32 = 1 << 0;
pub const IPL_DIRECTEFFECTFLAGS_APPLYAIRABSORPTION: i32 = 1 << 1;
pub const IPL_DIRECTEFFECTFLAGS_APPLYDIRECTIVITY: i32 = 1 << 2;
pub const IPL_DIRECTEFFECTFLAGS_APPLYOCCLUSION: i32 = 1 << 3;
pub const IPL_DIRECTEFFECTFLAGS_APPLYTRANSMISSION: i32 = 1 << 4;

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLTransmissionType {
    IPL_TRANSMISSIONTYPE_FREQINDEPENDENT = 0,
    IPL_TRANSMISSIONTYPE_FREQDEPENDENT = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLReflectionEffectType {
    IPL_REFLECTIONEFFECTTYPE_CONVOLUTION = 0,
    IPL_REFLECTIONEFFECTTYPE_PARAMETRIC = 1,
    IPL_REFLECTIONEFFECTTYPE_HYBRID = 2,
    IPL_REFLECTIONEFFECTTYPE_TAN = 3,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLProbeGenerationType {
    IPL_PROBEGENERATIONTYPE_CENTROID = 0,
    IPL_PROBEGENERATIONTYPE_UNIFORMFLOOR = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLBakedDataVariation {
    IPL_BAKEDDATAVARIATION_REVERB = 0,
    IPL_BAKEDDATAVARIATION_STATICSOURCE = 1,
    IPL_BAKEDDATAVARIATION_STATICLISTENER = 2,
    IPL_BAKEDDATAVARIATION_DYNAMIC = 3,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLBakedDataType {
    IPL_BAKEDDATATYPE_REFLECTIONS = 0,
    IPL_BAKEDDATATYPE_PATHING = 1,
}

pub const IPL_REFLECTIONSBAKEFLAGS_BAKECONVOLUTION: i32 = 1 << 0;
pub const IPL_REFLECTIONSBAKEFLAGS_BAKEPARAMETRIC: i32 = 1 << 1;
pub const IPL_SIMULATIONFLAGS_DIRECT: i32 = 1 << 0;
pub const IPL_SIMULATIONFLAGS_REFLECTIONS: i32 = 1 << 1;
pub const IPL_SIMULATIONFLAGS_PATHING: i32 = 1 << 2;
pub const IPL_DIRECTSIMULATIONFLAGS_DISTANCEATTENUATION: i32 = 1 << 0;
pub const IPL_DIRECTSIMULATIONFLAGS_AIRABSORPTION: i32 = 1 << 1;
pub const IPL_DIRECTSIMULATIONFLAGS_DIRECTIVITY: i32 = 1 << 2;
pub const IPL_DIRECTSIMULATIONFLAGS_OCCLUSION: i32 = 1 << 3;
pub const IPL_DIRECTSIMULATIONFLAGS_TRANSMISSION: i32 = 1 << 4;

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLDistanceAttenuationModelType {
    IPL_DISTANCEATTENUATIONTYPE_DEFAULT = 0,
    IPL_DISTANCEATTENUATIONTYPE_INVERSEDISTANCE = 1,
    IPL_DISTANCEATTENUATIONTYPE_CALLBACK = 2,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLAirAbsorptionModelType {
    IPL_AIRABSORPTIONTYPE_DEFAULT = 0,
    IPL_AIRABSORPTIONTYPE_EXPONENTIAL = 1,
    IPL_AIRABSORPTIONTYPE_CALLBACK = 2,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IPLDeviationModelType {
    IPL_DEVIATIONTYPE_DEFAULT = 0,
    IPL_DEVIATIONTYPE_CALLBACK = 1,
}

pub type IPLProgressCallback = Option<unsafe extern "C" fn(f32, *mut c_void)>;
pub type IPLLogFunction = Option<unsafe extern "C" fn(IPLLogLevel, *const c_char)>;
pub type IPLAllocateFunction = Option<unsafe extern "C" fn(usize, usize) -> *mut c_void>;
pub type IPLFreeFunction = Option<unsafe extern "C" fn(*mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLContextSettings {
    pub version: u32,
    pub log_callback: IPLLogFunction,
    pub allocate_callback: IPLAllocateFunction,
    pub free_callback: IPLFreeFunction,
    pub simd_level: IPLSIMDLevel,
    pub flags: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IPLVector3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLMatrix4x4 {
    pub elements: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLBox {
    pub min_coordinates: IPLVector3,
    pub max_coordinates: IPLVector3,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSphere {
    pub center: IPLVector3,
    pub radius: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLCoordinateSpace3 {
    pub right: IPLVector3,
    pub up: IPLVector3,
    pub ahead: IPLVector3,
    pub origin: IPLVector3,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLTriangle {
    pub indices: [i32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLRay {
    pub origin: IPLVector3,
    pub direction: IPLVector3,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLMaterial {
    pub absorption: [f32; IPL_NUM_BANDS],
    pub scattering: f32,
    pub transmission: [f32; IPL_NUM_BANDS],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLHit {
    pub distance: f32,
    pub triangle_index: i32,
    pub object_index: i32,
    pub material_index: i32,
    pub normal: IPLVector3,
    pub material: *mut IPLMaterial,
}

pub type IPLClosestHitCallback =
    Option<unsafe extern "C" fn(*const IPLRay, f32, f32, *mut IPLHit, *mut c_void)>;
pub type IPLAnyHitCallback =
    Option<unsafe extern "C" fn(*const IPLRay, f32, f32, *mut u8, *mut c_void)>;
pub type IPLBatchedClosestHitCallback = Option<
    unsafe extern "C" fn(i32, *const IPLRay, *const f32, *const f32, *mut IPLHit, *mut c_void),
>;
pub type IPLBatchedAnyHitCallback =
    Option<unsafe extern "C" fn(i32, *const IPLRay, *const f32, *const f32, *mut u8, *mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSerializedObjectSettings {
    pub data: *mut u8,
    pub size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSceneSettings {
    pub scene_type: IPLSceneType,
    pub closest_hit_callback: IPLClosestHitCallback,
    pub any_hit_callback: IPLAnyHitCallback,
    pub batched_closest_hit_callback: IPLBatchedClosestHitCallback,
    pub batched_any_hit_callback: IPLBatchedAnyHitCallback,
    pub user_data: *mut c_void,
    pub embree_device: IPLEmbreeDevice,
    pub radeon_rays_device: IPLRadeonRaysDevice,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLStaticMeshSettings {
    pub num_vertices: i32,
    pub num_triangles: i32,
    pub num_materials: i32,
    pub vertices: *mut IPLVector3,
    pub triangles: *mut IPLTriangle,
    pub material_indices: *mut i32,
    pub materials: *mut IPLMaterial,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLAudioSettings {
    pub sampling_rate: i32,
    pub frame_size: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLAudioBuffer {
    pub num_channels: i32,
    pub num_samples: i32,
    pub data: *mut *mut f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSpeakerLayout {
    pub layout_type: IPLSpeakerLayoutType,
    pub num_speakers: i32,
    pub speakers: *mut IPLVector3,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLHRTFSettings {
    pub hrtf_type: IPLHRTFType,
    pub sofa_file_name: *const c_char,
    pub sofa_data: *const u8,
    pub sofa_data_size: i32,
    pub volume: f32,
    pub norm_type: IPLHRTFNormType,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLPanningEffectSettings {
    pub speaker_layout: IPLSpeakerLayout,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLPanningEffectParams {
    pub direction: IPLVector3,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLBinauralEffectSettings {
    pub hrtf: IPLHRTF,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLBinauralEffectParams {
    pub direction: IPLVector3,
    pub interpolation: IPLHRTFInterpolation,
    pub spatial_blend: f32,
    pub hrtf: IPLHRTF,
    pub peak_delays: *mut f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLAmbisonicsDecodeEffectSettings {
    pub speaker_layout: IPLSpeakerLayout,
    pub hrtf: IPLHRTF,
    pub max_order: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLAmbisonicsDecodeEffectParams {
    pub order: i32,
    pub hrtf: IPLHRTF,
    pub orientation: IPLCoordinateSpace3,
    pub binaural: IPLbool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLDirectEffectSettings {
    pub num_channels: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLDirectEffectParams {
    pub flags: i32,
    pub transmission_type: IPLTransmissionType,
    pub distance_attenuation: f32,
    pub air_absorption: [f32; IPL_NUM_BANDS],
    pub directivity: f32,
    pub occlusion: f32,
    pub transmission: [f32; IPL_NUM_BANDS],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLReflectionEffectSettings {
    pub reflection_type: IPLReflectionEffectType,
    pub ir_size: i32,
    pub num_channels: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLReflectionEffectParams {
    pub reflection_type: IPLReflectionEffectType,
    pub ir: IPLReflectionEffectIR,
    pub reverb_times: [f32; IPL_NUM_BANDS],
    pub eq: [f32; IPL_NUM_BANDS],
    pub delay: i32,
    pub num_channels: i32,
    pub ir_size: i32,
    pub tan_device: IPLTrueAudioNextDevice,
    pub tan_slot: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLProbeGenerationParams {
    pub generation_type: IPLProbeGenerationType,
    pub spacing: f32,
    pub height: f32,
    pub transform: IPLMatrix4x4,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLBakedDataIdentifier {
    pub data_type: IPLBakedDataType,
    pub variation: IPLBakedDataVariation,
    pub endpoint_influence: IPLSphere,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLReflectionsBakeParams {
    pub scene: IPLScene,
    pub probe_batch: IPLProbeBatch,
    pub scene_type: IPLSceneType,
    pub identifier: IPLBakedDataIdentifier,
    pub bake_flags: i32,
    pub num_rays: i32,
    pub num_diffuse_samples: i32,
    pub num_bounces: i32,
    pub simulated_duration: f32,
    pub saved_duration: f32,
    pub order: i32,
    pub num_threads: i32,
    pub ray_batch_size: i32,
    pub irradiance_min_distance: f32,
    pub bake_batch_size: i32,
    pub opencl_device: IPLOpenCLDevice,
    pub radeon_rays_device: IPLRadeonRaysDevice,
}

pub type IPLDistanceAttenuationCallback = Option<unsafe extern "C" fn(f32, *mut c_void) -> f32>;
pub type IPLAirAbsorptionCallback = Option<unsafe extern "C" fn(f32, i32, *mut c_void) -> f32>;
pub type IPLDirectivityCallback = Option<unsafe extern "C" fn(IPLVector3, *mut c_void) -> f32>;
pub type IPLDeviationCallback = Option<unsafe extern "C" fn(f32, i32, *mut c_void) -> f32>;
pub type IPLPathingVisualizationCallback =
    Option<unsafe extern "C" fn(IPLVector3, IPLVector3, IPLbool, *mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLDistanceAttenuationModel {
    pub model_type: IPLDistanceAttenuationModelType,
    pub min_distance: f32,
    pub callback: IPLDistanceAttenuationCallback,
    pub user_data: *mut c_void,
    pub dirty: IPLbool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLAirAbsorptionModel {
    pub model_type: IPLAirAbsorptionModelType,
    pub coefficients: [f32; IPL_NUM_BANDS],
    pub callback: IPLAirAbsorptionCallback,
    pub user_data: *mut c_void,
    pub dirty: IPLbool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLDirectivity {
    pub dipole_weight: f32,
    pub dipole_power: f32,
    pub callback: IPLDirectivityCallback,
    pub user_data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLDeviationModel {
    pub model_type: IPLDeviationModelType,
    pub callback: IPLDeviationCallback,
    pub user_data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSimulationSettings {
    pub flags: i32,
    pub scene_type: IPLSceneType,
    pub reflection_type: IPLReflectionEffectType,
    pub max_num_occlusion_samples: i32,
    pub max_num_rays: i32,
    pub num_diffuse_samples: i32,
    pub max_duration: f32,
    pub max_order: i32,
    pub max_num_sources: i32,
    pub num_threads: i32,
    pub ray_batch_size: i32,
    pub num_vis_samples: i32,
    pub sampling_rate: i32,
    pub frame_size: i32,
    pub opencl_device: IPLOpenCLDevice,
    pub radeon_rays_device: IPLRadeonRaysDevice,
    pub tan_device: IPLTrueAudioNextDevice,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSourceSettings {
    pub flags: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSimulationInputs {
    pub flags: i32,
    pub direct_flags: i32,
    pub source: IPLCoordinateSpace3,
    pub distance_attenuation_model: IPLDistanceAttenuationModel,
    pub air_absorption_model: IPLAirAbsorptionModel,
    pub directivity: IPLDirectivity,
    pub occlusion_type: IPLOcclusionType,
    pub occlusion_radius: f32,
    pub num_occlusion_samples: i32,
    pub reverb_scale: [f32; IPL_NUM_BANDS],
    pub hybrid_reverb_transition_time: f32,
    pub hybrid_reverb_overlap_percent: f32,
    pub baked: IPLbool,
    pub baked_data_identifier: IPLBakedDataIdentifier,
    pub pathing_probes: IPLProbeBatch,
    pub vis_radius: f32,
    pub vis_threshold: f32,
    pub vis_range: f32,
    pub pathing_order: i32,
    pub enable_validation: IPLbool,
    pub find_alternate_paths: IPLbool,
    pub num_transmission_rays: i32,
    pub deviation_model: *mut IPLDeviationModel,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSimulationSharedInputs {
    pub listener: IPLCoordinateSpace3,
    pub num_rays: i32,
    pub num_bounces: i32,
    pub duration: f32,
    pub order: i32,
    pub irradiance_min_distance: f32,
    pub pathing_vis_callback: IPLPathingVisualizationCallback,
    pub pathing_user_data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLPathEffectParams {
    pub eq_coeffs: [f32; IPL_NUM_BANDS],
    pub sh_coeffs: *mut f32,
    pub order: i32,
    pub binaural: IPLbool,
    pub hrtf: IPLHRTF,
    pub listener: IPLCoordinateSpace3,
    pub normalize_eq: IPLbool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IPLSimulationOutputs {
    pub direct: IPLDirectEffectParams,
    pub reflections: IPLReflectionEffectParams,
    pub pathing: IPLPathEffectParams,
}

pub type IplContextCreateFn =
    unsafe extern "C" fn(*mut IPLContextSettings, *mut IPLContext) -> IPLerror;
pub type IplContextReleaseFn = unsafe extern "C" fn(*mut IPLContext);
pub type IplAudioBufferAllocateFn =
    unsafe extern "C" fn(IPLContext, i32, i32, *mut IPLAudioBuffer) -> IPLerror;
pub type IplAudioBufferFreeFn = unsafe extern "C" fn(IPLContext, *mut IPLAudioBuffer);
pub type IplHrtfCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLHRTFSettings,
    *mut IPLHRTF,
) -> IPLerror;
pub type IplHrtfReleaseFn = unsafe extern "C" fn(*mut IPLHRTF);
pub type IplBinauralEffectCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLBinauralEffectSettings,
    *mut IPLBinauralEffect,
) -> IPLerror;
pub type IplBinauralEffectReleaseFn = unsafe extern "C" fn(*mut IPLBinauralEffect);
pub type IplBinauralEffectResetFn = unsafe extern "C" fn(IPLBinauralEffect);
pub type IplBinauralEffectApplyFn = unsafe extern "C" fn(
    IPLBinauralEffect,
    *mut IPLBinauralEffectParams,
    *mut IPLAudioBuffer,
    *mut IPLAudioBuffer,
) -> IPLAudioEffectState;
pub type IplDirectEffectCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLDirectEffectSettings,
    *mut IPLDirectEffect,
) -> IPLerror;
pub type IplDirectEffectReleaseFn = unsafe extern "C" fn(*mut IPLDirectEffect);
pub type IplDirectEffectResetFn = unsafe extern "C" fn(IPLDirectEffect);
pub type IplDirectEffectApplyFn = unsafe extern "C" fn(
    IPLDirectEffect,
    *mut IPLDirectEffectParams,
    *mut IPLAudioBuffer,
    *mut IPLAudioBuffer,
) -> IPLAudioEffectState;
pub type IplPanningEffectCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLPanningEffectSettings,
    *mut IPLPanningEffect,
) -> IPLerror;
pub type IplPanningEffectReleaseFn = unsafe extern "C" fn(*mut IPLPanningEffect);
pub type IplPanningEffectResetFn = unsafe extern "C" fn(IPLPanningEffect);
pub type IplPanningEffectApplyFn = unsafe extern "C" fn(
    IPLPanningEffect,
    *mut IPLPanningEffectParams,
    *mut IPLAudioBuffer,
    *mut IPLAudioBuffer,
) -> IPLAudioEffectState;
pub type IplReflectionEffectCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLReflectionEffectSettings,
    *mut IPLReflectionEffect,
) -> IPLerror;
pub type IplReflectionEffectReleaseFn = unsafe extern "C" fn(*mut IPLReflectionEffect);
pub type IplReflectionEffectResetFn = unsafe extern "C" fn(IPLReflectionEffect);
pub type IplReflectionEffectApplyFn = unsafe extern "C" fn(
    IPLReflectionEffect,
    *mut IPLReflectionEffectParams,
    *mut IPLAudioBuffer,
    *mut IPLAudioBuffer,
    IPLReflectionMixer,
) -> IPLAudioEffectState;
pub type IplReflectionMixerCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLReflectionEffectSettings,
    *mut IPLReflectionMixer,
) -> IPLerror;
pub type IplReflectionMixerReleaseFn = unsafe extern "C" fn(*mut IPLReflectionMixer);
pub type IplReflectionMixerResetFn = unsafe extern "C" fn(IPLReflectionMixer);
pub type IplReflectionMixerApplyFn = unsafe extern "C" fn(
    IPLReflectionMixer,
    *mut IPLReflectionEffectParams,
    *mut IPLAudioBuffer,
) -> IPLAudioEffectState;
pub type IplAmbisonicsDecodeEffectCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLAudioSettings,
    *mut IPLAmbisonicsDecodeEffectSettings,
    *mut IPLAmbisonicsDecodeEffect,
) -> IPLerror;
pub type IplAmbisonicsDecodeEffectReleaseFn = unsafe extern "C" fn(*mut IPLAmbisonicsDecodeEffect);
pub type IplAmbisonicsDecodeEffectResetFn = unsafe extern "C" fn(IPLAmbisonicsDecodeEffect);
pub type IplAmbisonicsDecodeEffectApplyFn = unsafe extern "C" fn(
    IPLAmbisonicsDecodeEffect,
    *mut IPLAmbisonicsDecodeEffectParams,
    *mut IPLAudioBuffer,
    *mut IPLAudioBuffer,
) -> IPLAudioEffectState;
pub type IplSceneCreateFn =
    unsafe extern "C" fn(IPLContext, *mut IPLSceneSettings, *mut IPLScene) -> IPLerror;
pub type IplSceneReleaseFn = unsafe extern "C" fn(*mut IPLScene);
pub type IplSceneCommitFn = unsafe extern "C" fn(IPLScene);
pub type IplStaticMeshCreateFn =
    unsafe extern "C" fn(IPLScene, *mut IPLStaticMeshSettings, *mut IPLStaticMesh) -> IPLerror;
pub type IplStaticMeshReleaseFn = unsafe extern "C" fn(*mut IPLStaticMesh);
pub type IplStaticMeshAddFn = unsafe extern "C" fn(IPLStaticMesh, IPLScene);
pub type IplStaticMeshRemoveFn = unsafe extern "C" fn(IPLStaticMesh, IPLScene);
pub type IplSimulatorCreateFn =
    unsafe extern "C" fn(IPLContext, *mut IPLSimulationSettings, *mut IPLSimulator) -> IPLerror;
pub type IplSimulatorReleaseFn = unsafe extern "C" fn(*mut IPLSimulator);
pub type IplSimulatorSetSceneFn = unsafe extern "C" fn(IPLSimulator, IPLScene);
pub type IplSimulatorAddProbeBatchFn = unsafe extern "C" fn(IPLSimulator, IPLProbeBatch);
pub type IplSimulatorRemoveProbeBatchFn = unsafe extern "C" fn(IPLSimulator, IPLProbeBatch);
pub type IplSimulatorSetSharedInputsFn =
    unsafe extern "C" fn(IPLSimulator, i32, *mut IPLSimulationSharedInputs);
pub type IplSimulatorCommitFn = unsafe extern "C" fn(IPLSimulator);
pub type IplSimulatorRunFn = unsafe extern "C" fn(IPLSimulator);
pub type IplSourceCreateFn =
    unsafe extern "C" fn(IPLSimulator, *mut IPLSourceSettings, *mut IPLSource) -> IPLerror;
pub type IplSourceReleaseFn = unsafe extern "C" fn(*mut IPLSource);
pub type IplSourceAddFn = unsafe extern "C" fn(IPLSource, IPLSimulator);
pub type IplSourceRemoveFn = unsafe extern "C" fn(IPLSource, IPLSimulator);
pub type IplSourceSetInputsFn = unsafe extern "C" fn(IPLSource, i32, *mut IPLSimulationInputs);
pub type IplSourceGetOutputsFn = unsafe extern "C" fn(IPLSource, i32, *mut IPLSimulationOutputs);
pub type IplProbeArrayCreateFn = unsafe extern "C" fn(IPLContext, *mut IPLProbeArray) -> IPLerror;
pub type IplProbeArrayReleaseFn = unsafe extern "C" fn(*mut IPLProbeArray);
pub type IplProbeArrayGenerateProbesFn =
    unsafe extern "C" fn(IPLProbeArray, IPLScene, *mut IPLProbeGenerationParams);
pub type IplProbeArrayGetNumProbesFn = unsafe extern "C" fn(IPLProbeArray) -> i32;
pub type IplProbeArrayGetProbeFn = unsafe extern "C" fn(IPLProbeArray, i32) -> IPLSphere;
pub type IplProbeBatchCreateFn = unsafe extern "C" fn(IPLContext, *mut IPLProbeBatch) -> IPLerror;
pub type IplProbeBatchReleaseFn = unsafe extern "C" fn(*mut IPLProbeBatch);
pub type IplProbeBatchLoadFn =
    unsafe extern "C" fn(IPLContext, IPLSerializedObject, *mut IPLProbeBatch) -> IPLerror;
pub type IplProbeBatchSaveFn = unsafe extern "C" fn(IPLProbeBatch, IPLSerializedObject);
pub type IplProbeBatchGetNumProbesFn = unsafe extern "C" fn(IPLProbeBatch) -> i32;
pub type IplProbeBatchAddProbeFn = unsafe extern "C" fn(IPLProbeBatch, IPLSphere);
pub type IplProbeBatchAddProbeArrayFn = unsafe extern "C" fn(IPLProbeBatch, IPLProbeArray);
pub type IplProbeBatchRemoveProbeFn = unsafe extern "C" fn(IPLProbeBatch, i32);
pub type IplProbeBatchCommitFn = unsafe extern "C" fn(IPLProbeBatch);
pub type IplProbeBatchRemoveDataFn =
    unsafe extern "C" fn(IPLProbeBatch, *mut IPLBakedDataIdentifier);
pub type IplProbeBatchGetDataSizeFn =
    unsafe extern "C" fn(IPLProbeBatch, *mut IPLBakedDataIdentifier) -> usize;
pub type IplProbeBatchGetEnergyFieldFn =
    unsafe extern "C" fn(IPLProbeBatch, *mut IPLBakedDataIdentifier, i32, IPLEnergyField);
pub type IplProbeBatchGetReverbFn =
    unsafe extern "C" fn(IPLProbeBatch, *mut IPLBakedDataIdentifier, i32, *mut f32);
pub type IplReflectionsBakerBakeFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLReflectionsBakeParams,
    IPLProgressCallback,
    *mut c_void,
);
pub type IplReflectionsBakerCancelBakeFn = unsafe extern "C" fn(IPLContext);
pub type IplSerializedObjectCreateFn = unsafe extern "C" fn(
    IPLContext,
    *mut IPLSerializedObjectSettings,
    *mut IPLSerializedObject,
) -> IPLerror;
pub type IplSerializedObjectReleaseFn = unsafe extern "C" fn(*mut IPLSerializedObject);
pub type IplSerializedObjectGetSizeFn = unsafe extern "C" fn(IPLSerializedObject) -> usize;
pub type IplSerializedObjectGetDataFn = unsafe extern "C" fn(IPLSerializedObject) -> *mut u8;

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    macro_rules! layout {
        ($type:ty, $size:expr, $align:expr) => {
            assert_eq!(size_of::<$type>(), $size, stringify!($type));
            assert_eq!(align_of::<$type>(), $align, stringify!($type));
        };
    }

    macro_rules! offset {
        ($type:ty, $field:ident, $offset:expr) => {
            assert_eq!(
                offset_of!($type, $field),
                $offset,
                concat!(stringify!($type), ".", stringify!($field))
            );
        };
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn ffi_struct_layout_matches_phonon_4_8_1_64_bit_abi() {
        layout!(IPLContextSettings, 40, 8);
        offset!(IPLContextSettings, version, 0);
        offset!(IPLContextSettings, log_callback, 8);
        offset!(IPLContextSettings, allocate_callback, 16);
        offset!(IPLContextSettings, free_callback, 24);
        offset!(IPLContextSettings, simd_level, 32);
        offset!(IPLContextSettings, flags, 36);

        layout!(IPLVector3, 12, 4);
        offset!(IPLVector3, x, 0);
        offset!(IPLVector3, y, 4);
        offset!(IPLVector3, z, 8);
        layout!(IPLMatrix4x4, 64, 4);
        offset!(IPLMatrix4x4, elements, 0);
        layout!(IPLBox, 24, 4);
        offset!(IPLBox, min_coordinates, 0);
        offset!(IPLBox, max_coordinates, 12);
        layout!(IPLSphere, 16, 4);
        offset!(IPLSphere, center, 0);
        offset!(IPLSphere, radius, 12);
        layout!(IPLCoordinateSpace3, 48, 4);
        offset!(IPLCoordinateSpace3, right, 0);
        offset!(IPLCoordinateSpace3, up, 12);
        offset!(IPLCoordinateSpace3, ahead, 24);
        offset!(IPLCoordinateSpace3, origin, 36);
        layout!(IPLTriangle, 12, 4);
        offset!(IPLTriangle, indices, 0);
        layout!(IPLRay, 24, 4);
        offset!(IPLRay, origin, 0);
        offset!(IPLRay, direction, 12);
        layout!(IPLMaterial, 28, 4);
        offset!(IPLMaterial, absorption, 0);
        offset!(IPLMaterial, scattering, 12);
        offset!(IPLMaterial, transmission, 16);
        layout!(IPLHit, 40, 8);
        offset!(IPLHit, distance, 0);
        offset!(IPLHit, triangle_index, 4);
        offset!(IPLHit, object_index, 8);
        offset!(IPLHit, material_index, 12);
        offset!(IPLHit, normal, 16);
        offset!(IPLHit, material, 32);

        layout!(IPLSerializedObjectSettings, 16, 8);
        offset!(IPLSerializedObjectSettings, data, 0);
        offset!(IPLSerializedObjectSettings, size, 8);
        layout!(IPLSceneSettings, 64, 8);
        offset!(IPLSceneSettings, scene_type, 0);
        offset!(IPLSceneSettings, closest_hit_callback, 8);
        offset!(IPLSceneSettings, any_hit_callback, 16);
        offset!(IPLSceneSettings, batched_closest_hit_callback, 24);
        offset!(IPLSceneSettings, batched_any_hit_callback, 32);
        offset!(IPLSceneSettings, user_data, 40);
        offset!(IPLSceneSettings, embree_device, 48);
        offset!(IPLSceneSettings, radeon_rays_device, 56);
        layout!(IPLStaticMeshSettings, 48, 8);
        offset!(IPLStaticMeshSettings, num_vertices, 0);
        offset!(IPLStaticMeshSettings, num_triangles, 4);
        offset!(IPLStaticMeshSettings, num_materials, 8);
        offset!(IPLStaticMeshSettings, vertices, 16);
        offset!(IPLStaticMeshSettings, triangles, 24);
        offset!(IPLStaticMeshSettings, material_indices, 32);
        offset!(IPLStaticMeshSettings, materials, 40);

        layout!(IPLAudioSettings, 8, 4);
        offset!(IPLAudioSettings, sampling_rate, 0);
        offset!(IPLAudioSettings, frame_size, 4);
        layout!(IPLAudioBuffer, 16, 8);
        offset!(IPLAudioBuffer, num_channels, 0);
        offset!(IPLAudioBuffer, num_samples, 4);
        offset!(IPLAudioBuffer, data, 8);
        layout!(IPLSpeakerLayout, 16, 8);
        offset!(IPLSpeakerLayout, layout_type, 0);
        offset!(IPLSpeakerLayout, num_speakers, 4);
        offset!(IPLSpeakerLayout, speakers, 8);
        layout!(IPLHRTFSettings, 40, 8);
        offset!(IPLHRTFSettings, hrtf_type, 0);
        offset!(IPLHRTFSettings, sofa_file_name, 8);
        offset!(IPLHRTFSettings, sofa_data, 16);
        offset!(IPLHRTFSettings, sofa_data_size, 24);
        offset!(IPLHRTFSettings, volume, 28);
        offset!(IPLHRTFSettings, norm_type, 32);
        layout!(IPLPanningEffectSettings, 16, 8);
        offset!(IPLPanningEffectSettings, speaker_layout, 0);
        layout!(IPLPanningEffectParams, 12, 4);
        offset!(IPLPanningEffectParams, direction, 0);
        layout!(IPLBinauralEffectSettings, 8, 8);
        offset!(IPLBinauralEffectSettings, hrtf, 0);
        layout!(IPLBinauralEffectParams, 40, 8);
        offset!(IPLBinauralEffectParams, direction, 0);
        offset!(IPLBinauralEffectParams, interpolation, 12);
        offset!(IPLBinauralEffectParams, spatial_blend, 16);
        offset!(IPLBinauralEffectParams, hrtf, 24);
        offset!(IPLBinauralEffectParams, peak_delays, 32);
        layout!(IPLAmbisonicsDecodeEffectSettings, 32, 8);
        offset!(IPLAmbisonicsDecodeEffectSettings, speaker_layout, 0);
        offset!(IPLAmbisonicsDecodeEffectSettings, hrtf, 16);
        offset!(IPLAmbisonicsDecodeEffectSettings, max_order, 24);
        layout!(IPLAmbisonicsDecodeEffectParams, 72, 8);
        offset!(IPLAmbisonicsDecodeEffectParams, order, 0);
        offset!(IPLAmbisonicsDecodeEffectParams, hrtf, 8);
        offset!(IPLAmbisonicsDecodeEffectParams, orientation, 16);
        offset!(IPLAmbisonicsDecodeEffectParams, binaural, 64);

        layout!(IPLDirectEffectSettings, 4, 4);
        offset!(IPLDirectEffectSettings, num_channels, 0);
        layout!(IPLDirectEffectParams, 44, 4);
        offset!(IPLDirectEffectParams, flags, 0);
        offset!(IPLDirectEffectParams, transmission_type, 4);
        offset!(IPLDirectEffectParams, distance_attenuation, 8);
        offset!(IPLDirectEffectParams, air_absorption, 12);
        offset!(IPLDirectEffectParams, directivity, 24);
        offset!(IPLDirectEffectParams, occlusion, 28);
        offset!(IPLDirectEffectParams, transmission, 32);
        layout!(IPLReflectionEffectSettings, 12, 4);
        offset!(IPLReflectionEffectSettings, reflection_type, 0);
        offset!(IPLReflectionEffectSettings, ir_size, 4);
        offset!(IPLReflectionEffectSettings, num_channels, 8);
        layout!(IPLReflectionEffectParams, 72, 8);
        offset!(IPLReflectionEffectParams, reflection_type, 0);
        offset!(IPLReflectionEffectParams, ir, 8);
        offset!(IPLReflectionEffectParams, reverb_times, 16);
        offset!(IPLReflectionEffectParams, eq, 28);
        offset!(IPLReflectionEffectParams, delay, 40);
        offset!(IPLReflectionEffectParams, num_channels, 44);
        offset!(IPLReflectionEffectParams, ir_size, 48);
        offset!(IPLReflectionEffectParams, tan_device, 56);
        offset!(IPLReflectionEffectParams, tan_slot, 64);

        layout!(IPLProbeGenerationParams, 76, 4);
        offset!(IPLProbeGenerationParams, generation_type, 0);
        offset!(IPLProbeGenerationParams, spacing, 4);
        offset!(IPLProbeGenerationParams, height, 8);
        offset!(IPLProbeGenerationParams, transform, 12);
        layout!(IPLBakedDataIdentifier, 24, 4);
        offset!(IPLBakedDataIdentifier, data_type, 0);
        offset!(IPLBakedDataIdentifier, variation, 4);
        offset!(IPLBakedDataIdentifier, endpoint_influence, 8);
        layout!(IPLReflectionsBakeParams, 104, 8);
        offset!(IPLReflectionsBakeParams, scene, 0);
        offset!(IPLReflectionsBakeParams, probe_batch, 8);
        offset!(IPLReflectionsBakeParams, scene_type, 16);
        offset!(IPLReflectionsBakeParams, identifier, 20);
        offset!(IPLReflectionsBakeParams, bake_flags, 44);
        offset!(IPLReflectionsBakeParams, num_rays, 48);
        offset!(IPLReflectionsBakeParams, num_diffuse_samples, 52);
        offset!(IPLReflectionsBakeParams, num_bounces, 56);
        offset!(IPLReflectionsBakeParams, simulated_duration, 60);
        offset!(IPLReflectionsBakeParams, saved_duration, 64);
        offset!(IPLReflectionsBakeParams, order, 68);
        offset!(IPLReflectionsBakeParams, num_threads, 72);
        offset!(IPLReflectionsBakeParams, ray_batch_size, 76);
        offset!(IPLReflectionsBakeParams, irradiance_min_distance, 80);
        offset!(IPLReflectionsBakeParams, bake_batch_size, 84);
        offset!(IPLReflectionsBakeParams, opencl_device, 88);
        offset!(IPLReflectionsBakeParams, radeon_rays_device, 96);

        layout!(IPLDistanceAttenuationModel, 32, 8);
        offset!(IPLDistanceAttenuationModel, model_type, 0);
        offset!(IPLDistanceAttenuationModel, min_distance, 4);
        offset!(IPLDistanceAttenuationModel, callback, 8);
        offset!(IPLDistanceAttenuationModel, user_data, 16);
        offset!(IPLDistanceAttenuationModel, dirty, 24);
        layout!(IPLAirAbsorptionModel, 40, 8);
        offset!(IPLAirAbsorptionModel, model_type, 0);
        offset!(IPLAirAbsorptionModel, coefficients, 4);
        offset!(IPLAirAbsorptionModel, callback, 16);
        offset!(IPLAirAbsorptionModel, user_data, 24);
        offset!(IPLAirAbsorptionModel, dirty, 32);
        layout!(IPLDirectivity, 24, 8);
        offset!(IPLDirectivity, dipole_weight, 0);
        offset!(IPLDirectivity, dipole_power, 4);
        offset!(IPLDirectivity, callback, 8);
        offset!(IPLDirectivity, user_data, 16);
        layout!(IPLDeviationModel, 24, 8);
        offset!(IPLDeviationModel, model_type, 0);
        offset!(IPLDeviationModel, callback, 8);
        offset!(IPLDeviationModel, user_data, 16);
        layout!(IPLSimulationSettings, 80, 8);
        offset!(IPLSimulationSettings, flags, 0);
        offset!(IPLSimulationSettings, scene_type, 4);
        offset!(IPLSimulationSettings, reflection_type, 8);
        offset!(IPLSimulationSettings, max_num_occlusion_samples, 12);
        offset!(IPLSimulationSettings, max_num_rays, 16);
        offset!(IPLSimulationSettings, num_diffuse_samples, 20);
        offset!(IPLSimulationSettings, max_duration, 24);
        offset!(IPLSimulationSettings, max_order, 28);
        offset!(IPLSimulationSettings, max_num_sources, 32);
        offset!(IPLSimulationSettings, num_threads, 36);
        offset!(IPLSimulationSettings, ray_batch_size, 40);
        offset!(IPLSimulationSettings, num_vis_samples, 44);
        offset!(IPLSimulationSettings, sampling_rate, 48);
        offset!(IPLSimulationSettings, frame_size, 52);
        offset!(IPLSimulationSettings, opencl_device, 56);
        offset!(IPLSimulationSettings, radeon_rays_device, 64);
        offset!(IPLSimulationSettings, tan_device, 72);
        layout!(IPLSourceSettings, 4, 4);
        offset!(IPLSourceSettings, flags, 0);
        layout!(IPLSimulationInputs, 264, 8);
        offset!(IPLSimulationInputs, flags, 0);
        offset!(IPLSimulationInputs, direct_flags, 4);
        offset!(IPLSimulationInputs, source, 8);
        offset!(IPLSimulationInputs, distance_attenuation_model, 56);
        offset!(IPLSimulationInputs, air_absorption_model, 88);
        offset!(IPLSimulationInputs, directivity, 128);
        offset!(IPLSimulationInputs, occlusion_type, 152);
        offset!(IPLSimulationInputs, occlusion_radius, 156);
        offset!(IPLSimulationInputs, num_occlusion_samples, 160);
        offset!(IPLSimulationInputs, reverb_scale, 164);
        offset!(IPLSimulationInputs, hybrid_reverb_transition_time, 176);
        offset!(IPLSimulationInputs, hybrid_reverb_overlap_percent, 180);
        offset!(IPLSimulationInputs, baked, 184);
        offset!(IPLSimulationInputs, baked_data_identifier, 188);
        offset!(IPLSimulationInputs, pathing_probes, 216);
        offset!(IPLSimulationInputs, vis_radius, 224);
        offset!(IPLSimulationInputs, vis_threshold, 228);
        offset!(IPLSimulationInputs, vis_range, 232);
        offset!(IPLSimulationInputs, pathing_order, 236);
        offset!(IPLSimulationInputs, enable_validation, 240);
        offset!(IPLSimulationInputs, find_alternate_paths, 244);
        offset!(IPLSimulationInputs, num_transmission_rays, 248);
        offset!(IPLSimulationInputs, deviation_model, 256);
        layout!(IPLSimulationSharedInputs, 88, 8);
        offset!(IPLSimulationSharedInputs, listener, 0);
        offset!(IPLSimulationSharedInputs, num_rays, 48);
        offset!(IPLSimulationSharedInputs, num_bounces, 52);
        offset!(IPLSimulationSharedInputs, duration, 56);
        offset!(IPLSimulationSharedInputs, order, 60);
        offset!(IPLSimulationSharedInputs, irradiance_min_distance, 64);
        offset!(IPLSimulationSharedInputs, pathing_vis_callback, 72);
        offset!(IPLSimulationSharedInputs, pathing_user_data, 80);
        layout!(IPLPathEffectParams, 96, 8);
        offset!(IPLPathEffectParams, eq_coeffs, 0);
        offset!(IPLPathEffectParams, sh_coeffs, 16);
        offset!(IPLPathEffectParams, order, 24);
        offset!(IPLPathEffectParams, binaural, 28);
        offset!(IPLPathEffectParams, hrtf, 32);
        offset!(IPLPathEffectParams, listener, 40);
        offset!(IPLPathEffectParams, normalize_eq, 88);
        layout!(IPLSimulationOutputs, 216, 8);
        offset!(IPLSimulationOutputs, direct, 0);
        offset!(IPLSimulationOutputs, reflections, 48);
        offset!(IPLSimulationOutputs, pathing, 120);
    }

    #[test]
    fn enum_values_match_phonon_4_8_1() {
        assert_eq!(STEAMAUDIO_VERSION, 0x0004_0801);
        assert_eq!(IPLbool::IPL_FALSE as i32, 0);
        assert_eq!(IPLbool::IPL_TRUE as i32, 1);
        assert_eq!(IPLerror::IPL_STATUS_SUCCESS as i32, 0);
        assert_eq!(IPLerror::IPL_STATUS_FAILURE as i32, 1);
        assert_eq!(IPLerror::IPL_STATUS_OUTOFMEMORY as i32, 2);
        assert_eq!(IPLerror::IPL_STATUS_INITIALIZATION as i32, 3);
        assert_eq!(IPLSIMDLevel::IPL_SIMDLEVEL_SSE2 as i32, 0);
        assert_eq!(IPLSIMDLevel::IPL_SIMDLEVEL_SSE4 as i32, 1);
        assert_eq!(IPLSIMDLevel::IPL_SIMDLEVEL_AVX as i32, 2);
        assert_eq!(IPLSIMDLevel::IPL_SIMDLEVEL_AVX2 as i32, 3);
        assert_eq!(IPLSIMDLevel::IPL_SIMDLEVEL_AVX512 as i32, 4);
        assert_eq!(IPL_SIMDLEVEL_NEON as i32, 0);
        assert_eq!(IPLLogLevel::IPL_LOGLEVEL_INFO as i32, 0);
        assert_eq!(IPLLogLevel::IPL_LOGLEVEL_WARNING as i32, 1);
        assert_eq!(IPLLogLevel::IPL_LOGLEVEL_ERROR as i32, 2);
        assert_eq!(IPLLogLevel::IPL_LOGLEVEL_DEBUG as i32, 3);
        assert_eq!(IPL_CONTEXTFLAGS_VALIDATION, 1);
        assert_eq!(IPL_CONTEXTFLAGS_FORCE_32BIT, 0x7fff_ffff);
        assert_eq!(IPLSceneType::IPL_SCENETYPE_DEFAULT as i32, 0);
        assert_eq!(IPLSceneType::IPL_SCENETYPE_EMBREE as i32, 1);
        assert_eq!(IPLSceneType::IPL_SCENETYPE_RADEONRAYS as i32, 2);
        assert_eq!(IPLSceneType::IPL_SCENETYPE_CUSTOM as i32, 3);
        assert_eq!(IPLOcclusionType::IPL_OCCLUSIONTYPE_RAYCAST as i32, 0);
        assert_eq!(IPLOcclusionType::IPL_OCCLUSIONTYPE_VOLUMETRIC as i32, 1);
        assert_eq!(IPLHRTFType::IPL_HRTFTYPE_DEFAULT as i32, 0);
        assert_eq!(IPLHRTFType::IPL_HRTFTYPE_SOFA as i32, 1);
        assert_eq!(IPLHRTFNormType::IPL_HRTFNORMTYPE_NONE as i32, 0);
        assert_eq!(IPLHRTFNormType::IPL_HRTFNORMTYPE_RMS as i32, 1);
        assert_eq!(
            IPLHRTFInterpolation::IPL_HRTFINTERPOLATION_NEAREST as i32,
            0
        );
        assert_eq!(
            IPLHRTFInterpolation::IPL_HRTFINTERPOLATION_BILINEAR as i32,
            1
        );
        assert_eq!(IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_MONO as i32, 0);
        assert_eq!(IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_STEREO as i32, 1);
        assert_eq!(
            IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_QUADRAPHONIC as i32,
            2
        );
        assert_eq!(
            IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_SURROUND_5_1 as i32,
            3
        );
        assert_eq!(
            IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_SURROUND_7_1 as i32,
            4
        );
        assert_eq!(IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_CUSTOM as i32, 5);
        assert_eq!(IPLAmbisonicsType::IPL_AMBISONICSTYPE_N3D as i32, 0);
        assert_eq!(IPLAmbisonicsType::IPL_AMBISONICSTYPE_SN3D as i32, 1);
        assert_eq!(IPLAmbisonicsType::IPL_AMBISONICSTYPE_FUMA as i32, 2);
        assert_eq!(
            IPLAudioEffectState::IPL_AUDIOEFFECTSTATE_TAILREMAINING as i32,
            0
        );
        assert_eq!(
            IPLAudioEffectState::IPL_AUDIOEFFECTSTATE_TAILCOMPLETE as i32,
            1
        );
        assert_eq!(IPL_DIRECTEFFECTFLAGS_APPLYDISTANCEATTENUATION, 1);
        assert_eq!(IPL_DIRECTEFFECTFLAGS_APPLYAIRABSORPTION, 2);
        assert_eq!(IPL_DIRECTEFFECTFLAGS_APPLYDIRECTIVITY, 4);
        assert_eq!(IPL_DIRECTEFFECTFLAGS_APPLYOCCLUSION, 8);
        assert_eq!(IPL_DIRECTEFFECTFLAGS_APPLYTRANSMISSION, 16);
        assert_eq!(
            IPLTransmissionType::IPL_TRANSMISSIONTYPE_FREQINDEPENDENT as i32,
            0
        );
        assert_eq!(
            IPLTransmissionType::IPL_TRANSMISSIONTYPE_FREQDEPENDENT as i32,
            1
        );
        assert_eq!(
            IPLReflectionEffectType::IPL_REFLECTIONEFFECTTYPE_CONVOLUTION as i32,
            0
        );
        assert_eq!(
            IPLReflectionEffectType::IPL_REFLECTIONEFFECTTYPE_PARAMETRIC as i32,
            1
        );
        assert_eq!(
            IPLReflectionEffectType::IPL_REFLECTIONEFFECTTYPE_HYBRID as i32,
            2
        );
        assert_eq!(
            IPLReflectionEffectType::IPL_REFLECTIONEFFECTTYPE_TAN as i32,
            3
        );
        assert_eq!(
            IPLProbeGenerationType::IPL_PROBEGENERATIONTYPE_CENTROID as i32,
            0
        );
        assert_eq!(
            IPLProbeGenerationType::IPL_PROBEGENERATIONTYPE_UNIFORMFLOOR as i32,
            1
        );
        assert_eq!(
            IPLBakedDataVariation::IPL_BAKEDDATAVARIATION_REVERB as i32,
            0
        );
        assert_eq!(
            IPLBakedDataVariation::IPL_BAKEDDATAVARIATION_STATICSOURCE as i32,
            1
        );
        assert_eq!(
            IPLBakedDataVariation::IPL_BAKEDDATAVARIATION_STATICLISTENER as i32,
            2
        );
        assert_eq!(
            IPLBakedDataVariation::IPL_BAKEDDATAVARIATION_DYNAMIC as i32,
            3
        );
        assert_eq!(IPLBakedDataType::IPL_BAKEDDATATYPE_REFLECTIONS as i32, 0);
        assert_eq!(IPLBakedDataType::IPL_BAKEDDATATYPE_PATHING as i32, 1);
        assert_eq!(IPL_REFLECTIONSBAKEFLAGS_BAKECONVOLUTION, 1);
        assert_eq!(IPL_REFLECTIONSBAKEFLAGS_BAKEPARAMETRIC, 2);
        assert_eq!(IPL_SIMULATIONFLAGS_DIRECT, 1);
        assert_eq!(IPL_SIMULATIONFLAGS_REFLECTIONS, 2);
        assert_eq!(IPL_SIMULATIONFLAGS_PATHING, 4);
        assert_eq!(IPL_DIRECTSIMULATIONFLAGS_DISTANCEATTENUATION, 1);
        assert_eq!(IPL_DIRECTSIMULATIONFLAGS_AIRABSORPTION, 2);
        assert_eq!(IPL_DIRECTSIMULATIONFLAGS_DIRECTIVITY, 4);
        assert_eq!(IPL_DIRECTSIMULATIONFLAGS_OCCLUSION, 8);
        assert_eq!(IPL_DIRECTSIMULATIONFLAGS_TRANSMISSION, 16);
        assert_eq!(
            IPLDistanceAttenuationModelType::IPL_DISTANCEATTENUATIONTYPE_DEFAULT as i32,
            0
        );
        assert_eq!(
            IPLDistanceAttenuationModelType::IPL_DISTANCEATTENUATIONTYPE_INVERSEDISTANCE as i32,
            1
        );
        assert_eq!(
            IPLDistanceAttenuationModelType::IPL_DISTANCEATTENUATIONTYPE_CALLBACK as i32,
            2
        );
        assert_eq!(
            IPLAirAbsorptionModelType::IPL_AIRABSORPTIONTYPE_DEFAULT as i32,
            0
        );
        assert_eq!(
            IPLAirAbsorptionModelType::IPL_AIRABSORPTIONTYPE_EXPONENTIAL as i32,
            1
        );
        assert_eq!(
            IPLAirAbsorptionModelType::IPL_AIRABSORPTIONTYPE_CALLBACK as i32,
            2
        );
        assert_eq!(IPLDeviationModelType::IPL_DEVIATIONTYPE_DEFAULT as i32, 0);
        assert_eq!(IPLDeviationModelType::IPL_DEVIATIONTYPE_CALLBACK as i32, 1);
    }
}
