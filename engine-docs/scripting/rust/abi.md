# ABI records and constants

These names live in rve_sdk::abi. RveScriptTime is also re-exported at the crate root. Prefer typed input and component methods. Treat pointer fields as borrowed only during the callback. Numeric tags identify the corresponding variants or operations.

## Reference

### RVE_SCRIPT_ABI_MIN_VERSION

Oldest script ABI version accepted by the host.

```rust
pub const RVE_SCRIPT_ABI_MIN_VERSION: u32 = 3;
```

### RVE_SCRIPT_ABI_VERSION

Stable script ABI version. Any incompatible ABI layout change requires a version increase.  Version 8 appends cursor callbacks after the v7 audio tail. Version 9 appends spawn, destroy, object-state and prefab callbacks after the v8 cursor tail. Version 10 appends animation callbacks after the v9 prefab tail. Version 11 appends gamepad state and rumble callbacks after the v10 animation tail. Version 12 appends post-process callbacks after the v11 gamepad tail. Version 13 appends network callbacks after the v12 post-process tail and net_event after the v6 collision callback. Version 14 appends screen shader callbacks after the v13 network tail. Version 15 adds typed parameter kinds and the argument string; historical reference and UI branches used distinct parameter and descriptor layouts at this version. Version 16 appends UI callbacks after the screen shader tail and ui_event after the v15 descriptor. Version 17 appends hierarchy and activity callbacks after the UI tail and lifecycle callbacks after ui_event in the descriptor. Version 18 appends physics callbacks after the hierarchy tail and adds trigger-stay events. Version 19 appends scene component callbacks after the physics tail. Version 20 appends clock and timer callbacks to the host and script callbacks to the descriptor. Version 21 appends transactional save callbacks after the v20 host tail. Version 22 appends script-reference and scene callbacks after the v21 host tail, and the nullable `set_property` callback after the v20 descriptor tail. Version 23 appends the nullable application-quit callback after the v22 host tail. Version 24 appends window and file dialog callbacks after the v23 quit callback. Version 25 appends the nullable `interrupt` flag after the v24 file dialog callbacks. Version 26 appends audio fade, group effect and streaming callbacks after the v25 interrupt flag. Version 27 appends the UI language callbacks after the v26 audio tail. Version 28 appends the nullable animation-marker callback after the v22 descriptor tail. Version 29 appends sound-event parameter and mix callbacks after the v27 host tail. Version 30 appends spatializer and acoustic group callbacks after the v29 audio tail. Version 31 appends per-instance Lit wetness without changing the mesh factors' C layout. Version 32 appends per-instance Lit ripple strength after the v31 wetness callback. Version 33 appends gamepad device, light, trigger and preset callbacks after the v32 ripple callback and adds the `Touchpad` gamepad button.

```rust
pub const RVE_SCRIPT_ABI_VERSION: u32 = 33;
```

### RVE_PROPERTY_PHASE_VALIDATE

Validate an external property write before any `Script::set_property` hook runs.

```rust
pub const RVE_PROPERTY_PHASE_VALIDATE: u32 = 0;
```

### RVE_PROPERTY_PHASE_COMMIT

Commit a previously validated external property write.

```rust
pub const RVE_PROPERTY_PHASE_COMMIT: u32 = 1;
```

### RVE_COMPONENT_NAMES

Component names accepted by RveHost::object_has_component, in the order used by components() on the guest side.

```rust
pub const RVE_COMPONENT_NAMES: [&str; 20] = [
    "transform",
    "camera",
    "mesh_renderer",
    "lod_group",
    "directional_light",
    "point_light",
    "spot_light",
    "environment",
    "collider",
    "rigid_body",
    "character_controller",
    "audio_source",
    "animator",
    "particle_emitter",
    "network_identity",
    "network_transform",
    "ui_canvas",
    "audio_zone",
    "acoustic_shape",
    "acoustic_probes",
];
```

### RVE_ANTI_ALIASING_FXAA

Camera anti-aliasing code for `RveCameraSettings::anti_aliasing`.

```rust
pub const RVE_ANTI_ALIASING_FXAA: u32 = 0;
```

### RVE_ANTI_ALIASING_NONE

Camera anti-aliasing code for `RveCameraSettings::anti_aliasing`.

```rust
pub const RVE_ANTI_ALIASING_NONE: u32 = 1;
```

### RVE_ANTI_ALIASING_TAA

Camera anti-aliasing code for `RveCameraSettings::anti_aliasing`.

```rust
pub const RVE_ANTI_ALIASING_TAA: u32 = 2;
```

### RVE_ANTI_ALIASING_FSR

Camera anti-aliasing code for `RveCameraSettings::anti_aliasing`.

```rust
pub const RVE_ANTI_ALIASING_FSR: u32 = 3;
```

### RVE_ANTI_ALIASING_DLSS

Camera anti-aliasing code for `RveCameraSettings::anti_aliasing`.

```rust
pub const RVE_ANTI_ALIASING_DLSS: u32 = 4;
```

### RVE_TONEMAPPER_ACES

Camera tonemapper code for `RveCameraSettings::tonemapper`.

```rust
pub const RVE_TONEMAPPER_ACES: u32 = 0;
```

### RVE_TONEMAPPER_NEUTRAL

Camera tonemapper code for `RveCameraSettings::tonemapper`.

```rust
pub const RVE_TONEMAPPER_NEUTRAL: u32 = 1;
```

### RVE_TONEMAPPER_NONE

Camera tonemapper code for `RveCameraSettings::tonemapper`.

```rust
pub const RVE_TONEMAPPER_NONE: u32 = 2;
```

### RVE_FILE_DIALOG_OPEN_FILE

File dialog kind for `RveFileDialog::kind`: pick one existing file.

```rust
pub const RVE_FILE_DIALOG_OPEN_FILE: u32 = 0;
```

### RVE_FILE_DIALOG_OPEN_FILES

File dialog kind for `RveFileDialog::kind`: pick several existing files.

```rust
pub const RVE_FILE_DIALOG_OPEN_FILES: u32 = 1;
```

### RVE_FILE_DIALOG_SAVE_FILE

File dialog kind for `RveFileDialog::kind`: choose a path to save a file.

```rust
pub const RVE_FILE_DIALOG_SAVE_FILE: u32 = 2;
```

### RVE_FILE_DIALOG_PICK_FOLDER

File dialog kind for `RveFileDialog::kind`: pick a folder.

```rust
pub const RVE_FILE_DIALOG_PICK_FOLDER: u32 = 3;
```

### RVE_INPUT_DOWN

Input state bit: the key or button is currently held.

```rust
pub const RVE_INPUT_DOWN: u32 = 1;
```

### RVE_INPUT_PRESSED

Input state bit: the key or button became held in this frame.

```rust
pub const RVE_INPUT_PRESSED: u32 = 2;
```

### RVE_INPUT_RELEASED

Input state bit: the key or button became released in this frame.

```rust
pub const RVE_INPUT_RELEASED: u32 = 4;
```

### RVE_ACTION_BUTTON

Input action kind code for button actions.

```rust
pub const RVE_ACTION_BUTTON: u32 = 0;
```

