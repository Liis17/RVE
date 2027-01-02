//! Формат сцен `.rvescene`, runtime-граф `World` и математика камеры, трансформаций и света.

pub mod acoustic_asset;
pub mod acoustics;
pub mod animation;
pub mod asset_kind;
pub mod audio;
pub mod audio_zone;
pub mod camera;
pub mod camera_settings;
pub mod character;
pub mod color_lut;
pub mod decal;
pub mod document;
pub mod fog;
pub mod reflection_probe;
pub use reflection_probe::{
    ProbeBlend, ReflectionProbeComponent, ReflectionProbeInstance, select_probes,
};
pub mod joint;
pub mod light;
pub mod material_asset;
pub(crate) mod material_slots_serde;
pub mod mix_asset;
pub mod navigation;
pub mod network;
pub mod params;
pub mod particles;
pub mod physics_material;
pub mod position;
pub mod post_process;
pub mod prefab;
pub mod projector;
pub mod ribbon;
pub mod shader_asset;
pub mod sound_asset;
pub mod spline;
pub mod terrain;
pub mod trail;
pub mod transform;
pub mod ui_canvas;
pub mod view;
pub mod wind;
pub mod world;
pub use navigation::SceneNavigation;
pub use wind::SceneWind;

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use acoustic_asset::{
    ACOUSTIC_MATERIAL_EXTENSION, AcousticMaterialAsset, AcousticMaterialError,
    AcousticMaterialPreset, MAX_ACOUSTIC_MATERIAL_BYTES,
};
pub use acoustics::{
    AcousticGroupMode, AcousticProbesComponent, AcousticShapeComponent, AcousticShapeKind,
    AcousticShapeRole, AudioSpatializer, MAX_ACOUSTIC_PROBE_COUNT, MAX_ACOUSTIC_PROBE_EXTENT,
    MAX_ACOUSTIC_PROBE_HEIGHT, MAX_ACOUSTIC_PROBE_SPACING, MAX_ACOUSTIC_SHAPE_EXTENT,
    acoustic_probes_problem, acoustic_shape_problem,
};
pub use animation::{
    AnimationMarker, AnimationMatch, AnimationRequest, AnimatorComponent, BlendTree,
    BlendTreePoint, MAX_BLEND_TREE_POINTS, MAX_MATCHING_BONES, MAX_MATCHING_CLIPS, MatchingClip,
    MotionMatching,
};
pub use asset_kind::AssetKind;
pub use audio::{
    AudioGroup, AudioGroupEffects, AudioRequest, AudioReverb, AudioRolloff, AudioSourceComponent,
    ClipParams, MAX_AUDIO_FADE, MAX_AUDIO_FILTER_HZ, MAX_AUDIO_PITCH, MAX_AUDIO_VOLUME,
    MIN_AUDIO_FILTER_HZ, VoiceId, activity_audio_requests, fade_problem, group_effects_problem,
};
pub use audio_zone::{
    AudioZoneComponent, AudioZoneRule, AudioZoneShape, MAX_AUDIO_ZONE_BURST, MAX_AUDIO_ZONE_EXTENT,
    MAX_AUDIO_ZONE_HEIGHT, MAX_AUDIO_ZONE_MARGIN, MAX_AUDIO_ZONE_RATE_PER_MINUTE,
    MAX_AUDIO_ZONE_RULES, audio_zone_problem,
};
pub use character::{
    BoneSpring, CharacterProfile, DirectionalGait, HearingComponent, LegDimensions,
    LocomotionSettings, NpcControllerComponent, PlayerCameraMode, PlayerControllerComponent,
    VisionComponent,
};
pub use decal::{DecalComponent, DecalInstance};
pub use fog::{
    FogQuality, FogQualityMode, MAX_FOG_ANISOTROPY, MAX_FOG_EXTENT, MIN_FOG_EXTENT,
    VolumetricFogComponent, volumetric_fog_problem,
};
pub use joint::{JointComponent, JointType, joint_problem};
pub use light::ShadowSettings;
pub use material_asset::{
    LitValues, MaterialAsset, MaterialAssetError, ResolvedAlpha, ResolvedMaterialAsset,
    TEXTURE_SCALE_RANGE,
};
pub use mix_asset::{
    MAX_MIX_SNAPSHOT_BYTES, MAX_MIX_VOLUME_DB, MIN_MIX_VOLUME_DB, MIX_SNAPSHOT_EXTENSION,
    MixGroupSnapshot, MixSnapshot,
};
pub use network::{
    MAX_INTERPOLATION_DELAY_MS, MAX_MESSAGE_DEPTH, MAX_MESSAGE_ELEMENTS, MAX_MESSAGE_STRING_BYTES,
    MAX_SEND_RATE_HZ, NetAuthority, NetEvent, NetId, NetMode, NetRequest, NetTarget,
    NetworkIdentityComponent, NetworkTransformComponent, PeerId, SERVER_PEER_ID, scene_net_id,
};
pub use particles::{
    MAX_ADDITIVE_PARTICLE_CAPACITY, MAX_ALPHA_PARTICLE_CAPACITY, MAX_MESH_PARTICLE_CAPACITY,
    MAX_PARTICLE_CURVE_KEYS, ParticleBlendMode, ParticleBurstComponent, ParticleCollisionComponent,
    ParticleColorKeyComponent, ParticleEmitterComponent, ParticleFlipbookComponent,
    ParticleRenderMode, ParticleShapeComponent, ParticleSizeKeyComponent,
};
pub use physics_material::{CombineMode, PhysicsMaterialError, PhysicsMaterialSettings};
pub use ribbon::{
    MAX_TRAIL_POINTS, SplineMeshComponent, TrailRendererComponent, TrailSource,
    spline_mesh_problem, trail_problem,
};
pub use shader_asset::{
    MAX_NUMERIC_SHADER_PROPERTIES, MAX_TEXTURE_SHADER_PROPERTIES, ShaderAsset, ShaderAssetError,
    ShaderColorSpace, ShaderLighting, ShaderProperty, ShaderPropertyDefault, ShaderPropertyKind,
    ShaderPropertyLayout, ShaderSchema, TextureFallback,
};
pub use sound_asset::{
    MAX_SOUND_CURVE_POINTS, MAX_SOUND_EVENT_DEPTH, MAX_SOUND_EVENT_NODES,
    MAX_SOUND_EVENT_PARAMETERS, SOUND_EVENT_EXTENSION, SoundClipNode, SoundCurve, SoundEvent,
    SoundEventCatalog, SoundLayerNode, SoundModifiers, SoundNode, SoundParameter, SoundRandomNode,
    SoundSwitchCase, SoundSwitchNode, evaluate_curve,
};
pub use spline::{
    MAX_SPLINE_POINTS, SplineComponent, SplineError, SplineKind, SplinePoint, SplineSample,
    SplineSample64, SplineSection, catmull_rom_segment, segment_point, spline_problem,
};
pub use terrain::{TerrainComponent, TerrainInstance};
pub use trail::{TrailCommand, TrailPoint, TrailState, trail_alpha};
pub use ui_canvas::UiCanvasComponent;
pub use view::{ViewEye, WorldCamera, matrix_in_view};