### RVE_ACTION_AXIS

Input action kind code for scalar axis actions.

```rust
pub const RVE_ACTION_AXIS: u32 = 1;
```

### RVE_ACTION_VECTOR2

Input action kind code for two-dimensional vector actions.

```rust
pub const RVE_ACTION_VECTOR2: u32 = 2;
```

### RVE_INPUT_MAX_BINDINGS

Maximum number of physical inputs in one binding slot.

```rust
pub const RVE_INPUT_MAX_BINDINGS: usize = 16;
```

### RVE_GAMEPAD_SLOTS

Number of gamepad slots, numbered 1..=4 in script names and 0 for the aggregate.

```rust
pub const RVE_GAMEPAD_SLOTS: usize = 4;
```

### RVE_VALUE_BOOL

Value tag for a boolean.

```rust
pub const RVE_VALUE_BOOL: u32 = 0;
```

### RVE_VALUE_INT

Value tag for a signed 64-bit integer.

```rust
pub const RVE_VALUE_INT: u32 = 1;
```

### RVE_VALUE_FLOAT

Value tag for a 64-bit floating-point number.

```rust
pub const RVE_VALUE_FLOAT: u32 = 2;
```

### RVE_VALUE_STR

Value tag for a borrowed UTF-8 string.

```rust
pub const RVE_VALUE_STR: u32 = 3;
```

### RVE_VALUE_ARRAY

Value tag for a borrowed array of values.

```rust
pub const RVE_VALUE_ARRAY: u32 = 4;
```

### RVE_VALUE_OBJECT

Value tag for a world object handle.

```rust
pub const RVE_VALUE_OBJECT: u32 = 5;
```

### RVE_VALUE_ASSET

Value tag for a borrowed asset path string.

```rust
pub const RVE_VALUE_ASSET: u32 = 6;
```

### RVE_LOG_INFO

Informational log severity.

```rust
pub const RVE_LOG_INFO: u32 = 0;
```

### RVE_LOG_WARN

Warning log severity.

```rust
pub const RVE_LOG_WARN: u32 = 1;
```

### RVE_LOG_ERROR

Error log severity.

```rust
pub const RVE_LOG_ERROR: u32 = 2;
```

### RVE_SAVE_MIGRATION_ABI_VERSION

Layout version of `RveSaveMigration`. It is independent of `RVE_SCRIPT_ABI_VERSION`: the save migration entry point is a separate optional export and does not change `RveHost`.

```rust
pub const RVE_SAVE_MIGRATION_ABI_VERSION: u32 = 1;
```

### RveTime

Time snapshot supplied to a guest callback.

```rust
pub struct RveTime {
    /// Elapsed scene time in seconds.
    pub elapsed: f64,
    /// Current frame number.
    pub frame: u64,
}
```

### RveScriptTime

Full scaled and unscaled clock snapshot supplied by ABI v20.

```rust
pub struct RveScriptTime {
    pub dt: f32,
    pub unscaled_dt: f32,
    pub elapsed: f64,
    pub unscaled_elapsed: f64,
    pub fixed_dt: f32,
    pub scale: f32,
    pub frame: u64,
}
```

### RveTransform

Local transform in position, Euler rotation degrees, and scale order.

```rust
pub struct RveTransform {
    /// Local position.
    pub position: [f32; 3],
    /// Local Euler rotation in degrees.
    pub rotation_deg: [f32; 3],
    /// Local scale.
    pub scale: [f32; 3],
}
```

### RveCameraSettings

Complete projection, render, and color settings for one scene camera.  Enum values use the stable `RVE_ANTI_ALIASING_*` and `RVE_TONEMAPPER_*` codes.

```rust
pub struct RveCameraSettings {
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
    /// Stable anti-aliasing code.
    pub anti_aliasing: u32,
    /// Stable tonemapper code.
    pub tonemapper: u32,
}
```

### RVE_EXPOSURE_MODE_MANUAL

Exposure source code for `RvePostProcessSettings::exposure_mode`.

```rust
pub const RVE_EXPOSURE_MODE_MANUAL: u32 = 0;
```

### RVE_EXPOSURE_MODE_AUTO

Exposure source code for `RvePostProcessSettings::exposure_mode`.

```rust
pub const RVE_EXPOSURE_MODE_AUTO: u32 = 1;
```

### RVE_AO_QUALITY_LOW

Ambient occlusion quality code for `RvePostProcessSettings::ao_quality`.

```rust
pub const RVE_AO_QUALITY_LOW: u32 = 0;
```

### RVE_AO_QUALITY_MEDIUM

Ambient occlusion quality code for `RvePostProcessSettings::ao_quality`.

```rust
pub const RVE_AO_QUALITY_MEDIUM: u32 = 1;
```

### RVE_AO_QUALITY_HIGH

Ambient occlusion quality code for `RvePostProcessSettings::ao_quality`.

```rust
pub const RVE_AO_QUALITY_HIGH: u32 = 2;
```

### RvePostProcessSettings

Complete post-process settings of one camera, flattened for the C ABI.  Boolean fields use `0` and `1`. Enum fields use the stable `RVE_*` codes above and `RVE_TONEMAPPER_*`. Appended in ABI v12; `RveCameraSettings` keeps its v2 layout.

```rust
pub struct RvePostProcessSettings {
    pub exposure_enabled: u32,
    pub exposure_mode: u32,
    pub exposure_ev: f32,
    pub exposure_min_ev: f32,
    pub exposure_max_ev: f32,
    pub exposure_speed_up: f32,
    pub exposure_speed_down: f32,
    pub exposure_low_percent: f32,
    pub exposure_high_percent: f32,
    pub tonemapping_enabled: u32,
    pub tonemapper: u32,
    pub bloom_enabled: u32,
    pub bloom_intensity: f32,
    pub bloom_threshold: f32,
    pub bloom_knee: f32,
    pub bloom_scatter: f32,
    pub bloom_tint: [f32; 3],
    pub ao_enabled: u32,
    pub ao_radius: f32,
    pub ao_intensity: f32,
    pub ao_falloff: f32,
    pub ao_quality: u32,
    pub grading_enabled: u32,
    pub grading_temperature: f32,
    pub grading_tint: f32,
    pub grading_contrast: f32,
    pub grading_saturation: f32,
    pub grading_lift: [f32; 3],
    pub grading_gamma: [f32; 3],
    pub grading_gain: [f32; 3],
    pub vignette_enabled: u32,
    pub vignette_intensity: f32,
    pub vignette_smoothness: f32,
    pub vignette_roundness: f32,
    pub vignette_color: [f32; 3],
    pub aberration_enabled: u32,
    pub aberration_intensity: f32,
    pub grain_enabled: u32,
    pub grain_intensity: f32,
    pub grain_response: f32,
    pub dof_enabled: u32,
    pub dof_focus_distance: f32,
    pub dof_aperture: f32,
    pub dof_focal_length_mm: f32,
    pub dof_max_blur_px: f32,
    pub motion_enabled: u32,
    pub motion_shutter_angle_deg: f32,
    pub motion_samples: u32,
    pub motion_max_blur_px: f32,
}
```

### RveScreenShaderState

State of one camera screen shader slot: `enabled` is 0 or 1; `params` are `rve_param(0..16)`. Path and stage are fixed by the scene; appended in ABI v14.

```rust
pub struct RveScreenShaderState {
    pub enabled: u32,
    pub params: [f32; 16],
}
```

### RveCursorState

Cursor state copied to a guest-provided output slot. Appended in ABI v8.

```rust
pub struct RveCursorState {
    pub visible: bool,
    pub locked: bool,
}
```

### RVE_COLLISION_ENTER

```rust
pub const RVE_COLLISION_ENTER: u32 = 0;
```

### RVE_COLLISION_EXIT

```rust
pub const RVE_COLLISION_EXIT: u32 = 1;
```

### RVE_TRIGGER_ENTER

```rust
pub const RVE_TRIGGER_ENTER: u32 = 2;
```

### RVE_TRIGGER_EXIT

```rust
pub const RVE_TRIGGER_EXIT: u32 = 3;
```

### RVE_TRIGGER_STAY


```rust
pub const RVE_TRIGGER_STAY: u32 = 4;
```

### RveRaycastHit

```rust
pub struct RveRaycastHit {
    pub object: u64,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}
```

### RveCharacterMoveResult

```rust
pub struct RveCharacterMoveResult {
    pub translation: [f32; 3],
    pub grounded: bool,
    pub collided: bool,
}
```

### RVE_COLLIDER_BOX

Collider shape codes for `RveColliderValue::shape`. Appended in ABI v18.

```rust
pub const RVE_COLLIDER_BOX: u32 = 0;
```

### RVE_COLLIDER_SPHERE

Collider shape code; see `RVE_COLLIDER_BOX`.

```rust
pub const RVE_COLLIDER_SPHERE: u32 = 1;
```

### RVE_COLLIDER_CAPSULE

Collider shape code; see `RVE_COLLIDER_BOX`. Mesh shapes are read-only from scripts.

```rust
pub const RVE_COLLIDER_CAPSULE: u32 = 2;
```

### RVE_COLLIDER_CONVEX_MESH

Collider shape code for a convex mesh; read-only, see `RVE_COLLIDER_BOX`.

```rust
pub const RVE_COLLIDER_CONVEX_MESH: u32 = 3;
```

### RVE_COLLIDER_TRIANGLE_MESH

Collider shape code for a triangle mesh; read-only, see `RVE_COLLIDER_BOX`.

```rust
pub const RVE_COLLIDER_TRIANGLE_MESH: u32 = 4;
```

### RVE_BODY_STATIC

Body kind codes for `RveRigidBodyValue::kind`. Appended in ABI v18.

```rust
pub const RVE_BODY_STATIC: u32 = 0;
```

### RVE_BODY_KINEMATIC

Body kind code; see `RVE_BODY_STATIC`.

```rust
pub const RVE_BODY_KINEMATIC: u32 = 1;
```

### RVE_BODY_DYNAMIC

Body kind code; see `RVE_BODY_STATIC`.

```rust
pub const RVE_BODY_DYNAMIC: u32 = 2;
```

### RveColliderValue

Collider component values. `size` is the full box extent; `radius` and `height` apply to spheres and capsules. Appended in ABI v18.

```rust
pub struct RveColliderValue {
    pub shape: u32,
    pub trigger: bool,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub offset: [f32; 3],
}
```

### RveRigidBodyValue

Rigid body component values. Appended in ABI v18.

```rust
pub struct RveRigidBodyValue {
    pub kind: u32,
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}
```

### RveControllerValue

Character controller component values. Appended in ABI v18.

```rust
pub struct RveControllerValue {
    pub radius: f32,
    pub height: f32,
    pub step_height: f32,
    pub max_slope_deg: f32,
    pub snap_distance: f32,
    pub skin: f32,
    pub push_strength: f32,
    pub jump_height: f32,
    pub gravity_scale: f32,
    pub use_gravity: bool,
}
```

### RVE_QUERY_SPHERE

Query shape codes for `RveQueryShape::kind`: sphere, box or capsule. Appended in ABI v18.

```rust
pub const RVE_QUERY_SPHERE: u32 = 0;
```

### RVE_QUERY_BOX

Query shape code; see `RVE_QUERY_SPHERE`.

```rust
pub const RVE_QUERY_BOX: u32 = 1;
```

### RVE_QUERY_CAPSULE

Query shape code; see `RVE_QUERY_SPHERE`.

```rust
pub const RVE_QUERY_CAPSULE: u32 = 2;
```

### RveQueryShape

Convex query shape for overlap and cast callbacks. `size` is the full box extent. Appended in ABI v17.

```rust
pub struct RveQueryShape {
    pub kind: u32,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
}
```

### RveQueryOptions

Overlap and cast options. `ignore` points at `ignore_count` object handles and may be null when the count is zero. Appended in ABI v18.

```rust
pub struct RveQueryOptions {
    pub layer_mask: u32,
    pub include_triggers: bool,
    pub ignore: *const u64,
    pub ignore_count: usize,
}
```

### RveCollisionEvent

```rust
pub struct RveCollisionEvent {
    pub kind: u32,
    pub other: u64,
    pub point: [f32; 3],
    /// Contact normal points from this script object's collider toward `other`.
    pub normal: [f32; 3],
}
```

### RVE_AUDIO_GROUP_MASTER

Audio group code for `RveAudioParams::group` and `audio_set_group_volume`. Appended in ABI v7.

```rust
pub const RVE_AUDIO_GROUP_MASTER: u32 = 0;
```

### RVE_AUDIO_GROUP_MUSIC

Audio group code; see `RVE_AUDIO_GROUP_MASTER`.

```rust
pub const RVE_AUDIO_GROUP_MUSIC: u32 = 1;
```

### RVE_AUDIO_GROUP_EFFECTS

Audio group code; see `RVE_AUDIO_GROUP_MASTER`.

```rust
pub const RVE_AUDIO_GROUP_EFFECTS: u32 = 2;
```

### RVE_AUDIO_GROUP_AMBIENT

Audio group code; see `RVE_AUDIO_GROUP_MASTER`.

```rust
pub const RVE_AUDIO_GROUP_AMBIENT: u32 = 3;
```

### RVE_SPATIALIZER_HRTF

Spatializer code for `audio_set_spatializer` / `audio_get_spatializer` (ABI v30): HRTF.

```rust
pub const RVE_SPATIALIZER_HRTF: u32 = 0;
```

### RVE_SPATIALIZER_PANNING

Spatializer code (ABI v30): speaker panning.

```rust
pub const RVE_SPATIALIZER_PANNING: u32 = 1;
```

### RVE_ACOUSTIC_GROUP_AUTO

Acoustic group mode code (ABI v30): detail inside the group's bounds, otherwise proxy.

```rust
pub const RVE_ACOUSTIC_GROUP_AUTO: u32 = 0;
```

### RVE_ACOUSTIC_GROUP_DETAIL

Acoustic group mode code (ABI v30): detail shapes only.