pub use engine_core::position::{ViewOrigin, WorldPoint, WorldPosition};

pub use camera_settings::{
    AntiAliasing, CameraColorSettings, CameraRenderSettings, CameraSettings, CameraSettingsError,
    ProjectionSettings, Tonemapper,
};
pub use color_lut::{CubeLut, CubeLutError, MAX_CUBE_LUT_SIZE, MIN_CUBE_LUT_SIZE};
pub use document::{
    CameraComponent, CameraCursor, CcdMode, CharacterControllerComponent, ColliderComponent,
    ColliderShape, DirectionalLightComponent, EnvironmentComponent, HeavyScript, LAYER_COUNT,
    LOD_HYSTERESIS, LiteScript, LodGroup, LodLevel, LodMode, MAX_LOD_LEVELS,
    MAX_SCREEN_SHADER_PARAMS, MAX_SCREEN_SHADERS, MaterialAlphaMode, MaterialOverride,
    MeshRenderer, ParamValue, PointLightComponent, ProceduralSkyComponent, RigidBodyComponent,
    RigidBodyKind, SceneAsset, SceneDocument, SceneError, SceneObject, SceneTransform,
    ScreenShaderRef, ScreenShaderStage, SpotLightComponent,
};
pub use params::{ComponentKind, ParamKind, ParamSchema, ParamSpec};
pub use position::{PRECISION_TOLERANCE_M, ScenePosition};
pub use post_process::{
    AmbientOcclusionQuality, AmbientOcclusionSettings, BloomSettings, ChromaticAberrationSettings,
    ColorGradingSettings, DepthOfFieldSettings, ExposureMode, ExposureSettings, FilmGrainSettings,
    MotionBlurSettings, PostProcessError, PostProcessSettings, SsrSettings, TonemappingSettings,
    VignetteSettings, resolve_post_process,
};
pub use prefab::{
    Expansion, HeavyParamsOverride, LiteParamsOverride, MeshRendererOverride, ObjectOrigin,
    PrefabInstance, PrefabOverride, PrefabTemplate, TransformOverride, apply_override, expand,
    expand_without_overrides, precision_warnings,
};
pub use projector::{
    ProjectorComponent, ProjectorShape, ProjectorSourceKind, ProjectorState, VIDEO_EXTENSIONS,
    is_video_path,
};
pub use world::{
    EnvironmentState, FogVolumeInstance, LOD_REFERENCE_FOV, LightState, LocalLightState, LocalPose,
    LocalTransform, LodSelector, LodSphere, MAX_GENERATION, MAX_LIVE_OBJECTS, MeshInstance,
    ObjectEdit, ObjectHandle, ParticleEmitterInstance, ParticleMeshInstance, SceneFrame,
    SceneReplacement, SceneWarning, SpawnOptions, World, WorldObject, quat_from_yxz_degrees,
    yxz_degrees_from_quat,
};