```rust
pub const RVE_ACOUSTIC_GROUP_DETAIL: u32 = 1;
```

### RVE_ACOUSTIC_GROUP_PROXY

Acoustic group mode code (ABI v30): proxy shapes only.

```rust
pub const RVE_ACOUSTIC_GROUP_PROXY: u32 = 2;
```

### RVE_ACOUSTIC_GROUP_OFF

Acoustic group mode code (ABI v30): no shapes of the group are simulated.

```rust
pub const RVE_ACOUSTIC_GROUP_OFF: u32 = 3;
```

### RveAudioParams

Clip parameters for `audio_play_clip`. Appended in ABI v7.

```rust
pub struct RveAudioParams {
    /// One of the `RVE_AUDIO_GROUP_*` codes; `master` is rejected for clips.
    pub group: u32,
    pub volume: f32,
    pub looping: bool,
    /// When false, `position` is ignored and the clip plays without a spatial emitter.
    pub has_position: bool,
    pub position: [f32; 3],
}
```

### RVE_OBJECT_DEAD

Object state code: the handle is dead, or it never named a live or pending object. Returned by `RveHost::object_state`. Appended in ABI v9.

```rust
pub const RVE_OBJECT_DEAD: u32 = 0;
```

### RVE_OBJECT_PENDING

Object state code: the object was spawned in this phase and is not in the world yet.

```rust
pub const RVE_OBJECT_PENDING: u32 = 1;
```

### RVE_OBJECT_ALIVE

Object state code: the object is in the world.

```rust
pub const RVE_OBJECT_ALIVE: u32 = 2;
```

### RVE_PREFAB_UNKNOWN

Prefab state code: the path is not in the project prefab list. Returned by `RveHost::prefab_state`. Appended in ABI v9.

```rust
pub const RVE_PREFAB_UNKNOWN: u32 = 0;
```

### RVE_PREFAB_RESIDENT

Prefab state code: a scene fast prefab, always resident.

```rust
pub const RVE_PREFAB_RESIDENT: u32 = 1;
```

### RVE_PREFAB_UNLOADED

Prefab state code: a heavy prefab that is not in memory.

```rust
pub const RVE_PREFAB_UNLOADED: u32 = 2;
```

### RVE_PREFAB_LOADING

Prefab state code: a heavy prefab whose load is in progress.

```rust
pub const RVE_PREFAB_LOADING: u32 = 3;
```

### RVE_PREFAB_LOADED

Prefab state code: a heavy prefab in memory.

```rust
pub const RVE_PREFAB_LOADED: u32 = 4;
```

### RVE_PREFAB_UNLOADING

Prefab state code: a heavy prefab whose unload is in progress.

```rust
pub const RVE_PREFAB_UNLOADING: u32 = 5;
```

### RVE_PREFAB_FAILED

Prefab state code: a heavy prefab whose load failed.

```rust
pub const RVE_PREFAB_FAILED: u32 = 6;
```

### RVE_SPAWN_HAS_POSITION

`RveSpawnOptions::flags` bit: `position` is set.

```rust
pub const RVE_SPAWN_HAS_POSITION: u32 = 1 << 0;
```

### RVE_SPAWN_HAS_ROTATION

`RveSpawnOptions::flags` bit: `rotation_deg` is set.

```rust
pub const RVE_SPAWN_HAS_ROTATION: u32 = 1 << 1;
```

### RVE_SPAWN_HAS_SCALE

`RveSpawnOptions::flags` bit: `scale` is set.

```rust
pub const RVE_SPAWN_HAS_SCALE: u32 = 1 << 2;
```

### RVE_SPAWN_HAS_VELOCITY

`RveSpawnOptions::flags` bit: `velocity` is set; it applies only to a dynamic root.

```rust
pub const RVE_SPAWN_HAS_VELOCITY: u32 = 1 << 3;
```

### RVE_SPAWN_HAS_PARENT

`RveSpawnOptions::flags` bit: `parent` is set.

```rust
pub const RVE_SPAWN_HAS_PARENT: u32 = 1 << 4;
```

### RVE_SPAWN_HAS_NAME

`RveSpawnOptions::flags` bit: `name` is set.

```rust
pub const RVE_SPAWN_HAS_NAME: u32 = 1 << 5;
```

### RVE_SPAWN_HAS_ID

`RveSpawnOptions::flags` bit: `id` is set.

```rust
pub const RVE_SPAWN_HAS_ID: u32 = 1 << 6;
```

### RVE_SPAWN_KNOWN_FLAGS

Every known `RveSpawnOptions::flags` bit. The host refuses a spawn with any other bit set.

```rust
pub const RVE_SPAWN_KNOWN_FLAGS: u32 = RVE_SPAWN_HAS_ID
```

### RveSpawnOptions

Optional fields of one spawn request. Read only the fields whose presence bit is set in `flags`; the others may hold any value. Appended in ABI v9.

```rust
pub struct RveSpawnOptions {
    /// `RVE_SPAWN_HAS_*` presence bits; unknown bits are refused.
    pub flags: u32,
    /// Local position of the new root.
    pub position: [f32; 3],
    /// Local Euler rotation of the new root in degrees.
    pub rotation_deg: [f32; 3],
    /// Local scale of the new root.
    pub scale: [f32; 3],
    /// Initial linear velocity of a dynamic root.
    pub velocity: [f32; 3],
    /// Handle of an existing live object that becomes the parent.
    pub parent: u64,
    /// Name of the new root.
    pub name: RveStr,
    /// Author id of the new root, `[A-Za-z0-9_-]{1,64}`.
    pub id: RveStr,
}
```

### RvePlayAnimationParams

Playback options for `animation_play`. Appended in ABI v10.

```rust
pub struct RvePlayAnimationParams {
    /// Crossfade duration in seconds; zero switches at once.
    pub fade: f32,
    /// `-1` keeps the component's default, `0` plays once, `1` loops.
    pub looping: i32,
    /// Motion that starts when this one finishes; an empty string means none.
    pub then: RveStr,
}
```

### RveGamepadState

Gamepad snapshot copied by `RveGamepadStateFn`. Button bits use `GamepadButton` codes and axes use `GamepadAxis` codes. Appended in ABI v11.

```rust
pub struct RveGamepadState {
    /// Non-zero when the slot (or any slot, for the aggregate) has a connected gamepad.
    pub connected: u32,
    /// Button bits held now.
    pub down: u32,
    /// Button bits that became held since the previous script update.
    pub pressed: u32,
    /// Button bits that became released since the previous script update.
    pub released: u32,
    /// Analog axis values in `GamepadAxis` code order.
    pub axes: [f32; 6],
}
```

### PAD_PRESET_EXTENSION

File extension of a pad preset played by `RveGamepadPlayPresetFn`.

```rust
pub const PAD_PRESET_EXTENSION: &str = "rvepadpreset";
```

### RVE_PAD_KIND_NONE

Pad family code in `RveGamepadDevice::kind`: no pad in the slot.

```rust
pub const RVE_PAD_KIND_NONE: u32 = 0;
```

### RVE_PAD_KIND_GENERIC

Pad family code: a pad the engine drives only through its SDL mapping and capabilities.

```rust
pub const RVE_PAD_KIND_GENERIC: u32 = 1;
```

### RVE_PAD_KIND_XBOX

Pad family code: Xbox One or Xbox Series pad.

```rust
pub const RVE_PAD_KIND_XBOX: u32 = 2;
```

### RVE_PAD_KIND_DUALSENSE

Pad family code: DualSense or DualSense Edge.

```rust
pub const RVE_PAD_KIND_DUALSENSE: u32 = 3;
```

### RVE_PAD_KIND_STEAM_DECK

Pad family code: Steam Deck built-in controls.

```rust
pub const RVE_PAD_KIND_STEAM_DECK: u32 = 4;
```

### RVE_PAD_CAP_RUMBLE

Capability bit in `RveGamepadDevice::caps`: two body motors.

```rust
pub const RVE_PAD_CAP_RUMBLE: u32 = 1 << 0;
```

### RVE_PAD_CAP_TRIGGER_RUMBLE

Capability bit: motors in the triggers (Xbox impulse triggers).

```rust
pub const RVE_PAD_CAP_TRIGGER_RUMBLE: u32 = 1 << 1;
```

### RVE_PAD_CAP_LIGHT

Capability bit: RGB light (DualSense light bar).

```rust
pub const RVE_PAD_CAP_LIGHT: u32 = 1 << 2;
```

### RVE_PAD_CAP_PLAYER_LIGHTS

Capability bit: player indicator lights (the five DualSense lights under the touchpad).

```rust
pub const RVE_PAD_CAP_PLAYER_LIGHTS: u32 = 1 << 3;
```

### RVE_PAD_CAP_ADAPTIVE_TRIGGERS

Capability bit: adaptive trigger resistance (DualSense).

```rust
pub const RVE_PAD_CAP_ADAPTIVE_TRIGGERS: u32 = 1 << 4;
```

### RVE_PAD_CAP_TOUCHPAD

Capability bit: touchpad with finger positions.

```rust
pub const RVE_PAD_CAP_TOUCHPAD: u32 = 1 << 5;
```

### RVE_PAD_TOUCH_FINGERS

Number of touchpad fingers in `RveGamepadDevice::touch`.

```rust
pub const RVE_PAD_TOUCH_FINGERS: usize = 2;
```

### RVE_TRIGGER_ZONES

Number of trigger zones of an adaptive trigger, from released (0) to fully pulled (9).

```rust
pub const RVE_TRIGGER_ZONES: usize = 10;
```

### RVE_PLAYER_LIGHTS_MASK

Mask of the five player lights, left to right in bits 0..=4.

```rust
pub const RVE_PLAYER_LIGHTS_MASK: u32 = 0x1F;
```

### RVE_TRIGGER_LEFT

Trigger code: left trigger.

```rust
pub const RVE_TRIGGER_LEFT: u32 = 0;
```

### RVE_TRIGGER_RIGHT

Trigger code: right trigger.

```rust
pub const RVE_TRIGGER_RIGHT: u32 = 1;
```

### RVE_TRIGGER_EFFECT_OFF

Trigger effect mode in `RveTriggerEffect::mode`: no resistance.

```rust
pub const RVE_TRIGGER_EFFECT_OFF: u32 = 0;
```

### RVE_TRIGGER_EFFECT_FEEDBACK

Trigger effect mode: constant resistance from `start`.

```rust
pub const RVE_TRIGGER_EFFECT_FEEDBACK: u32 = 1;
```

### RVE_TRIGGER_EFFECT_WEAPON

Trigger effect mode: resistance between `start` and `end` that gives way past `end`.

```rust
pub const RVE_TRIGGER_EFFECT_WEAPON: u32 = 2;
```

### RVE_TRIGGER_EFFECT_VIBRATION

Trigger effect mode: vibration from `start` with `strength` and `frequency`.

```rust
pub const RVE_TRIGGER_EFFECT_VIBRATION: u32 = 3;
```

### RVE_TRIGGER_EFFECT_ZONES

Trigger effect mode: one force per zone in `zones`.

```rust
pub const RVE_TRIGGER_EFFECT_ZONES: u32 = 4;
```

### RveGamepadTouch

One touchpad finger. `x` grows to the right and `y` downwards, both in [0, 1]. Appended in ABI v33.

```rust
pub struct RveGamepadTouch {
    /// Non-zero while the finger touches the pad.
    pub down: u32,
    pub x: f32,
    pub y: f32,
}
```

### RveGamepadDevice

Kind, capabilities and touchpad of one slot, copied by `RveGamepadDeviceFn`. Appended in ABI v33.

```rust
pub struct RveGamepadDevice {
    /// `RVE_PAD_KIND_*` code.
    pub kind: u32,
    /// `RVE_PAD_CAP_*` bits.
    pub caps: u32,
    pub touch: [RveGamepadTouch; RVE_PAD_TOUCH_FINGERS],
}
```

### RveTriggerEffect

Adaptive trigger effect passed to `RveGamepadSetTriggerEffectFn`. Zones count trigger travel 0..=9; `strength` is 1..=8; `frequency` is in Hz (1..=255); `zones` holds 0..=8 per zone. Fields a mode does not use are ignored and out-of-range values are clamped. Appended in ABI v33.

```rust
pub struct RveTriggerEffect {
    /// `RVE_TRIGGER_EFFECT_*` code.
    pub mode: u32,
    pub start: u32,
    pub end: u32,
    pub strength: u32,
    pub frequency: u32,
    pub zones: [u8; RVE_TRIGGER_ZONES],
}
```

### RVE_PAD_CAP_NAMES

Stable names of the `RVE_PAD_CAP_*` bits, used by Lua and pad presets.

```rust
pub const RVE_PAD_CAP_NAMES: [(&str, u32); 6] = [
    ("Rumble", RVE_PAD_CAP_RUMBLE),
    ("TriggerRumble", RVE_PAD_CAP_TRIGGER_RUMBLE),
    ("Light", RVE_PAD_CAP_LIGHT),
    ("PlayerLights", RVE_PAD_CAP_PLAYER_LIGHTS),
    ("AdaptiveTriggers", RVE_PAD_CAP_ADAPTIVE_TRIGGERS),
    ("Touchpad", RVE_PAD_CAP_TOUCHPAD),
];
```

### RVE_NET_MODE_OFFLINE

Network mode code returned by `RveHost::net_mode`: no network.

```rust
pub const RVE_NET_MODE_OFFLINE: u32 = 0;
```

### RVE_NET_MODE_HOST

Network mode code: listen server, which also has a local client.

```rust
pub const RVE_NET_MODE_HOST: u32 = 1;
```

### RVE_NET_MODE_SERVER

Network mode code: dedicated server.

```rust
pub const RVE_NET_MODE_SERVER: u32 = 2;
```

### RVE_NET_MODE_CLIENT

Network mode code: client connected to a server.

```rust
pub const RVE_NET_MODE_CLIENT: u32 = 3;
```

### RVE_NET_TARGET_SERVER

Message target code: the server.

```rust
pub const RVE_NET_TARGET_SERVER: u32 = 0;
```

### RVE_NET_TARGET_ALL

Message target code: every connected peer.

```rust
pub const RVE_NET_TARGET_ALL: u32 = 1;
```

### RVE_NET_TARGET_PEER

Message target code: the peer whose number is passed next to the code.

```rust
pub const RVE_NET_TARGET_PEER: u32 = 2;
```

### RVE_NET_OK

Network status code: the request was accepted.

```rust
pub const RVE_NET_OK: u32 = 0;
```

### RVE_NET_REJECTED

Network status code: the host refused the request in the current phase or state.

```rust
pub const RVE_NET_REJECTED: u32 = 1;
```

### RVE_NET_INVALID_INPUT

Network status code: the arguments violate the message or peer limits.

```rust
pub const RVE_NET_INVALID_INPUT: u32 = 2;
```

### RVE_NET_EVENT_MESSAGE

Net event kind: a message from a peer. Also sets `value`.

```rust
pub const RVE_NET_EVENT_MESSAGE: u32 = 0;
```

### RVE_NET_EVENT_PEER_CONNECTED

Net event kind: a peer connected.

```rust
pub const RVE_NET_EVENT_PEER_CONNECTED: u32 = 1;
```

### RVE_NET_EVENT_PEER_DISCONNECTED

Net event kind: a peer disconnected; `reason` is set.

```rust
pub const RVE_NET_EVENT_PEER_DISCONNECTED: u32 = 2;
```

### RVE_UI_OK


```rust
pub const RVE_UI_OK: u32 = 0;
```

### RVE_UI_REJECTED


```rust
pub const RVE_UI_REJECTED: u32 = 1;
```

### RVE_UI_INVALID_INPUT


```rust
pub const RVE_UI_INVALID_INPUT: u32 = 2;
```

### RVE_UI_PROP_CANVAS_VISIBLE


```rust
pub const RVE_UI_PROP_CANVAS_VISIBLE: u32 = 0;
```

### RVE_UI_PROP_CANVAS_LAYER


```rust
pub const RVE_UI_PROP_CANVAS_LAYER: u32 = 1;
```

### RVE_UI_PROP_TEXT


```rust
pub const RVE_UI_PROP_TEXT: u32 = 2;
```

### RVE_UI_PROP_VALUE


```rust
pub const RVE_UI_PROP_VALUE: u32 = 3;
```

### RVE_UI_PROP_VISIBLE

```rust
pub const RVE_UI_PROP_VISIBLE: u32 = 4;
```

### RVE_UI_PROP_INTERACTABLE

```rust
pub const RVE_UI_PROP_INTERACTABLE: u32 = 5;
```

### RVE_UI_PROP_COLOR


```rust
pub const RVE_UI_PROP_COLOR: u32 = 6;
```

### RVE_UI_VALUE_NONE


```rust
pub const RVE_UI_VALUE_NONE: u32 = 0;
```

### RVE_UI_VALUE_NUMBER

```rust
pub const RVE_UI_VALUE_NUMBER: u32 = 1;
```

### RVE_UI_VALUE_BOOL

```rust
pub const RVE_UI_VALUE_BOOL: u32 = 2;
```

### RVE_UI_VALUE_INDEX

```rust
pub const RVE_UI_VALUE_INDEX: u32 = 3;
```

### RVE_UI_VALUE_TEXT

```rust
pub const RVE_UI_VALUE_TEXT: u32 = 4;
```

### RVE_UI_VALUE_COLOR

```rust
pub const RVE_UI_VALUE_COLOR: u32 = 5;
```

### RVE_UI_VALUE_INTEGER

Integer payload for the canvas layer.

```rust
pub const RVE_UI_VALUE_INTEGER: u32 = 6;
```

### RVE_UI_EVENT_CLICK


```rust
pub const RVE_UI_EVENT_CLICK: u32 = 0;
```

### RVE_UI_EVENT_VALUE_CHANGED

```rust
pub const RVE_UI_EVENT_VALUE_CHANGED: u32 = 1;
```

### RVE_UI_EVENT_SUBMIT

```rust
pub const RVE_UI_EVENT_SUBMIT: u32 = 2;
```

### RVE_UI_EVENT_CANCEL

```rust
pub const RVE_UI_EVENT_CANCEL: u32 = 3;
```

### RVE_UI_EVENT_FOCUS

```rust
pub const RVE_UI_EVENT_FOCUS: u32 = 4;
```

### RVE_UI_EVENT_BLUR

```rust
pub const RVE_UI_EVENT_BLUR: u32 = 5;
```

### RVE_UI_EVENT_HOVER_ENTER

```rust
pub const RVE_UI_EVENT_HOVER_ENTER: u32 = 6;
```

### RVE_UI_EVENT_HOVER_EXIT

```rust
pub const RVE_UI_EVENT_HOVER_EXIT: u32 = 7;
```

### RveUiValue


```rust
pub struct RveUiValue {
    /// One of the `RVE_UI_VALUE_*` kinds.
    pub kind: u32,
    /// Boolean payload for `RVE_UI_VALUE_BOOL`.
    pub flag: bool,
    /// Number payload for `RVE_UI_VALUE_NUMBER`.
    pub number: f64,
    /// Index payload for `RVE_UI_VALUE_INDEX`, and integer payload for `RVE_UI_VALUE_INTEGER`.
    pub integer: i64,
    /// Text payload for `RVE_UI_VALUE_TEXT`.
    pub text: RveStr,
    /// Color payload for `RVE_UI_VALUE_COLOR`, as sRGB bytes.
    pub color: [u8; 4],
}
```

### RveUiRect


```rust
pub struct RveUiRect {
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    pub offset_min: [f32; 2],
    pub offset_max: [f32; 2],
}
```

### RveUiEvent


```rust
pub struct RveUiEvent {
    /// One of the `RVE_UI_EVENT_*` kinds.
    pub kind: u32,
    /// Canvas handle as returned by `ui_open`.
    pub canvas: u64,
    /// Element index in the canvas document.
    pub element: u32,
    /// Element identifier from the document.
    pub element_id: RveStr,
    /// Event value; `kind` is `RVE_UI_VALUE_NONE` when the event carries none.
    pub value: RveUiValue,
}
```

### RVE_INTERRUPTED_MESSAGE

Panic message of a guest callback abandoned through `RveHost::interrupt`.

```rust
pub const RVE_INTERRUPTED_MESSAGE: &str = "script interrupted by the host";
```

### RveAudioPlayback

Streaming and fade-in settings of an audio source or clip. Appended in ABI v26.

```rust
pub struct RveAudioPlayback {
    /// Decodes the clip in parts while it plays instead of loading it whole.
    pub stream: bool,
    /// Fade-in in seconds, `0..=MAX_AUDIO_FADE`; zero starts at full volume.
    pub fade_in: f32,
}
```

### RveAudioReverb

Reverb of an audio group bus; every field is in `0..=1`. Appended in ABI v26.

```rust
pub struct RveAudioReverb {
    pub room_size: f32,
    pub damping: f32,
    /// Share of the processed signal; the dry signal stays at full volume.
    pub wet: f32,
}
```

### RveAudioGroupEffects

Filters and reverb of an audio group bus. A zero cutoff disables its filter; other cutoffs are in `10..=22000` Hz. Appended in ABI v26.

```rust
pub struct RveAudioGroupEffects {
    pub lowpass_hz: f32,
    pub highpass_hz: f32,
    pub has_reverb: bool,
    pub reverb: RveAudioReverb,
}
```

### RveFileDialogFilter

One extension filter of `RveFileDialog`; extensions are given without a dot. Appended in ABI v24.

```rust
pub struct RveFileDialogFilter {
    pub name: RveStr,
    pub extensions: *const RveStr,
    pub extension_count: usize,
}
```

### RveFileDialog

System file dialog parameters; empty strings leave the choice to the system. Appended in ABI v24.

```rust
pub struct RveFileDialog {
    /// One of the `RVE_FILE_DIALOG_*` kinds.
    pub kind: u32,
    pub title: RveStr,
    /// Initial folder.
    pub directory: RveStr,
    /// Suggested file name.
    pub file_name: RveStr,
    pub filters: *const RveFileDialogFilter,
    pub filter_count: usize,
}
```

### RVE_LIGHT_DIRECTIONAL

Light kind code for `RveLightGetFn` and `RveLightSetFn`. Appended in ABI v19.

```rust
pub const RVE_LIGHT_DIRECTIONAL: u32 = 0;
```

### RVE_LIGHT_POINT

Light kind code; see `RVE_LIGHT_DIRECTIONAL`.

```rust
pub const RVE_LIGHT_POINT: u32 = 1;
```

### RVE_LIGHT_SPOT

Light kind code; see `RVE_LIGHT_DIRECTIONAL`.

```rust
pub const RVE_LIGHT_SPOT: u32 = 2;
```

### RVE_PARTICLE_RESTART

Particle command code for `particles_command`: restarts the emitter cycle. Appended in v19.

```rust
pub const RVE_PARTICLE_RESTART: u32 = 0;
```

### RVE_PARTICLE_BURST

Particle command code: one-shot burst of `count` particles. Appended in v19.

```rust
pub const RVE_PARTICLE_BURST: u32 = 1;
```

### RVE_MAX_PARTICLE_BURST

Largest burst accepted by `particles_command`; the host refuses larger counts.

```rust
pub const RVE_MAX_PARTICLE_BURST: u32 = 4096;
```

### RVE_AUDIO_ROLLOFF_INVERSE

Audio rolloff code for `RveAudioSourceState::rolloff`. Appended in v19.

```rust
pub const RVE_AUDIO_ROLLOFF_INVERSE: u32 = 0;
```

### RVE_AUDIO_ROLLOFF_LINEAR

Audio rolloff code; see `RVE_AUDIO_ROLLOFF_INVERSE`.

```rust
pub const RVE_AUDIO_ROLLOFF_LINEAR: u32 = 1;
```

### RveLightState

Light parameters for one light kind. Fields that a kind does not use are ignored on write and zero on read. Appended in ABI v19.

```rust
pub struct RveLightState {
    pub color: [f32; 3],
    /// Directional lights only.
    pub ambient: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    /// Spot lights only, in degrees.
    pub inner_angle_deg: f32,
    /// Spot lights only, in degrees.
    pub outer_angle_deg: f32,
    /// Directional lights only.
    pub shadow_distance: f32,
    /// Directional lights only: 1..=4.
    pub shadow_cascades: u32,
    pub shadows: bool,
    /// Whether the object's lights contribute to the frame.
    pub enabled: bool,
}
```

### RveProceduralSky

Procedural sky parameters in linear RGB. Appended in ABI v19.

```rust
pub struct RveProceduralSky {
    pub zenith_color: [f32; 3],
    pub horizon_color: [f32; 3],
    pub ground_color: [f32; 3],
    pub sun_size_deg: f32,
    pub sun_intensity: f32,
}
```

### RveEnvironmentState

Environment intensity and, for procedural environments, the sky. Appended in ABI v19. `has_sky` is false for HDR environments; `sky` is then ignored on write.

```rust
pub struct RveEnvironmentState {
    pub intensity: f32,
    pub has_sky: bool,
    pub sky: RveProceduralSky,
}
```

### RveMeshMaterialParams

Mesh material factor overrides. A `has_*` flag set to false keeps the current value. Appended in ABI v19.

```rust
pub struct RveMeshMaterialParams {
    pub has_base_color: bool,
    pub has_emissive: bool,
    pub has_metallic: bool,
    pub has_roughness: bool,
    pub base_color: [f32; 3],
    pub emissive: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
}
```

### RveAudioSourceState

Audio source settings readable and writable by scripts. The clip is set by the scene and is not part of this state. Appended in ABI v19.

```rust
pub struct RveAudioSourceState {
    /// One of the `RVE_AUDIO_GROUP_*` codes; `master` is rejected.
    pub group: u32,
    pub volume: f32,
    pub looping: bool,
    pub play_on_start: bool,
    pub spatial_blend: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    /// One of the `RVE_AUDIO_ROLLOFF_*` codes.
    pub rolloff: u32,
    pub pitch: f32,
    pub force_mono: bool,
}
```

### RveAudioPlayExParams

Options for `audio_play_clip_ex`. `follow` is an object handle, zero when unused. Appended in ABI v19; `RveAudioParams` keeps its v7 layout.

```rust
pub struct RveAudioPlayExParams {
    pub group: u32,
    pub volume: f32,
    pub looping: bool,
    pub has_position: bool,
    pub position: [f32; 3],
    pub follow: u64,
    pub spatial_blend: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub force_mono: bool,
}
```

### RveAnimationMarker

Named animation marker delivered to a guest script for one callback.

```rust
pub struct RveAnimationMarker {
    /// Marker name.
    pub marker: RveStr,
    /// Motion that crossed the marker.
    pub motion: RveStr,
    /// Clip containing the marker.
    pub clip: RveStr,
}
```

### RveNetEvent

One network event delivered to a guest instance. Text fields are empty and `value` is null when the event kind does not use them.

```rust
pub struct RveNetEvent {
    /// One of the `RVE_NET_EVENT_*` kinds.
    pub kind: u32,
    /// Sender for messages; the connected or disconnected peer otherwise.
    pub peer: u32,
    /// Message name; empty for peer events.
    pub name: RveStr,
    /// Message value; null for peer events.
    pub value: *const RveValue,
    /// Disconnect reason; empty for other kinds.
    pub reason: RveStr,
}
```

### RVE_PARAM_BOOL

Parameter kind: boolean.

```rust
pub const RVE_PARAM_BOOL: u32 = 0;
```

### RVE_PARAM_INT

Parameter kind: signed 64-bit integer.

```rust
pub const RVE_PARAM_INT: u32 = 1;
```

### RVE_PARAM_FLOAT

Parameter kind: 64-bit floating-point number.

```rust
pub const RVE_PARAM_FLOAT: u32 = 2;
```

### RVE_PARAM_STRING

Parameter kind: UTF-8 string.

```rust
pub const RVE_PARAM_STRING: u32 = 3;
```

### RVE_PARAM_VEC3

Parameter kind: array of three floating-point numbers.

```rust
pub const RVE_PARAM_VEC3: u32 = 4;
```

### RVE_PARAM_OBJECT

Parameter kind: object reference.

```rust
pub const RVE_PARAM_OBJECT: u32 = 5;
```

### RVE_PARAM_COMPONENT

Parameter kind: component-constrained object reference.

```rust
pub const RVE_PARAM_COMPONENT: u32 = 6;
```

### RVE_PARAM_ASSET

Parameter kind: asset path with optional extension constraint.

```rust
pub const RVE_PARAM_ASSET: u32 = 7;
```

### RVE_PARAM_ENUM

Parameter kind: string from a fixed set of values.

```rust
pub const RVE_PARAM_ENUM: u32 = 8;
```

### RVE_PARAM_COLOR

Parameter kind: RGB color in `[0, 1]`.

```rust
pub const RVE_PARAM_COLOR: u32 = 9;
```

### RVE_PARAM_ARRAY

Parameter kind: array of values described recursively by `argument`.

```rust
pub const RVE_PARAM_ARRAY: u32 = 10;
```

### RVE_PARAM_HAS_MIN

`RveParamDesc::flags` bit: `min` is set.

```rust
pub const RVE_PARAM_HAS_MIN: u32 = 1;
```

### RVE_PARAM_HAS_MAX

`RveParamDesc::flags` bit: `max` is set.

```rust
pub const RVE_PARAM_HAS_MAX: u32 = 2;
```

### RveAudioEventParam

One initial or live sound-event parameter. Appended in ABI v29.

```rust
pub struct RveAudioEventParam {
    /// UTF-8 parameter name, valid for the duration of the callback.
    pub name: RveStr,
    pub value: f32,
}
```

### RveValue::into_owned

Copies a borrowed ABI value into guest-owned memory.  **Safety** All nonempty strings and arrays reachable from this value must point to initialized, readable storage for the duration of this call. The `tag` must select the active union field.

```rust
pub unsafe fn into_owned(self) -> Result<Value, ValueError>;
```

### RveParams::into_owned

Copies a borrowed ABI parameter table into guest-owned memory.  **Safety** If `len` is nonzero, `entries` must point to `len` initialized entries. Every key and value must satisfy the pointer contract of `RveValue::into_owned`. Duplicate keys are rejected.

```rust
pub unsafe fn into_owned(self) -> Result<Params, ValueError>;
```

### RveHeader

ABI header read before the host inspects any module table fields.

```rust
pub struct RveHeader {
    /// ABI version expected by the host.
    pub abi_version: u32,
    /// Size of this header in bytes.
    pub header_size: u32,
}
```

### RveStr

A borrowed UTF-8 byte sequence. The pointed-to bytes must remain valid for the call.

```rust
pub struct RveStr {
    /// Pointer to the first UTF-8 byte, or null when `len` is zero.
    pub ptr: *const u8,
    /// Number of UTF-8 bytes.
    pub len: usize,
}
```

### RveStr::empty

Creates an empty borrowed string.

```rust
pub const fn empty() -> Self;
```

### RveStr::from_static

Borrows a process-lifetime string.

```rust
pub const fn from_static(value: &'static str) -> Self;
```

### RveStr::from_str_ref

Borrows a UTF-8 string for the duration of an ABI call.

```rust
pub fn from_str_ref(value: &str) -> Self;
```

### RveStr::to_str

Reads the borrowed bytes as UTF-8.  **Safety** For nonzero `len`, `ptr` must be readable for `len` bytes for the returned lifetime.

```rust
pub unsafe fn to_str<'a>(self) -> Result<&'a str, std::str::Utf8Error>;
```

### RveArray

Borrowed array payload for `RveValue`.

```rust
pub struct RveArray {
    /// Pointer to the first element, or null when `len` is zero.
    pub ptr: *const RveValue,
    /// Number of elements.
    pub len: usize,
}
```

### RveValueData

The payload union used by `RveValue`. Read only the field selected by `tag`.

```rust
pub union RveValueData {
    /// Boolean payload selected by [`RVE_VALUE_BOOL`].
    pub boolean: bool,
    /// Integer payload selected by [`RVE_VALUE_INT`].
    pub integer: i64,
    /// Floating-point payload selected by [`RVE_VALUE_FLOAT`].
    pub float: f64,
    /// String payload selected by [`RVE_VALUE_STR`].
    pub string: RveStr,
    /// Array payload selected by [`RVE_VALUE_ARRAY`].
    pub array: RveArray,
    /// Object handle payload selected by [`RVE_VALUE_OBJECT`].
    pub object: u64,
}
```

### RveValue

A tagged value crossing the script ABI.

```rust
pub struct RveValue {
    /// One of the `RVE_VALUE_*` tags.
    pub tag: u32,
    /// Payload whose active field is selected by `tag`.
    pub data: RveValueData,
}
```

### RveValue::boolean

Creates a boolean value.

```rust
pub const fn boolean(value: bool) -> Self;
```

### RveValue::integer

Creates a signed integer value.

```rust
pub const fn integer(value: i64) -> Self;
```

### RveValue::float

Creates a floating-point value.

```rust
pub const fn float(value: f64) -> Self;
```

### RveValue::static_string

Creates a process-lifetime string value usable in constant tables.

```rust
pub const fn static_string(value: &'static str) -> Self;
```

### RveValue::string

Creates a borrowed string value.

```rust
pub fn string(value: &str) -> Self;
```

### RveValue::array

Creates a borrowed array value.

```rust
pub const fn array(values: &[RveValue]) -> Self;
```

### RveValue::object

Creates a world object handle value. Zero represents an absent optional object.

```rust
pub const fn object(handle: u64) -> Self;
```

### RveValue::asset

Creates a borrowed asset path value.

```rust
pub fn asset(value: &str) -> Self;
```

### RveValue::static_asset

Creates a process-lifetime asset path value usable in constant tables.

```rust
pub const fn static_asset(value: &'static str) -> Self;
```

### RveParamEntry

One key/value pair in a borrowed parameter table.

```rust
pub struct RveParamEntry {
    /// UTF-8 parameter name.
    pub key: RveStr,
    /// Borrowed parameter value.
    pub value: RveValue,
}
```

### RveParams

Borrowed script parameters, valid for the duration of the callback.

```rust
pub struct RveParams {
    /// Pointer to the first parameter entry, or null when `len` is zero.
    pub entries: *const RveParamEntry,
    /// Number of parameter entries.
    pub len: usize,
}
```

### RveStatus

Result of a guest callback.

```rust
pub enum RveStatus {
    /// Callback completed successfully.
    Ok = 0,
    /// Callback returned an error.
    Error = 1,
    /// Callback caught a Rust panic.
    Panicked = 2,
}
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info(abi::RVE_SCRIPT_ABI_VERSION.to_string());
    }
}
```

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        for name in abi::RVE_COMPONENT_NAMES {
            if ctx.object().has_component(ctx, name) {
                ctx.log_info(name);
            }
        }
    }
}
```

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
