//! C-compatible types shared by an RVE host and a game script library.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

/// Oldest script ABI version accepted by the host.
pub const RVE_SCRIPT_ABI_MIN_VERSION: u32 = 3;
/// Stable script ABI version. Any incompatible ABI layout change requires a version increase.
///
/// Version 8 appends cursor callbacks after the v7 audio tail.
/// Version 9 appends spawn, destroy, object-state and prefab callbacks after the v8 cursor tail.
/// Version 10 appends animation callbacks after the v9 prefab tail.
/// Version 11 appends gamepad state and rumble callbacks after the v10 animation tail.
/// Version 12 appends post-process callbacks after the v11 gamepad tail.
/// Version 13 appends network callbacks after the v12 post-process tail and net_event after the
/// v6 collision callback.
/// Version 14 appends screen shader callbacks after the v13 network tail.
/// Version 15 adds typed parameter kinds and the argument string; historical reference and UI
/// branches used distinct parameter and descriptor layouts at this version.
/// Version 16 appends UI callbacks after the screen shader tail and ui_event after the v15 descriptor.
/// Version 17 appends hierarchy and activity callbacks after the UI tail and lifecycle callbacks
/// after ui_event in the descriptor.
/// Version 18 appends physics callbacks after the hierarchy tail and adds trigger-stay events.
/// Version 19 appends scene component callbacks after the physics tail.
/// Version 20 appends clock and timer callbacks to the host and script callbacks to the descriptor.
/// Version 21 appends transactional save callbacks after the v20 host tail.
/// Version 22 appends script-reference and scene callbacks after the v21 host tail, and the
/// nullable `set_property` callback after the v20 descriptor tail.
/// Version 23 appends the nullable application-quit callback after the v22 host tail.
/// Version 24 appends window and file dialog callbacks after the v23 quit callback.
/// Version 25 appends the nullable `interrupt` flag after the v24 file dialog callbacks.
/// Version 26 appends audio fade, group effect and streaming callbacks after the v25 interrupt flag.
/// Version 27 appends the UI language callbacks after the v26 audio tail.
/// Version 28 appends the nullable animation-marker callback after the v22 descriptor tail.
/// Version 29 appends sound-event parameter and mix callbacks after the v27 host tail.
/// Version 30 appends spatializer and acoustic group callbacks after the v29 audio tail.
/// Version 31 appends per-instance Lit wetness without changing the mesh factors' C layout.
/// Version 32 appends per-instance Lit ripple strength after the v31 wetness callback.
/// Version 33 appends gamepad device, light, trigger and preset callbacks after the v32 ripple
/// callback and adds the `Touchpad` gamepad button.
/// Version 34 appends volumetric fog callbacks after the v33 gamepad callbacks.
/// Version 35 appends runtime scene wind read/write callbacks after the v34 fog tail.
/// Version 36 appends the navigation path callback after the v35 wind tail.
/// Version 37 appends joint read/write/remove callbacks after the v36 navigation tail and the nullable
/// joint-break callback after the v28 descriptor tail.
/// Version 38 appends physics_get_ccd and physics_set_ccd without changing the descriptor.
/// Version 39 appends spline component callbacks after the v38 CCD tail; the descriptor is unchanged.
/// Version 40 appends read-only terrain queries after spline_sample without changing the descriptor.
/// Version 41 appends spline ribbon and trail callbacks after the v40 terrain tail; the descriptor is
/// unchanged.
/// Version 42 appends precise metre queries after trail_command. The descriptor is unchanged.
/// Version 43 appends native character and sensor callbacks after audio_set_voice_position64.
pub const RVE_SCRIPT_ABI_VERSION: u32 = 43;

mod characters;
pub use characters::*;

/// ABI 42. The presence flag selects an absolute point in metres instead of follow.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveAudioPlayExParams64 {
    pub group: u32,
    pub volume: f32,
    pub looping: bool,
    pub has_position: bool,
    pub position: [f64; 3],
    pub follow: u64,
    pub spatial_blend: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub force_mono: bool,
}
pub type RveAudioPlayClip64Fn = unsafe extern "C" fn(
    *mut c_void,
    RveStr,
    *const RveAudioPlayExParams64,
    *const RveAudioPlayback,
    *const RveAudioEventParam,
    usize,
    *mut u64,
) -> u32;
pub type RveAudioSetVoicePosition64Fn =
    unsafe extern "C" fn(*mut c_void, u64, *const [f64; 3]) -> u32;

/// ABI 42. Only the absolute point changes precision.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveSplineSample64 {
    pub position: [f64; 3],
    pub tangent: [f32; 3],
    pub t: f32,
    pub distance: f32,
}
pub type RveSplineSample64Fn =
    unsafe extern "C" fn(*mut c_void, u64, u32, f32, *mut RveSplineSample64) -> u32;
pub type RveTrailAddPoint64Fn =
    unsafe extern "C" fn(*mut c_void, u64, *const [f64; 3], *const [f32; 3]) -> bool;

/// ABI 42 world-space hit. Direction and distance retain their legacy precision.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveRaycastHit64 {
    pub object: u64,
    pub point: [f64; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

pub type RvePhysicsShapeCast64Fn = unsafe extern "C" fn(
    ctx: *mut c_void,
    shape: *const RveQueryShape,
    center: *const [f64; 3],
    displacement: *const [f32; 3],
    skin: f32,
    options: *const RveQueryOptions,
    out: *mut RveRaycastHit64,
) -> bool;

pub type RvePhysicsRaycastAll64Fn = unsafe extern "C" fn(
    ctx: *mut c_void,
    origin: *const [f64; 3],
    direction: *const [f32; 3],
    max_distance: f32,
    options: *const RveQueryOptions,
    out: *mut RveRaycastHit64,
    capacity: usize,
    count: *mut usize,
) -> bool;

pub type RvePhysicsOverlap64Fn = unsafe extern "C" fn(
    ctx: *mut c_void,
    shape: *const RveQueryShape,
    center: *const [f64; 3],
    options: *const RveQueryOptions,
    out: *mut u64,
    capacity: usize,
    count: *mut usize,
) -> bool;

pub type RvePhysicsRaycast64Fn = unsafe extern "C" fn(
    ctx: *mut c_void,
    origin: *const [f64; 3],
    direction: *const [f32; 3],
    max_distance: f32,
    include_triggers: bool,
    ignore: u64,
    out: *mut RveRaycastHit64,
) -> bool;

/// ABI 42. Capacity and count are in XYZ points, up to RVE_NAV_MAX_POINTS.
pub type RveNavFindPath64Fn = unsafe extern "C" fn(
    *mut c_void,
    *const [f64; 3],
    *const [f64; 3],
    *mut [f64; 3],
    u32,
    *mut u32,
) -> u32;

/// ABI 42. Local position replaces the legacy field, which must be absent.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RveSpawnOptions64 {
    pub options: RveSpawnOptions,
    pub position: [f64; 3],
}
pub type RveSpawn64Fn = unsafe extern "C" fn(*mut c_void, RveStr, *const RveSpawnOptions64) -> u64;
pub type RvePosition64Fn = unsafe extern "C" fn(*mut c_void, u64, *mut [f64; 3]) -> bool;
pub type RveSetPosition64Fn = unsafe extern "C" fn(*mut c_void, u64, *const [f64; 3]) -> bool;
pub type RveContactPoint64Fn = unsafe extern "C" fn(*mut c_void, *mut [f64; 3]) -> bool;

pub const RVE_TERRAIN_OK: u32 = 0;
pub const RVE_TERRAIN_OUTSIDE: u32 = 1;
pub const RVE_TERRAIN_NOT_LOADED: u32 = 2;
pub const RVE_TERRAIN_INVALID_OBJECT: u32 = 3;
pub const RVE_TERRAIN_INVALID_POINT: u32 = 4;
pub const RVE_TERRAIN_UNAVAILABLE: u32 = 5;
pub const RVE_TERRAIN_INVALID_ARGUMENT: u32 = 6;
pub const RVE_TERRAIN_ALLOW_APPROXIMATE: u32 = 1;
pub const RVE_TERRAIN_APPROXIMATE: u32 = 1;
pub const RVE_TERRAIN_MAX_LAYERS: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RveTerrainLayer {
    pub id: u32,
    pub weight: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RveTerrainSample {
    pub height: f64,
    pub normal: [f64; 3],
    pub flags: u32,
    pub layer_count: u32,
    pub layers: [RveTerrainLayer; RVE_TERRAIN_MAX_LAYERS],
}

/// Writes one sample only on OK. Bit zero permits approximation. Other bits must be zero.
pub type RveTerrainSampleFn =
    unsafe extern "C" fn(*mut c_void, u64, f64, f64, u32, *mut RveTerrainSample) -> u32;
/// Returns OK for exact data, OUTSIDE or NOT_LOADED for false, or an error status.
pub type RveTerrainIsLoadedFn = unsafe extern "C" fn(*mut c_void, u64, f64, f64) -> u32;

/// Largest number of points [`RveNavFindPathFn`] writes.
pub const RVE_NAV_MAX_POINTS: u32 = 256;
/// The path reaches the goal.
pub const RVE_NAV_COMPLETE: u32 = 0;
/// The path ends at the reachable point closest to the goal.
pub const RVE_NAV_PARTIAL: u32 = 1;
/// The scene has no usable navigation mesh, or the script is still being created.
pub const RVE_NAV_UNAVAILABLE: u32 = 2;
/// There is no navigation mesh under the start point.
pub const RVE_NAV_START_OFF_MESH: u32 = 3;
/// The search visited too many polygons.
pub const RVE_NAV_SEARCH_LIMIT: u32 = 4;
/// The path does not fit the point limit or the guest buffer.
pub const RVE_NAV_PATH_TOO_LONG: u32 = 5;
/// A coordinate is not finite or a pointer is null.
pub const RVE_NAV_INVALID_POINT: u32 = 6;

/// Finds a path from `from` to `to`. Returns an `RVE_NAV_*` code; only `RVE_NAV_COMPLETE` and
/// `RVE_NAV_PARTIAL` write `count` points to `points`, which holds `capacity` elements.
pub type RveNavFindPathFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    from: *const [f32; 3],
    to: *const [f32; 3],
    points: *mut [f32; 3],
    capacity: u32,
    count: *mut u32,
) -> u32;

/// Validate an external property write before any `Script::set_property` hook runs.
pub const RVE_PROPERTY_PHASE_VALIDATE: u32 = 0;
/// Commit a previously validated external property write.
pub const RVE_PROPERTY_PHASE_COMMIT: u32 = 1;

/// Component names accepted by RveHost::object_has_component, in the order used by
/// components() on the guest side.
pub const RVE_COMPONENT_NAMES: [&str; 26] = [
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
    "volumetric_fog",
    "joint",
    "spline",
    "spline_mesh",
    "trail_renderer",
    "projector",
];
/// Camera anti-aliasing code for [`RveCameraSettings::anti_aliasing`].
pub const RVE_ANTI_ALIASING_FXAA: u32 = 0;
/// Camera anti-aliasing code for [`RveCameraSettings::anti_aliasing`].
pub const RVE_ANTI_ALIASING_NONE: u32 = 1;
/// Camera anti-aliasing code for [`RveCameraSettings::anti_aliasing`].
pub const RVE_ANTI_ALIASING_TAA: u32 = 2;
/// Camera anti-aliasing code for [`RveCameraSettings::anti_aliasing`].
pub const RVE_ANTI_ALIASING_FSR: u32 = 3;
/// Camera anti-aliasing code for [`RveCameraSettings::anti_aliasing`].
pub const RVE_ANTI_ALIASING_DLSS: u32 = 4;
/// Camera tonemapper code for [`RveCameraSettings::tonemapper`].
pub const RVE_TONEMAPPER_ACES: u32 = 0;
/// Camera tonemapper code for [`RveCameraSettings::tonemapper`].
pub const RVE_TONEMAPPER_NEUTRAL: u32 = 1;
/// Camera tonemapper code for [`RveCameraSettings::tonemapper`].
pub const RVE_TONEMAPPER_NONE: u32 = 2;

/// File dialog kind for [`RveFileDialog::kind`]: pick one existing file.
pub const RVE_FILE_DIALOG_OPEN_FILE: u32 = 0;
/// File dialog kind for [`RveFileDialog::kind`]: pick several existing files.
pub const RVE_FILE_DIALOG_OPEN_FILES: u32 = 1;
/// File dialog kind for [`RveFileDialog::kind`]: choose a path to save a file.
pub const RVE_FILE_DIALOG_SAVE_FILE: u32 = 2;
/// File dialog kind for [`RveFileDialog::kind`]: pick a folder.
pub const RVE_FILE_DIALOG_PICK_FOLDER: u32 = 3;

/// Input state bit: the key or button is currently held.
pub const RVE_INPUT_DOWN: u32 = 1;
/// Input state bit: the key or button became held in this frame.
pub const RVE_INPUT_PRESSED: u32 = 2;
/// Input state bit: the key or button became released in this frame.
pub const RVE_INPUT_RELEASED: u32 = 4;
/// Input action kind code for button actions.
pub const RVE_ACTION_BUTTON: u32 = 0;
/// Input action kind code for scalar axis actions.
pub const RVE_ACTION_AXIS: u32 = 1;
/// Input action kind code for two-dimensional vector actions.
pub const RVE_ACTION_VECTOR2: u32 = 2;
/// Maximum number of physical inputs in one binding slot.
pub const RVE_INPUT_MAX_BINDINGS: usize = 16;
/// Number of gamepad slots, numbered 1..=4 in script names and 0 for the aggregate.
pub const RVE_GAMEPAD_SLOTS: usize = 4;

/// Stable key codes shared by the host ABI and the Rust guest API.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Key {
    A = 0,
    B = 1,
    C = 2,
    D = 3,
    E = 4,
    F = 5,
    G = 6,
    H = 7,
    I = 8,
    J = 9,
    K = 10,
    L = 11,
    M = 12,
    N = 13,
    O = 14,
    P = 15,
    Q = 16,
    R = 17,
    S = 18,
    T = 19,
    U = 20,
    V = 21,
    W = 22,
    X = 23,
    Y = 24,
    Z = 25,
    Digit0 = 26,
    Digit1 = 27,
    Digit2 = 28,
    Digit3 = 29,
    Digit4 = 30,
    Digit5 = 31,
    Digit6 = 32,
    Digit7 = 33,
    Digit8 = 34,
    Digit9 = 35,
    F1 = 36,
    F2 = 37,
    F3 = 38,
    F4 = 39,
    F5 = 40,
    F6 = 41,
    F7 = 42,
    F8 = 43,
    F9 = 44,
    F10 = 45,
    F11 = 46,
    F12 = 47,
    ArrowUp = 48,
    ArrowDown = 49,
    ArrowLeft = 50,
    ArrowRight = 51,
    Space = 52,
    Enter = 53,
    Escape = 54,
    Tab = 55,
    Backspace = 56,
    ShiftLeft = 57,
    ShiftRight = 58,
    ControlLeft = 59,
    ControlRight = 60,
    AltLeft = 61,
    AltRight = 62,
    SuperLeft = 63,
    SuperRight = 64,
}

impl Key {
    /// Converts an API name to a key.
    pub fn from_name(name: &str) -> Option<Self> {
        if let [letter @ b'A'..=b'Z'] = name.as_bytes() {
            return Self::from_code(u32::from(*letter - b'A'));
        }
        if let Some(digit) = name.strip_prefix("Digit")
            && let [digit @ b'0'..=b'9'] = digit.as_bytes()
        {
            return Self::from_code(26 + u32::from(*digit - b'0'));
        }
        if let Some(function_key) = name.strip_prefix('F') {
            let number = match function_key.as_bytes() {
                [number @ b'1'..=b'9'] => u32::from(*number - b'0'),
                [b'1', tens @ b'0'..=b'2'] => 10 + u32::from(*tens - b'0'),
                _ => 0,
            };
            if (1..=12).contains(&number) {
                return Self::from_code(35 + number);
            }
        }
        match name {
            "ArrowUp" => Some(Self::ArrowUp),
            "ArrowDown" => Some(Self::ArrowDown),
            "ArrowLeft" => Some(Self::ArrowLeft),
            "ArrowRight" => Some(Self::ArrowRight),
            "Space" => Some(Self::Space),
            "Enter" => Some(Self::Enter),
            "Escape" => Some(Self::Escape),
            "Tab" => Some(Self::Tab),
            "Backspace" => Some(Self::Backspace),
            "ShiftLeft" => Some(Self::ShiftLeft),
            "ShiftRight" => Some(Self::ShiftRight),
            "ControlLeft" => Some(Self::ControlLeft),
            "ControlRight" => Some(Self::ControlRight),
            "AltLeft" => Some(Self::AltLeft),
            "AltRight" => Some(Self::AltRight),
            "SuperLeft" => Some(Self::SuperLeft),
            "SuperRight" => Some(Self::SuperRight),
            _ => None,
        }
    }

    /// Converts a stable ABI key code to a key when it is supported.
    pub const fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::A,
            1 => Self::B,
            2 => Self::C,
            3 => Self::D,
            4 => Self::E,
            5 => Self::F,
            6 => Self::G,
            7 => Self::H,
            8 => Self::I,
            9 => Self::J,
            10 => Self::K,
            11 => Self::L,
            12 => Self::M,
            13 => Self::N,
            14 => Self::O,
            15 => Self::P,
            16 => Self::Q,
            17 => Self::R,
            18 => Self::S,
            19 => Self::T,
            20 => Self::U,
            21 => Self::V,
            22 => Self::W,
            23 => Self::X,
            24 => Self::Y,
            25 => Self::Z,
            26 => Self::Digit0,
            27 => Self::Digit1,
            28 => Self::Digit2,
            29 => Self::Digit3,
            30 => Self::Digit4,
            31 => Self::Digit5,
            32 => Self::Digit6,
            33 => Self::Digit7,
            34 => Self::Digit8,
            35 => Self::Digit9,
            36 => Self::F1,
            37 => Self::F2,
            38 => Self::F3,
            39 => Self::F4,
            40 => Self::F5,
            41 => Self::F6,
            42 => Self::F7,
            43 => Self::F8,
            44 => Self::F9,
            45 => Self::F10,
            46 => Self::F11,
            47 => Self::F12,
            48 => Self::ArrowUp,
            49 => Self::ArrowDown,
            50 => Self::ArrowLeft,
            51 => Self::ArrowRight,
            52 => Self::Space,
            53 => Self::Enter,
            54 => Self::Escape,
            55 => Self::Tab,
            56 => Self::Backspace,
            57 => Self::ShiftLeft,
            58 => Self::ShiftRight,
            59 => Self::ControlLeft,
            60 => Self::ControlRight,
            61 => Self::AltLeft,
            62 => Self::AltRight,
            63 => Self::SuperLeft,
            64 => Self::SuperRight,
            _ => return None,
        })
    }
}

/// Stable mouse-button codes shared by the host ABI and the Rust guest API.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MouseButton {
    Left = 0,
    Right = 1,
    Middle = 2,
    Back = 3,
    Forward = 4,
}

impl MouseButton {
    /// Converts an API name to a mouse button.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Left" => Some(Self::Left),
            "Right" => Some(Self::Right),
            "Middle" => Some(Self::Middle),
            "Back" => Some(Self::Back),
            "Forward" => Some(Self::Forward),
            _ => None,
        }
    }

    /// Converts a stable ABI mouse-button code to a button when it is supported.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Middle),
            3 => Some(Self::Back),
            4 => Some(Self::Forward),
            _ => None,
        }
    }
}

/// Stable gamepad button codes shared by the host ABI and the Rust guest API.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GamepadButton {
    South = 0,
    East = 1,
    West = 2,
    North = 3,
    LeftBumper = 4,
    RightBumper = 5,
    LeftTrigger = 6,
    RightTrigger = 7,
    Select = 8,
    Start = 9,
    Mode = 10,
    LeftStick = 11,
    RightStick = 12,
    DPadUp = 13,
    DPadDown = 14,
    DPadLeft = 15,
    DPadRight = 16,
    /// Touchpad click (DualSense, Steam Deck). Added with ABI v33; older hosts never report it.
    Touchpad = 17,
}

impl GamepadButton {
    /// Every button in ABI code order.
    pub const ALL: [Self; 18] = [
        Self::South,
        Self::East,
        Self::West,
        Self::North,
        Self::LeftBumper,
        Self::RightBumper,
        Self::LeftTrigger,
        Self::RightTrigger,
        Self::Select,
        Self::Start,
        Self::Mode,
        Self::LeftStick,
        Self::RightStick,
        Self::DPadUp,
        Self::DPadDown,
        Self::DPadLeft,
        Self::DPadRight,
        Self::Touchpad,
    ];

    /// Converts an API name to a gamepad button.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|button| button.name() == name)
    }

    /// Converts a stable ABI gamepad-button code to a button when it is supported.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::South),
            1 => Some(Self::East),
            2 => Some(Self::West),
            3 => Some(Self::North),
            4 => Some(Self::LeftBumper),
            5 => Some(Self::RightBumper),
            6 => Some(Self::LeftTrigger),
            7 => Some(Self::RightTrigger),
            8 => Some(Self::Select),
            9 => Some(Self::Start),
            10 => Some(Self::Mode),
            11 => Some(Self::LeftStick),
            12 => Some(Self::RightStick),
            13 => Some(Self::DPadUp),
            14 => Some(Self::DPadDown),
            15 => Some(Self::DPadLeft),
            16 => Some(Self::DPadRight),
            17 => Some(Self::Touchpad),
            _ => None,
        }
    }

    /// Returns the stable button name without the `Gamepad` prefix.
    pub const fn name(self) -> &'static str {
        match self {
            Self::South => "South",
            Self::East => "East",
            Self::West => "West",
            Self::North => "North",
            Self::LeftBumper => "LeftBumper",
            Self::RightBumper => "RightBumper",
            Self::LeftTrigger => "LeftTrigger",
            Self::RightTrigger => "RightTrigger",
            Self::Select => "Select",
            Self::Start => "Start",
            Self::Mode => "Mode",
            Self::LeftStick => "LeftStick",
            Self::RightStick => "RightStick",
            Self::DPadUp => "DPadUp",
            Self::DPadDown => "DPadDown",
            Self::DPadLeft => "DPadLeft",
            Self::DPadRight => "DPadRight",
            Self::Touchpad => "Touchpad",
        }
    }
}

/// Stable gamepad analog-axis codes shared by the host ABI and the Rust guest API.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GamepadAxis {
    LeftX = 0,
    LeftY = 1,
    RightX = 2,
    RightY = 3,
    LeftTrigger = 4,
    RightTrigger = 5,
}

impl GamepadAxis {
    /// Converts an API name to a gamepad axis.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "LeftX" => Some(Self::LeftX),
            "LeftY" => Some(Self::LeftY),
            "RightX" => Some(Self::RightX),
            "RightY" => Some(Self::RightY),
            "LeftTrigger" => Some(Self::LeftTrigger),
            "RightTrigger" => Some(Self::RightTrigger),
            _ => None,
        }
    }

    /// Converts a stable ABI gamepad-axis code to an axis when it is supported.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::LeftX),
            1 => Some(Self::LeftY),
            2 => Some(Self::RightX),
            3 => Some(Self::RightY),
            4 => Some(Self::LeftTrigger),
            5 => Some(Self::RightTrigger),
            _ => None,
        }
    }
}

/// Splits `Gamepad[N].<Name>` into its optional slot (1..=4, `None` for any gamepad) and the
/// trailing name. Returns `None` for other strings and for slots outside 1..=4.
pub fn split_gamepad_name(name: &str) -> Option<(Option<u8>, &str)> {
    let rest = name.strip_prefix("Gamepad")?;
    let (pad, tail) = rest.split_once('.')?;
    let pad = match pad {
        "" => None,
        digits if digits.bytes().all(|byte| byte.is_ascii_digit()) => {
            let pad = digits.parse::<u8>().ok()?;
            if !(1..=RVE_GAMEPAD_SLOTS as u8).contains(&pad) {
                return None;
            }
            Some(pad)
        }
        _ => return None,
    };
    Some((pad, tail))
}

/// A physical keyboard key, mouse button, or gamepad button used by project input bindings.
///
/// `GamepadButton.pad` is `None` for any gamepad (`Gamepad.South`) or `Some(1..=4)` for one
/// slot (`Gamepad2.South`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PhysicalInput {
    Key(Key),
    MouseButton(MouseButton),
    GamepadButton {
        pad: Option<u8>,
        button: GamepadButton,
    },
}

impl PhysicalInput {
    /// Parses a stable key name, a `Mouse.<Button>` name, or a `Gamepad[N].<Button>` name.
    pub fn from_name(name: &str) -> Option<Self> {
        if let Some(button) = name.strip_prefix("Mouse.") {
            MouseButton::from_name(button).map(Self::MouseButton)
        } else if let Some((pad, button)) = split_gamepad_name(name) {
            GamepadButton::from_name(button).map(|button| Self::GamepadButton { pad, button })
        } else {
            Key::from_name(name).map(Self::Key)
        }
    }

    /// Returns the stable name used by project input bindings.
    pub fn name(self) -> String {
        match self {
            Self::Key(key) => format!("{key:?}"),
            Self::MouseButton(button) => format!("Mouse.{button:?}"),
            Self::GamepadButton { pad: None, button } => format!("Gamepad.{}", button.name()),
            Self::GamepadButton {
                pad: Some(pad),
                button,
            } => format!("Gamepad{pad}.{}", button.name()),
        }
    }
}

/// Value tag for a boolean.
pub const RVE_VALUE_BOOL: u32 = 0;
/// Value tag for a signed 64-bit integer.
pub const RVE_VALUE_INT: u32 = 1;
/// Value tag for a 64-bit floating-point number.
pub const RVE_VALUE_FLOAT: u32 = 2;
/// Value tag for a borrowed UTF-8 string.
pub const RVE_VALUE_STR: u32 = 3;
/// Value tag for a borrowed array of values.
pub const RVE_VALUE_ARRAY: u32 = 4;
/// Value tag for a world object handle.
pub const RVE_VALUE_OBJECT: u32 = 5;
/// Value tag for a borrowed asset path string.
pub const RVE_VALUE_ASSET: u32 = 6;

/// Informational log severity.
pub const RVE_LOG_INFO: u32 = 0;
/// Warning log severity.
pub const RVE_LOG_WARN: u32 = 1;
/// Error log severity.
pub const RVE_LOG_ERROR: u32 = 2;

/// ABI header read before the host inspects any module table fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RveHeader {
    /// ABI version expected by the host.
    pub abi_version: u32,
    /// Size of this header in bytes.
    pub header_size: u32,
}

/// A borrowed UTF-8 byte sequence. The pointed-to bytes must remain valid for the call.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RveStr {
    /// Pointer to the first UTF-8 byte, or null when `len` is zero.
    pub ptr: *const u8,
    /// Number of UTF-8 bytes.
    pub len: usize,
}

impl RveStr {
    /// Creates an empty borrowed string.
    pub const fn empty() -> Self {
        Self {
            ptr: std::ptr::null(),
            len: 0,
        }
    }

    /// Borrows a process-lifetime string.
    pub const fn from_static(value: &'static str) -> Self {
        Self {
            ptr: value.as_ptr(),
            len: value.len(),
        }
    }

    /// Borrows a UTF-8 string for the duration of an ABI call.
    pub fn from_str_ref(value: &str) -> Self {
        Self {
            ptr: value.as_ptr(),
            len: value.len(),
        }
    }

    /// Reads the borrowed bytes as UTF-8.
    ///
    /// # Safety
    /// For nonzero `len`, `ptr` must be readable for `len` bytes for the returned lifetime.
    pub unsafe fn to_str<'a>(self) -> Result<&'a str, std::str::Utf8Error> {
        if self.len == 0 {
            return Ok("");
        }
        // SAFETY: upheld by the caller's contract.
        let bytes = unsafe { std::slice::from_raw_parts(self.ptr, self.len) };
        std::str::from_utf8(bytes)
    }
}

/// Borrowed array payload for [`RveValue`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RveArray {
    /// Pointer to the first element, or null when `len` is zero.
    pub ptr: *const RveValue,
    /// Number of elements.
    pub len: usize,
}

/// The payload union used by [`RveValue`]. Read only the field selected by `tag`.
#[repr(C)]
#[derive(Clone, Copy)]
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

/// A tagged value crossing the script ABI.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveValue {
    /// One of the `RVE_VALUE_*` tags.
    pub tag: u32,
    /// Payload whose active field is selected by `tag`.
    pub data: RveValueData,
}

impl RveValue {
    /// Creates a boolean value.
    pub const fn boolean(value: bool) -> Self {
        Self {
            tag: RVE_VALUE_BOOL,
            data: RveValueData { boolean: value },
        }
    }

    /// Creates a signed integer value.
    pub const fn integer(value: i64) -> Self {
        Self {
            tag: RVE_VALUE_INT,
            data: RveValueData { integer: value },
        }
    }

    /// Creates a floating-point value.
    pub const fn float(value: f64) -> Self {
        Self {
            tag: RVE_VALUE_FLOAT,
            data: RveValueData { float: value },
        }
    }

    /// Creates a process-lifetime string value usable in constant tables.
    pub const fn static_string(value: &'static str) -> Self {
        Self {
            tag: RVE_VALUE_STR,
            data: RveValueData {
                string: RveStr::from_static(value),
            },
        }
    }

    /// Creates a borrowed string value.
    pub fn string(value: &str) -> Self {
        Self {
            tag: RVE_VALUE_STR,
            data: RveValueData {
                string: RveStr::from_str_ref(value),
            },
        }
    }

    /// Creates a borrowed array value.
    pub const fn array(values: &[RveValue]) -> Self {
        Self {
            tag: RVE_VALUE_ARRAY,
            data: RveValueData {
                array: RveArray {
                    ptr: values.as_ptr(),
                    len: values.len(),
                },
            },
        }
    }

    /// Creates a world object handle value. Zero represents an absent optional object.
    pub const fn object(handle: u64) -> Self {
        Self {
            tag: RVE_VALUE_OBJECT,
            data: RveValueData { object: handle },
        }
    }

    /// Creates a borrowed asset path value.
    pub fn asset(value: &str) -> Self {
        Self {
            tag: RVE_VALUE_ASSET,
            data: RveValueData {
                string: RveStr::from_str_ref(value),
            },
        }
    }

    /// Creates a process-lifetime asset path value usable in constant tables.
    pub const fn static_asset(value: &'static str) -> Self {
        Self {
            tag: RVE_VALUE_ASSET,
            data: RveValueData {
                string: RveStr::from_static(value),
            },
        }
    }
}

/// One key/value pair in a borrowed parameter table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveParamEntry {
    /// UTF-8 parameter name.
    pub key: RveStr,
    /// Borrowed parameter value.
    pub value: RveValue,
}

/// Borrowed script parameters, valid for the duration of the callback.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveParams {
    /// Pointer to the first parameter entry, or null when `len` is zero.
    pub entries: *const RveParamEntry,
    /// Number of parameter entries.
    pub len: usize,
}

/// Layout version of [`RveSaveMigration`]. It is independent of [`RVE_SCRIPT_ABI_VERSION`]: the
/// save migration entry point is a separate optional export and does not change `RveHost`.
pub const RVE_SAVE_MIGRATION_ABI_VERSION: u32 = 1;

/// Writes one migrated save entry. Returns `false` when the host rejects the key or value.
pub type RveSaveMigrationSetFn =
    unsafe extern "C" fn(ctx: *mut c_void, key: RveStr, value: *const RveValue) -> bool;
/// Reports why the migration step failed.
pub type RveSaveMigrationErrorFn = unsafe extern "C" fn(ctx: *mut c_void, message: RveStr);

/// One save migration step from `from_version` to `from_version + 1`.
///
/// `values` and every buffer reachable from it are valid only during the call. Object values carry
/// handles that are meaningful only inside this migration: they can be copied to the output but
/// not used with `RveHost`. The guest writes the complete migrated set through `set`; keys it
/// does not write are removed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveSaveMigration {
    /// [`RVE_SAVE_MIGRATION_ABI_VERSION`] of this layout.
    pub abi_version: u32,
    /// Save schema version of `values`.
    pub from_version: u32,
    /// Save values at `from_version`.
    pub values: RveParams,
    /// Host context for `set` and `error`.
    pub ctx: *mut c_void,
    /// Adds one entry to the migrated values.
    pub set: RveSaveMigrationSetFn,
    /// Records an error message for a failed step.
    pub error: RveSaveMigrationErrorFn,
}

/// Optional `rve_save_migrate` export of a game library; returns [`RveStatus`] as a `u32`.
pub type RveSaveMigrateFn = unsafe extern "C" fn(migration: *const RveSaveMigration) -> u32;

/// Result of a guest callback.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RveStatus {
    /// Callback completed successfully.
    Ok = 0,
    /// Callback returned an error.
    Error = 1,
    /// Callback caught a Rust panic.
    Panicked = 2,
}

/// Time snapshot supplied to a guest callback.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveTime {
    /// Elapsed scene time in seconds.
    pub elapsed: f64,
    /// Current frame number.
    pub frame: u64,
}

/// Full scaled and unscaled clock snapshot supplied by ABI v20.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveScriptTime {
    pub dt: f32,
    pub unscaled_dt: f32,
    pub elapsed: f64,
    pub unscaled_elapsed: f64,
    pub fixed_dt: f32,
    pub scale: f32,
    pub frame: u64,
}

/// Local transform in position, Euler rotation degrees, and scale order.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RveTransform {
    /// Local position.
    pub position: [f32; 3],
    /// Local Euler rotation in degrees.
    pub rotation_deg: [f32; 3],
    /// Local scale.
    pub scale: [f32; 3],
}

impl Default for RveTransform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation_deg: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

/// Complete projection, render, and color settings for one scene camera.
///
/// Enum values use the stable `RVE_ANTI_ALIASING_*` and `RVE_TONEMAPPER_*` codes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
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

impl Default for RveCameraSettings {
    fn default() -> Self {
        Self {
            fov_deg: 60.0,
            near: 0.1,
            far: 1000.0,
            render_scale: 1.0,
            clear_color: [0.1, 0.1, 0.12],
            exposure_ev: 0.0,
            anti_aliasing: RVE_ANTI_ALIASING_FXAA,
            tonemapper: RVE_TONEMAPPER_ACES,
        }
    }
}

/// Exposure source code for [`RvePostProcessSettings::exposure_mode`].
pub const RVE_EXPOSURE_MODE_MANUAL: u32 = 0;
/// Exposure source code for [`RvePostProcessSettings::exposure_mode`].
pub const RVE_EXPOSURE_MODE_AUTO: u32 = 1;
/// Ambient occlusion quality code for [`RvePostProcessSettings::ao_quality`].
pub const RVE_AO_QUALITY_LOW: u32 = 0;
/// Ambient occlusion quality code for [`RvePostProcessSettings::ao_quality`].
pub const RVE_AO_QUALITY_MEDIUM: u32 = 1;
/// Ambient occlusion quality code for [`RvePostProcessSettings::ao_quality`].
pub const RVE_AO_QUALITY_HIGH: u32 = 2;

/// Complete post-process settings of one camera, flattened for the C ABI.
///
/// Boolean fields use `0` and `1`. Enum fields use the stable `RVE_*` codes above and
/// `RVE_TONEMAPPER_*`. Appended in ABI v12; [`RveCameraSettings`] keeps its v2 layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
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

impl Default for RvePostProcessSettings {
    /// Совпадает со значениями по умолчанию движка: все эффекты выключены, EV 0, ACES.
    fn default() -> Self {
        Self {
            exposure_enabled: 1,
            exposure_mode: RVE_EXPOSURE_MODE_MANUAL,
            exposure_ev: 0.0,
            exposure_min_ev: -6.0,
            exposure_max_ev: 6.0,
            exposure_speed_up: 3.0,
            exposure_speed_down: 1.0,
            exposure_low_percent: 10.0,
            exposure_high_percent: 90.0,
            tonemapping_enabled: 1,
            tonemapper: RVE_TONEMAPPER_ACES,
            bloom_enabled: 0,
            bloom_intensity: 0.5,
            bloom_threshold: 1.0,
            bloom_knee: 0.5,
            bloom_scatter: 0.7,
            bloom_tint: [1.0; 3],
            ao_enabled: 0,
            ao_radius: 0.5,
            ao_intensity: 1.0,
            ao_falloff: 0.6,
            ao_quality: RVE_AO_QUALITY_MEDIUM,
            grading_enabled: 0,
            grading_temperature: 0.0,
            grading_tint: 0.0,
            grading_contrast: 1.0,
            grading_saturation: 1.0,
            grading_lift: [0.0; 3],
            grading_gamma: [1.0; 3],
            grading_gain: [1.0; 3],
            vignette_enabled: 0,
            vignette_intensity: 0.4,
            vignette_smoothness: 0.5,
            vignette_roundness: 1.0,
            vignette_color: [0.0; 3],
            aberration_enabled: 0,
            aberration_intensity: 0.3,
            grain_enabled: 0,
            grain_intensity: 0.3,
            grain_response: 0.8,
            dof_enabled: 0,
            dof_focus_distance: 10.0,
            dof_aperture: 2.8,
            dof_focal_length_mm: 50.0,
            dof_max_blur_px: 16.0,
            motion_enabled: 0,
            motion_shutter_angle_deg: 180.0,
            motion_samples: 12,
            motion_max_blur_px: 32.0,
        }
    }
}

/// Copies one object's post-process settings to a guest-provided output. Appended in ABI v12.
pub type RveGetPostProcessFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RvePostProcessSettings) -> bool;
/// Stages one object's post-process settings. Appended in ABI v12.
pub type RveSetPostProcessFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    settings: *const RvePostProcessSettings,
) -> bool;

/// State of one camera screen shader slot: `enabled` is 0 or 1; `params` are `rve_param(0..16)`.
/// Path and stage are fixed by the scene; appended in ABI v14.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RveScreenShaderState {
    pub enabled: u32,
    pub params: [f32; 16],
}

impl Default for RveScreenShaderState {
    fn default() -> Self {
        Self {
            enabled: 0,
            params: [0.0; 16],
        }
    }
}

/// Writes the number of screen shader slots of one camera. Appended in ABI v14.
pub type RveScreenShaderCountFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut u32) -> bool;
/// Copies one screen shader slot (zero-based). Appended in ABI v14.
pub type RveGetScreenShaderFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    slot: u32,
    out: *mut RveScreenShaderState,
) -> bool;
/// Stages enabled flag and parameters of one screen shader slot (zero-based). Appended in ABI v14.
pub type RveSetScreenShaderFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    slot: u32,
    state: *const RveScreenShaderState,
) -> bool;

/// Host callback that copies a guest error string for the duration of the call.
pub type RveSetErrorFn = unsafe extern "C" fn(ctx: *mut c_void, message: RveStr);
/// Host callback that appends a guest log event.
pub type RveLogFn = unsafe extern "C" fn(ctx: *mut c_void, level: u32, message: RveStr);
/// Host callback that looks up a runtime object by id, returning zero when it is not found.
pub type RveFindObjectFn = unsafe extern "C" fn(ctx: *mut c_void, id: RveStr) -> u64;
/// Host callback that copies an object's id or name into a borrowed output string.
pub type RveObjectStringFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveStr) -> bool;
/// Host callback that copies an object's local transform.
pub type RveGetLocalFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveTransform) -> bool;
/// Host callback that stages an object's local transform.
pub type RveSetLocalFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, transform: *const RveTransform) -> bool;
/// Host callback that copies an object's column-major world matrix.
pub type RveWorldMatrixFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut [f32; 16]) -> bool;
/// Host callback that stages a message for one object.
pub type RveSendFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    target_id: RveStr,
    name: RveStr,
    value: *const RveValue,
) -> bool;
/// Host callback that stages a broadcast message.
pub type RveBroadcastFn =
    unsafe extern "C" fn(ctx: *mut c_void, name: RveStr, value: *const RveValue) -> bool;
/// Reads the down/pressed/released bit flags for one stable key code.
pub type RveKeyStateFn = unsafe extern "C" fn(ctx: *mut c_void, key: u32) -> u32;
/// Reads the down/pressed/released bit flags for one stable mouse-button code.
pub type RveMouseButtonStateFn = unsafe extern "C" fn(ctx: *mut c_void, button: u32) -> u32;
/// Copies one input vector into a guest-provided output slot.
pub type RveInputVectorFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut [f32; 2]) -> bool;
/// Reads one object's camera settings into a guest-owned output slot.
pub type RveGetCameraSettingsFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveCameraSettings) -> bool;
/// Stages one object's camera settings.
pub type RveSetCameraSettingsFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, settings: *const RveCameraSettings) -> bool;
/// Returns the active camera handle, or zero when unavailable.
pub type RveActiveCameraFn = unsafe extern "C" fn(ctx: *mut c_void) -> u64;
/// Stages the active camera selection.
pub type RveSetActiveCameraFn = unsafe extern "C" fn(ctx: *mut c_void, object: u64) -> bool;
/// Host command registration callback; returns `RveStatus` as a `u32`.
pub type RveRegisterCommandFn =
    unsafe extern "C" fn(ctx: *mut c_void, name: RveStr, description: RveStr) -> u32;
/// Host command unregistration callback; returns `RveStatus` as a `u32`.
pub type RveUnregisterCommandFn = unsafe extern "C" fn(ctx: *mut c_void, name: RveStr) -> u32;
/// Reads button action state flags. Appended in ABI v5.
pub type RveActionStateFn = unsafe extern "C" fn(ctx: *mut c_void, name: RveStr, kind: u32) -> u32;
/// Reads an axis or vector2 action value after checking its kind. Appended in ABI v5.
pub type RveActionValueFn =
    unsafe extern "C" fn(ctx: *mut c_void, name: RveStr, kind: u32, out: *mut [f32; 2]) -> bool;
/// Copies the active input context name. Appended in ABI v5.
pub type RveInputContextFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut RveStr) -> bool;
/// Stages an input context change. Appended in ABI v5.
pub type RveSetInputContextFn = unsafe extern "C" fn(ctx: *mut c_void, name: RveStr) -> bool;
/// Stages replacement of one action binding slot. Appended in ABI v5.
pub type RveRebindActionFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    context: RveStr,
    action: RveStr,
    slot: RveStr,
    inputs: *const RveStr,
    input_count: usize,
) -> bool;
/// Iterates one binding slot. A valid empty slot returns true with an empty string at index zero.
/// Appended in ABI v5.
pub type RveActionBindingFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    context: RveStr,
    action: RveStr,
    slot: RveStr,
    index: usize,
    out: *mut RveStr,
) -> bool;
/// Stages restoration of the project input bindings. Appended in ABI v5.
pub type RveResetBindingsFn = unsafe extern "C" fn(ctx: *mut c_void) -> bool;

/// Cursor state copied to a guest-provided output slot. Appended in ABI v8.
#[repr(C)]
pub struct RveCursorState {
    pub visible: bool,
    pub locked: bool,
}

/// Copies the cursor state applied by the host. Appended in ABI v8.
pub type RveCursorStateFn =
    unsafe extern "C" fn(ctx: *mut c_void, out: *mut RveCursorState) -> bool;
/// Stages a cursor visibility or lock change. Appended in ABI v8.
pub type RveSetCursorFn = unsafe extern "C" fn(ctx: *mut c_void, value: bool) -> bool;

pub const RVE_COLLISION_ENTER: u32 = 0;
pub const RVE_COLLISION_EXIT: u32 = 1;
pub const RVE_TRIGGER_ENTER: u32 = 2;
pub const RVE_TRIGGER_EXIT: u32 = 3;
/// Событие каждого кадра обновления, пока пара триггера активна; появилось в ABI v18.
pub const RVE_TRIGGER_STAY: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveRaycastHit {
    pub object: u64,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveCharacterMoveResult {
    pub translation: [f32; 3],
    pub grounded: bool,
    pub collided: bool,
}

/// Collider shape codes for [`RveColliderValue::shape`]. Appended in ABI v18.
pub const RVE_COLLIDER_BOX: u32 = 0;
/// Collider shape code; see [`RVE_COLLIDER_BOX`].
pub const RVE_COLLIDER_SPHERE: u32 = 1;
/// Collider shape code; see [`RVE_COLLIDER_BOX`]. Mesh shapes are read-only from scripts.
pub const RVE_COLLIDER_CAPSULE: u32 = 2;
/// Collider shape code for a convex mesh; read-only, see [`RVE_COLLIDER_BOX`].
pub const RVE_COLLIDER_CONVEX_MESH: u32 = 3;
/// Collider shape code for a triangle mesh; read-only, see [`RVE_COLLIDER_BOX`].
pub const RVE_COLLIDER_TRIANGLE_MESH: u32 = 4;

/// Body kind codes for [`RveRigidBodyValue::kind`]. Appended in ABI v18.
pub const RVE_BODY_STATIC: u32 = 0;
/// Body kind code; see [`RVE_BODY_STATIC`].
pub const RVE_BODY_KINEMATIC: u32 = 1;
/// Body kind code; see [`RVE_BODY_STATIC`].
pub const RVE_BODY_DYNAMIC: u32 = 2;

/// Collider component values. `size` is the full box extent; `radius` and `height` apply to
/// spheres and capsules. Appended in ABI v18.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveColliderValue {
    pub shape: u32,
    pub trigger: bool,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub offset: [f32; 3],
}

/// Rigid body component values. Appended in ABI v18.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveRigidBodyValue {
    pub kind: u32,
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}

/// Character controller component values. Appended in ABI v18.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// Joint kind codes for [`RveJointValue::kind`]. Appended in ABI v37.
pub const RVE_JOINT_FIXED: u32 = 0;
/// Joint kind code; see [`RVE_JOINT_FIXED`].
pub const RVE_JOINT_BALL_SOCKET: u32 = 1;
/// Joint kind code; see [`RVE_JOINT_FIXED`].
pub const RVE_JOINT_HINGE: u32 = 2;
/// Joint kind code; see [`RVE_JOINT_FIXED`].
pub const RVE_JOINT_DISTANCE: u32 = 3;
/// Joint kind code; see [`RVE_JOINT_FIXED`].
pub const RVE_JOINT_SPRING: u32 = 4;
/// Written by `physics_get_joint` when the object exists but has no joint.
pub const RVE_JOINT_NONE: u32 = u32::MAX;

/// Joint component values. Angles are in degrees, `connected` is zero for a joint anchored to the
/// world, and a zero `break_force` or `break_torque` never breaks. `connected_anchor` and
/// `limits_deg` are read only when their flags are set. Fields of other joint kinds are ignored.
/// Appended in ABI v37.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveJointValue {
    pub connected: u64,
    pub kind: u32,
    pub anchor: [f32; 3],
    pub connected_anchor: [f32; 3],
    pub axis: [f32; 3],
    pub limits_deg: [f32; 2],
    pub motor_speed_deg: f32,
    pub motor_max_torque: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub rest_length: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub break_force: f32,
    pub break_torque: f32,
    pub has_connected_anchor: bool,
    pub has_limits: bool,
    pub collide_connected: bool,
}

/// Break of a joint in which the script's object took part. `other` is zero for the world.
/// Appended in ABI v37.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveJointBreakEvent {
    pub other: u64,
    /// Reaction force of the breaking substep, in newtons.
    pub force: f32,
    /// Reaction torque of the breaking substep, in newton metres.
    pub torque: f32,
}

/// Query shape codes for [`RveQueryShape::kind`]: sphere, box or capsule. Appended in ABI v18.
pub const RVE_QUERY_SPHERE: u32 = 0;
/// Query shape code; see [`RVE_QUERY_SPHERE`].
pub const RVE_QUERY_BOX: u32 = 1;
/// Query shape code; see [`RVE_QUERY_SPHERE`].
pub const RVE_QUERY_CAPSULE: u32 = 2;

/// Convex query shape for overlap and cast callbacks. `size` is the full box extent. Appended in
/// ABI v17.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveQueryShape {
    pub kind: u32,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
}

/// Overlap and cast options. `ignore` points at `ignore_count` object handles and may be null
/// when the count is zero. Appended in ABI v18.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RveQueryOptions {
    pub layer_mask: u32,
    pub include_triggers: bool,
    pub ignore: *const u64,
    pub ignore_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveCollisionEvent {
    pub kind: u32,
    pub other: u64,
    pub point: [f32; 3],
    /// Contact normal points from this script object's collider toward `other`.
    pub normal: [f32; 3],
}

pub type RvePhysicsRaycastFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    origin: *const [f32; 3],
    direction: *const [f32; 3],
    max_distance: f32,
    include_triggers: bool,
    ignore: u64,
    out: *mut RveRaycastHit,
) -> bool;
pub type RvePhysicsVectorFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *mut [f32; 3]) -> bool;
pub type RvePhysicsSetVectorFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const [f32; 3]) -> bool;
pub type RvePhysicsMoveCharacterFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    displacement: *const [f32; 3],
    out: *mut RveCharacterMoveResult,
) -> bool;
pub type RvePhysicsBoolFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *mut bool) -> bool;
pub type RvePhysicsSetBoolFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: bool) -> bool;

/// Reads a collider component; appended in ABI v18.
pub type RvePhysicsGetColliderFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveColliderValue) -> bool;
/// Stages a collider component; appended in ABI v18.
pub type RvePhysicsSetColliderFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveColliderValue) -> bool;
/// Reads a rigid body component; appended in ABI v18.
pub type RvePhysicsGetRigidBodyFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveRigidBodyValue) -> bool;
/// Stages a rigid body component; appended in ABI v18.
pub type RvePhysicsSetRigidBodyFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveRigidBodyValue) -> bool;
/// Reads a joint component; `kind` is [`RVE_JOINT_NONE`] without one. Appended in ABI v37.
pub type RvePhysicsGetJointFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveJointValue) -> bool;
/// Stages a joint component, replacing the object's current one; appended in ABI v37.
pub type RvePhysicsSetJointFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveJointValue) -> bool;
/// Stages removal of the object's joint; removing a missing joint succeeds. Appended in ABI v37.
pub type RvePhysicsRemoveJointFn = unsafe extern "C" fn(ctx: *mut c_void, object: u64) -> bool;

/// Spline kind code for [`RveSplineInfo::kind`].
pub const RVE_SPLINE_LINEAR: u32 = 0;
/// Spline kind code; see [`RVE_SPLINE_LINEAR`].
pub const RVE_SPLINE_CATMULL_ROM: u32 = 1;
/// Spline kind code; see [`RVE_SPLINE_LINEAR`].
pub const RVE_SPLINE_BEZIER: u32 = 2;
/// The spline query wrote its output.
pub const RVE_SPLINE_OK: u32 = 0;
/// The object has no spline, or a length or sample query found no points. Nothing is written.
pub const RVE_SPLINE_EMPTY: u32 = 1;
/// The spline query was refused. Nothing is written.
pub const RVE_SPLINE_REJECTED: u32 = 2;
/// [`RveSplineEditPointFn`] inserts the point before `index`; `index` equal to the count appends.
pub const RVE_SPLINE_POINT_INSERT: u32 = 0;
/// [`RveSplineEditPointFn`] replaces the point at `index`.
pub const RVE_SPLINE_POINT_SET: u32 = 1;
/// [`RveSplineEditPointFn`] removes the point at `index`; the point pointer is ignored.
pub const RVE_SPLINE_POINT_REMOVE: u32 = 2;
/// [`RveSplineSampleFn`] takes a parameter in `0..1`, split evenly between the segments.
pub const RVE_SPLINE_BY_T: u32 = 0;
/// [`RveSplineSampleFn`] takes a distance in world metres from the first point.
pub const RVE_SPLINE_BY_DISTANCE: u32 = 1;

/// Spline component without its points. Appended in ABI v39.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RveSplineInfo {
    /// `RVE_SPLINE_LINEAR`, `RVE_SPLINE_CATMULL_ROM` or `RVE_SPLINE_BEZIER`.
    pub kind: u32,
    /// Nonzero for a closed curve.
    pub closed: u32,
    /// Number of points.
    pub count: u32,
}

/// Spline point in the local space of its object. Tangents are offsets from the position and act
/// only on Bezier splines. Appended in ABI v39.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveSplinePoint {
    pub position: [f32; 3],
    pub in_tangent: [f32; 3],
    pub out_tangent: [f32; 3],
}

/// World-space point of a spline. Appended in ABI v39.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveSplineSample {
    pub position: [f32; 3],
    /// Unit direction, or zero when the curve has no direction here.
    pub tangent: [f32; 3],
    pub t: f32,
    pub distance: f32,
}

/// Reads a spline and returns an `RVE_SPLINE_*` query code. `info` always receives the point count;
/// `points` is written only when `capacity` holds every point and may be null for zero capacity.
/// Appended in ABI v39.
pub type RveSplineGetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    info: *mut RveSplineInfo,
    points: *mut RveSplinePoint,
    capacity: u32,
) -> u32;
/// Stages a whole spline, creating the component when it is missing. `points` holds `info.count`
/// elements and may be null for zero. Appended in ABI v39.
pub type RveSplineSetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    info: *const RveSplineInfo,
    points: *const RveSplinePoint,
) -> bool;
/// Stages removal of the spline; removing a missing spline succeeds. Appended in ABI v39.
pub type RveSplineRemoveFn = unsafe extern "C" fn(ctx: *mut c_void, object: u64) -> bool;
/// Stages one `RVE_SPLINE_POINT_*` edit. Appended in ABI v39.
pub type RveSplineEditPointFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    operation: u32,
    index: u32,
    point: *const RveSplinePoint,
) -> bool;
/// Reads the world length in metres and returns an `RVE_SPLINE_*` query code. Appended in ABI v39.
pub type RveSplineLengthFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut f32) -> u32;
/// Samples the curve by `RVE_SPLINE_BY_T` or `RVE_SPLINE_BY_DISTANCE` and returns an `RVE_SPLINE_*`
/// query code. Appended in ABI v39.
pub type RveSplineSampleFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    mode: u32,
    value: f32,
    out: *mut RveSplineSample,
) -> u32;

/// The ribbon or trail read wrote its output.
pub const RVE_RIBBON_OK: u32 = 0;
/// The object has no such component. Nothing is written.
pub const RVE_RIBBON_EMPTY: u32 = 1;
/// The read was refused. Nothing is written.
pub const RVE_RIBBON_REJECTED: u32 = 2;
/// [`RveTrailCommandFn`] ends the current section of the trail.
pub const RVE_TRAIL_BREAK: u32 = 0;
/// [`RveTrailCommandFn`] removes every point of the trail.
pub const RVE_TRAIL_CLEAR: u32 = 1;

/// Runtime settings of `spline_mesh`. Appended in ABI v41.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveSplineMeshValue {
    /// Nonzero for a visible ribbon.
    pub visible: u32,
    pub width: f32,
    /// Linear RGBA.
    pub color: [f32; 4],
}

/// Runtime settings of `trail_renderer`. Appended in ABI v41.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveTrailValue {
    /// Nonzero while the trail takes new points.
    pub emitting: u32,
    pub width: f32,
    pub lifetime: f32,
    pub fade_time: f32,
    /// Linear RGBA.
    pub color: [f32; 4],
}

/// Reads `spline_mesh` settings and returns an `RVE_RIBBON_*` code. Appended in ABI v41.
pub type RveSplineMeshGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveSplineMeshValue) -> u32;
/// Stages settings of an existing `spline_mesh`. Appended in ABI v41.
pub type RveSplineMeshSetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveSplineMeshValue) -> bool;
/// Reads `trail_renderer` settings and returns an `RVE_RIBBON_*` code. Appended in ABI v41.
pub type RveTrailGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveTrailValue) -> u32;
/// Stages settings of an existing `trail_renderer`. Appended in ABI v41.
pub type RveTrailSetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveTrailValue) -> bool;
/// Stages a world-space contact point with its surface normal. Appended in ABI v41.
pub type RveTrailAddPointFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    position: *const [f32; 3],
    normal: *const [f32; 3],
) -> bool;
/// Stages `RVE_TRAIL_BREAK` or `RVE_TRAIL_CLEAR` in the order of the calls. Appended in ABI v41.
pub type RveTrailCommandFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, command: u32) -> bool;
/// Guest joint-break callback; the event is borrowed for the call. Appended in ABI v37.
pub type RveJointBreakFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    event: *const RveJointBreakEvent,
) -> RveStatus;
/// Reads a character controller component; appended in ABI v18.
pub type RvePhysicsGetControllerFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveControllerValue) -> bool;
/// Stages a character controller component; appended in ABI v18.
pub type RvePhysicsSetControllerFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveControllerValue) -> bool;
/// Gravity-aware horizontal move; appended in ABI v18.
pub type RvePhysicsSimpleMoveFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    velocity: *const [f32; 3],
    out: *mut RveCharacterMoveResult,
) -> bool;
/// Reads one `f32` physics value; appended in ABI v18.
pub type RvePhysicsFloatFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *mut f32) -> bool;
/// Lists the bodies overlapping a query shape; appended in ABI v18.
pub type RvePhysicsOverlapFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    shape: *const RveQueryShape,
    center: *const [f32; 3],
    options: *const RveQueryOptions,
    out: *mut u64,
    capacity: usize,
    count: *mut usize,
) -> bool;
/// Lists every raycast hit in distance order; appended in ABI v18.
pub type RvePhysicsRaycastAllFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    origin: *const [f32; 3],
    direction: *const [f32; 3],
    max_distance: f32,
    options: *const RveQueryOptions,
    out: *mut RveRaycastHit,
    capacity: usize,
    count: *mut usize,
) -> bool;
/// Shape-casts and writes the first hit; `object` is zero when nothing is hit. Appended in ABI v18.
pub type RvePhysicsShapeCastFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    shape: *const RveQueryShape,
    center: *const [f32; 3],
    displacement: *const [f32; 3],
    skin: f32,
    options: *const RveQueryOptions,
    out: *mut RveRaycastHit,
) -> bool;

/// Audio group code for [`RveAudioParams::group`] and `audio_set_group_volume`. Appended in ABI v7.
pub const RVE_AUDIO_GROUP_MASTER: u32 = 0;
/// Audio group code; see [`RVE_AUDIO_GROUP_MASTER`].
pub const RVE_AUDIO_GROUP_MUSIC: u32 = 1;
/// Audio group code; see [`RVE_AUDIO_GROUP_MASTER`].
pub const RVE_AUDIO_GROUP_EFFECTS: u32 = 2;
/// Audio group code; see [`RVE_AUDIO_GROUP_MASTER`].
pub const RVE_AUDIO_GROUP_AMBIENT: u32 = 3;
/// Fog quality code (ABI v34): the volume uses the device-wide quality. Component only.
pub const RVE_FOG_QUALITY_GLOBAL: u32 = 0;
/// Fog quality code (ABI v34): low.
pub const RVE_FOG_QUALITY_LOW: u32 = 1;
/// Fog quality code (ABI v34): medium.
pub const RVE_FOG_QUALITY_MEDIUM: u32 = 2;
/// Fog quality code (ABI v34): high.
pub const RVE_FOG_QUALITY_HIGH: u32 = 3;
/// Fog quality code (ABI v34): no fog is rendered. Device-wide quality only.
pub const RVE_FOG_QUALITY_OFF: u32 = 4;

/// Spatializer code for `audio_set_spatializer` / `audio_get_spatializer` (ABI v30): HRTF.
pub const RVE_SPATIALIZER_HRTF: u32 = 0;
/// Spatializer code (ABI v30): speaker panning.
pub const RVE_SPATIALIZER_PANNING: u32 = 1;
/// Acoustic group mode code (ABI v30): detail inside the group's bounds, otherwise proxy.
pub const RVE_ACOUSTIC_GROUP_AUTO: u32 = 0;
/// Acoustic group mode code (ABI v30): detail shapes only.
pub const RVE_ACOUSTIC_GROUP_DETAIL: u32 = 1;
/// Acoustic group mode code (ABI v30): proxy shapes only.
pub const RVE_ACOUSTIC_GROUP_PROXY: u32 = 2;
/// Acoustic group mode code (ABI v30): no shapes of the group are simulated.
pub const RVE_ACOUSTIC_GROUP_OFF: u32 = 3;

/// Clip parameters for `audio_play_clip`. Appended in ABI v7.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveAudioParams {
    /// One of the `RVE_AUDIO_GROUP_*` codes; `master` is rejected for clips.
    pub group: u32,
    pub volume: f32,
    pub looping: bool,
    /// When false, `position` is ignored and the clip plays without a spatial emitter.
    pub has_position: bool,
    pub position: [f32; 3],
}

/// Audio callback on one scene object; returns `RveStatus` as a `u32`. Appended in ABI v7.
pub type RveAudioObjectFn = unsafe extern "C" fn(ctx: *mut c_void, object: u64) -> u32;
/// Audio callback on one scene object with a volume; returns `RveStatus` as a `u32`. Appended in ABI v7.
pub type RveAudioObjectVolumeFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, volume: f32) -> u32;
/// Starts a clip by virtual path and writes its voice id to `out_voice`; returns `RveStatus` as a `u32`.
/// Appended in ABI v7.
pub type RveAudioPlayClipFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    path: RveStr,
    params: *const RveAudioParams,
    out_voice: *mut u64,
) -> u32;
/// Stops one voice by id; returns `RveStatus` as a `u32`. Appended in ABI v7.
pub type RveAudioVoiceFn = unsafe extern "C" fn(ctx: *mut c_void, voice: u64) -> u32;
/// Sets one audio group's volume; returns `RveStatus` as a `u32`. Appended in ABI v7.
pub type RveAudioGroupVolumeFn =
    unsafe extern "C" fn(ctx: *mut c_void, group: u32, volume: f32) -> u32;

/// Object state code: the handle is dead, or it never named a live or pending object.
/// Returned by `RveHost::object_state`. Appended in ABI v9.
pub const RVE_OBJECT_DEAD: u32 = 0;
/// Object state code: the object was spawned in this phase and is not in the world yet.
pub const RVE_OBJECT_PENDING: u32 = 1;
/// Object state code: the object is in the world.
pub const RVE_OBJECT_ALIVE: u32 = 2;

/// Prefab state code: the path is not in the project prefab list.
/// Returned by `RveHost::prefab_state`. Appended in ABI v9.
pub const RVE_PREFAB_UNKNOWN: u32 = 0;
/// Prefab state code: a scene fast prefab, always resident.
pub const RVE_PREFAB_RESIDENT: u32 = 1;
/// Prefab state code: a heavy prefab that is not in memory.
pub const RVE_PREFAB_UNLOADED: u32 = 2;
/// Prefab state code: a heavy prefab whose load is in progress.
pub const RVE_PREFAB_LOADING: u32 = 3;
/// Prefab state code: a heavy prefab in memory.
pub const RVE_PREFAB_LOADED: u32 = 4;
/// Prefab state code: a heavy prefab whose unload is in progress.
pub const RVE_PREFAB_UNLOADING: u32 = 5;
/// Prefab state code: a heavy prefab whose load failed.
pub const RVE_PREFAB_FAILED: u32 = 6;

/// [`RveSpawnOptions::flags`] bit: `position` is set.
pub const RVE_SPAWN_HAS_POSITION: u32 = 1 << 0;
/// [`RveSpawnOptions::flags`] bit: `rotation_deg` is set.
pub const RVE_SPAWN_HAS_ROTATION: u32 = 1 << 1;
/// [`RveSpawnOptions::flags`] bit: `scale` is set.
pub const RVE_SPAWN_HAS_SCALE: u32 = 1 << 2;
/// [`RveSpawnOptions::flags`] bit: `velocity` is set; it applies only to a dynamic root.
pub const RVE_SPAWN_HAS_VELOCITY: u32 = 1 << 3;
/// [`RveSpawnOptions::flags`] bit: `parent` is set.
pub const RVE_SPAWN_HAS_PARENT: u32 = 1 << 4;
/// [`RveSpawnOptions::flags`] bit: `name` is set.
pub const RVE_SPAWN_HAS_NAME: u32 = 1 << 5;
/// [`RveSpawnOptions::flags`] bit: `id` is set.
pub const RVE_SPAWN_HAS_ID: u32 = 1 << 6;
/// Every known [`RveSpawnOptions::flags`] bit. The host refuses a spawn with any other bit set.
pub const RVE_SPAWN_KNOWN_FLAGS: u32 = RVE_SPAWN_HAS_ID
    | RVE_SPAWN_HAS_NAME
    | RVE_SPAWN_HAS_PARENT
    | RVE_SPAWN_HAS_VELOCITY
    | RVE_SPAWN_HAS_SCALE
    | RVE_SPAWN_HAS_ROTATION
    | RVE_SPAWN_HAS_POSITION;

/// Optional fields of one spawn request. Read only the fields whose presence bit is set in
/// `flags`; the others may hold any value. Appended in ABI v9.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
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

/// Spawns a prefab by project virtual path (without a leading slash). Returns the pending handle,
/// or zero when the host refuses. The options pointer may be null. Appended in ABI v9.
pub type RveSpawnFn =
    unsafe extern "C" fn(ctx: *mut c_void, prefab: RveStr, options: *const RveSpawnOptions) -> u64;
/// Queues an object subtree for removal; a positive delay is in seconds. Returns `false` for a
/// dead handle or a refused request. Appended in ABI v9.
pub type RveDestroyObjectFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, delay: f32) -> bool;
/// Returns one of the `RVE_OBJECT_*` state codes. Appended in ABI v9.
pub type RveObjectStateFn = unsafe extern "C" fn(ctx: *mut c_void, object: u64) -> u32;
/// Requests a heavy prefab load or unload by path; returns `false` when the host refuses.
/// Appended in ABI v9.
pub type RvePrefabRequestFn = unsafe extern "C" fn(ctx: *mut c_void, path: RveStr) -> bool;
/// Returns one of the `RVE_PREFAB_*` state codes for a prefab path. Appended in ABI v9.
pub type RvePrefabStateFn = unsafe extern "C" fn(ctx: *mut c_void, path: RveStr) -> u32;
/// Playback options for `animation_play`. Appended in ABI v10.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RvePlayAnimationParams {
    /// Crossfade duration in seconds; zero switches at once.
    pub fade: f32,
    /// `-1` keeps the component's default, `0` plays once, `1` loops.
    pub looping: i32,
    /// Motion that starts when this one finishes; an empty string means none.
    pub then: RveStr,
}

/// Starts a motion on one animated object; returns `RveStatus` as a `u32`. Appended in ABI v10.
pub type RveAnimationPlayFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    motion: RveStr,
    params: *const RvePlayAnimationParams,
) -> u32;
/// Sets a motion's manual weight with a fade; returns `RveStatus` as a `u32`. Appended in ABI v10.
pub type RveAnimationSetWeightFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    motion: RveStr,
    weight: f32,
    fade: f32,
) -> u32;
/// Sets one blend tree parameter; returns `RveStatus` as a `u32`. Appended in ABI v10.
pub type RveAnimationSetParameterFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, name: RveStr, value: f32) -> u32;
/// Sets the animator speed; returns `RveStatus` as a `u32`. Appended in ABI v10.
pub type RveAnimationSetSpeedFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, speed: f32) -> u32;
/// Stops every motion of one animated object; returns `RveStatus` as a `u32`. Appended in ABI v10.
pub type RveAnimationStopFn = unsafe extern "C" fn(ctx: *mut c_void, object: u64) -> u32;

/// Gamepad snapshot copied by [`RveGamepadStateFn`]. Button bits use [`GamepadButton`] codes and
/// axes use [`GamepadAxis`] codes. Appended in ABI v11.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveGamepadState {
    /// Non-zero when the slot (or any slot, for the aggregate) has a connected gamepad.
    pub connected: u32,
    /// Button bits held now.
    pub down: u32,
    /// Button bits that became held since the previous script update.
    pub pressed: u32,
    /// Button bits that became released since the previous script update.
    pub released: u32,
    /// Analog axis values in [`GamepadAxis`] code order.
    pub axes: [f32; 6],
}

/// Copies one gamepad snapshot. `pad` is 0 for the aggregate of all slots or 1..=4 for one slot.
/// Returns `false` and zeroes `out` for any other slot. Appended in ABI v11.
pub type RveGamepadStateFn =
    unsafe extern "C" fn(ctx: *mut c_void, pad: u32, out: *mut RveGamepadState) -> bool;

/// Queues one rumble request for `pad` (0 for every connected gamepad, 1..=4 for one slot).
/// Appended in ABI v11.
pub type RveGamepadRumbleFn =
    unsafe extern "C" fn(ctx: *mut c_void, pad: u32, strong: f32, weak: f32, seconds: f32) -> bool;

/// File extension of a pad preset played by [`RveGamepadPlayPresetFn`].
pub const PAD_PRESET_EXTENSION: &str = "rvepadpreset";

/// Pad family code in [`RveGamepadDevice::kind`]: no pad in the slot.
pub const RVE_PAD_KIND_NONE: u32 = 0;
/// Pad family code: a pad the engine drives only through its SDL mapping and capabilities.
pub const RVE_PAD_KIND_GENERIC: u32 = 1;
/// Pad family code: Xbox One or Xbox Series pad.
pub const RVE_PAD_KIND_XBOX: u32 = 2;
/// Pad family code: DualSense or DualSense Edge.
pub const RVE_PAD_KIND_DUALSENSE: u32 = 3;
/// Pad family code: Steam Deck built-in controls.
pub const RVE_PAD_KIND_STEAM_DECK: u32 = 4;

/// Capability bit in [`RveGamepadDevice::caps`]: two body motors.
pub const RVE_PAD_CAP_RUMBLE: u32 = 1 << 0;
/// Capability bit: motors in the triggers (Xbox impulse triggers).
pub const RVE_PAD_CAP_TRIGGER_RUMBLE: u32 = 1 << 1;
/// Capability bit: RGB light (DualSense light bar).
pub const RVE_PAD_CAP_LIGHT: u32 = 1 << 2;
/// Capability bit: player indicator lights (the five DualSense lights under the touchpad).
pub const RVE_PAD_CAP_PLAYER_LIGHTS: u32 = 1 << 3;
/// Capability bit: adaptive trigger resistance (DualSense).
pub const RVE_PAD_CAP_ADAPTIVE_TRIGGERS: u32 = 1 << 4;
/// Capability bit: touchpad with finger positions.
pub const RVE_PAD_CAP_TOUCHPAD: u32 = 1 << 5;

/// Number of touchpad fingers in [`RveGamepadDevice::touch`].
pub const RVE_PAD_TOUCH_FINGERS: usize = 2;
/// Number of trigger zones of an adaptive trigger, from released (0) to fully pulled (9).
pub const RVE_TRIGGER_ZONES: usize = 10;
/// Mask of the five player lights, left to right in bits 0..=4.
pub const RVE_PLAYER_LIGHTS_MASK: u32 = 0x1F;

/// Trigger code: left trigger.
pub const RVE_TRIGGER_LEFT: u32 = 0;
/// Trigger code: right trigger.
pub const RVE_TRIGGER_RIGHT: u32 = 1;

/// Trigger effect mode in [`RveTriggerEffect::mode`]: no resistance.
pub const RVE_TRIGGER_EFFECT_OFF: u32 = 0;
/// Trigger effect mode: constant resistance from `start`.
pub const RVE_TRIGGER_EFFECT_FEEDBACK: u32 = 1;
/// Trigger effect mode: resistance between `start` and `end` that gives way past `end`.
pub const RVE_TRIGGER_EFFECT_WEAPON: u32 = 2;
/// Trigger effect mode: vibration from `start` with `strength` and `frequency`.
pub const RVE_TRIGGER_EFFECT_VIBRATION: u32 = 3;
/// Trigger effect mode: one force per zone in `zones`.
pub const RVE_TRIGGER_EFFECT_ZONES: u32 = 4;

/// One touchpad finger. `x` grows to the right and `y` downwards, both in [0, 1]. Appended in
/// ABI v33.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveGamepadTouch {
    /// Non-zero while the finger touches the pad.
    pub down: u32,
    pub x: f32,
    pub y: f32,
}

/// Kind, capabilities and touchpad of one slot, copied by [`RveGamepadDeviceFn`]. Appended in
/// ABI v33.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveGamepadDevice {
    /// `RVE_PAD_KIND_*` code.
    pub kind: u32,
    /// `RVE_PAD_CAP_*` bits.
    pub caps: u32,
    pub touch: [RveGamepadTouch; RVE_PAD_TOUCH_FINGERS],
}

/// Adaptive trigger effect passed to [`RveGamepadSetTriggerEffectFn`]. Zones count trigger travel
/// 0..=9; `strength` is 1..=8; `frequency` is in Hz (1..=255); `zones` holds 0..=8 per zone.
/// Fields a mode does not use are ignored and out-of-range values are clamped. Appended in ABI v33.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveTriggerEffect {
    /// `RVE_TRIGGER_EFFECT_*` code.
    pub mode: u32,
    pub start: u32,
    pub end: u32,
    pub strength: u32,
    pub frequency: u32,
    pub zones: [u8; RVE_TRIGGER_ZONES],
}

/// Pad family reported by [`RveGamepadDevice::kind`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum GamepadKind {
    /// No pad in the slot.
    #[default]
    None,
    Generic,
    Xbox,
    DualSense,
    SteamDeck,
}

impl GamepadKind {
    /// Every kind in code order.
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Generic,
        Self::Xbox,
        Self::DualSense,
        Self::SteamDeck,
    ];

    /// Returns the `RVE_PAD_KIND_*` code.
    pub const fn code(self) -> u32 {
        match self {
            Self::None => RVE_PAD_KIND_NONE,
            Self::Generic => RVE_PAD_KIND_GENERIC,
            Self::Xbox => RVE_PAD_KIND_XBOX,
            Self::DualSense => RVE_PAD_KIND_DUALSENSE,
            Self::SteamDeck => RVE_PAD_KIND_STEAM_DECK,
        }
    }

    /// Converts an `RVE_PAD_KIND_*` code; unknown codes give `None`.
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.code() == code)
    }

    /// Returns the stable kind name used by Lua and pad presets.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Generic => "Generic",
            Self::Xbox => "Xbox",
            Self::DualSense => "DualSense",
            Self::SteamDeck => "SteamDeck",
        }
    }

    /// Converts a stable kind name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Stable names of the `RVE_PAD_CAP_*` bits, used by Lua and pad presets.
pub const RVE_PAD_CAP_NAMES: [(&str, u32); 6] = [
    ("Rumble", RVE_PAD_CAP_RUMBLE),
    ("TriggerRumble", RVE_PAD_CAP_TRIGGER_RUMBLE),
    ("Light", RVE_PAD_CAP_LIGHT),
    ("PlayerLights", RVE_PAD_CAP_PLAYER_LIGHTS),
    ("AdaptiveTriggers", RVE_PAD_CAP_ADAPTIVE_TRIGGERS),
    ("Touchpad", RVE_PAD_CAP_TOUCHPAD),
];

/// Left or right trigger of a gamepad.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GamepadTrigger {
    Left,
    Right,
}

impl GamepadTrigger {
    /// Returns the `RVE_TRIGGER_*` code.
    pub const fn code(self) -> u32 {
        match self {
            Self::Left => RVE_TRIGGER_LEFT,
            Self::Right => RVE_TRIGGER_RIGHT,
        }
    }

    /// Converts an `RVE_TRIGGER_*` code.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            RVE_TRIGGER_LEFT => Some(Self::Left),
            RVE_TRIGGER_RIGHT => Some(Self::Right),
            _ => None,
        }
    }

    /// Converts `"Left"` or `"Right"`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Left" => Some(Self::Left),
            "Right" => Some(Self::Right),
            _ => None,
        }
    }
}

/// Adaptive trigger effect. Zones count trigger travel 0..=9; `strength` is 1..=8; `frequency`
/// is in Hz (1..=255); a zone value of 0 in `Zones` means no force. The host clamps values out of
/// range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum GamepadTriggerEffect {
    /// No resistance.
    #[default]
    Off,
    /// Constant resistance from zone `start` to the end of travel.
    Feedback { start: u8, strength: u8 },
    /// Resistance between `start` (2..=7) and `end` (start+1..=8) that gives way past `end`.
    Weapon { start: u8, end: u8, strength: u8 },
    /// Vibration from zone `start` to the end of travel.
    Vibration {
        start: u8,
        strength: u8,
        frequency: u8,
    },
    /// Resistance profile with one force per zone.
    Zones { zones: [u8; RVE_TRIGGER_ZONES] },
}

impl GamepadTriggerEffect {
    /// Converts to the C layout.
    pub fn to_abi(self) -> RveTriggerEffect {
        let mut abi = RveTriggerEffect::default();
        match self {
            Self::Off => abi.mode = RVE_TRIGGER_EFFECT_OFF,
            Self::Feedback { start, strength } => {
                abi.mode = RVE_TRIGGER_EFFECT_FEEDBACK;
                abi.start = start.into();
                abi.strength = strength.into();
            }
            Self::Weapon {
                start,
                end,
                strength,
            } => {
                abi.mode = RVE_TRIGGER_EFFECT_WEAPON;
                abi.start = start.into();
                abi.end = end.into();
                abi.strength = strength.into();
            }
            Self::Vibration {
                start,
                strength,
                frequency,
            } => {
                abi.mode = RVE_TRIGGER_EFFECT_VIBRATION;
                abi.start = start.into();
                abi.strength = strength.into();
                abi.frequency = frequency.into();
            }
            Self::Zones { zones } => {
                abi.mode = RVE_TRIGGER_EFFECT_ZONES;
                abi.zones = zones;
            }
        }
        abi
    }

    /// Converts from the C layout, saturating fields to `u8`. An unknown mode gives `None`.
    pub fn from_abi(abi: &RveTriggerEffect) -> Option<Self> {
        let byte = |value: u32| u8::try_from(value).unwrap_or(u8::MAX);
        Some(match abi.mode {
            RVE_TRIGGER_EFFECT_OFF => Self::Off,
            RVE_TRIGGER_EFFECT_FEEDBACK => Self::Feedback {
                start: byte(abi.start),
                strength: byte(abi.strength),
            },
            RVE_TRIGGER_EFFECT_WEAPON => Self::Weapon {
                start: byte(abi.start),
                end: byte(abi.end),
                strength: byte(abi.strength),
            },
            RVE_TRIGGER_EFFECT_VIBRATION => Self::Vibration {
                start: byte(abi.start),
                strength: byte(abi.strength),
                frequency: byte(abi.frequency),
            },
            RVE_TRIGGER_EFFECT_ZONES => Self::Zones { zones: abi.zones },
            _ => return None,
        })
    }

    /// Returns the stable mode name used by Lua and pad presets.
    pub const fn mode_name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Feedback { .. } => "Feedback",
            Self::Weapon { .. } => "Weapon",
            Self::Vibration { .. } => "Vibration",
            Self::Zones { .. } => "Zones",
        }
    }
}

/// Copies the device of slot `pad` (1..=4). Returns `false` and zeroes `out` for an empty or
/// unknown slot. Appended in ABI v33.
pub type RveGamepadDeviceFn =
    unsafe extern "C" fn(ctx: *mut c_void, pad: u32, out: *mut RveGamepadDevice) -> bool;
/// Queues trigger motor rumble for `pad` (0 for every slot). Appended in ABI v33.
pub type RveGamepadRumbleTriggersFn =
    unsafe extern "C" fn(ctx: *mut c_void, pad: u32, left: f32, right: f32, seconds: f32) -> bool;
/// Queues a light colour for `pad` (0 for every slot) with channels in [0, 1]. Non-zero
/// `restore` returns the slot to its default colour and ignores the channels. Appended in ABI v33.
pub type RveGamepadSetLightFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    pad: u32,
    red: f32,
    green: f32,
    blue: f32,
    restore: u32,
) -> bool;
/// Queues the player lights in `mask` (bits 0..=4) for `pad` (0 for every slot). Non-zero
/// `restore` returns the slot to its default lights. Appended in ABI v33.
pub type RveGamepadSetPlayerLightsFn =
    unsafe extern "C" fn(ctx: *mut c_void, pad: u32, mask: u32, restore: u32) -> bool;
/// Queues an adaptive trigger effect for `pad` (0 for every slot) on `trigger`
/// (`RVE_TRIGGER_*`). Appended in ABI v33.
pub type RveGamepadSetTriggerEffectFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    pad: u32,
    trigger: u32,
    effect: *const RveTriggerEffect,
) -> bool;
/// Queues a `.rvepadpreset` by project virtual path for `pad` (0 for every slot). Appended in
/// ABI v33.
pub type RveGamepadPlayPresetFn =
    unsafe extern "C" fn(ctx: *mut c_void, pad: u32, path: RveStr) -> bool;
/// Queues a stop of the preset playing on `pad` (0 for every slot). Appended in ABI v33.
pub type RveGamepadStopPresetFn = unsafe extern "C" fn(ctx: *mut c_void, pad: u32) -> bool;
/// Network mode code returned by [`RveHost::net_mode`]: no network.
pub const RVE_NET_MODE_OFFLINE: u32 = 0;
/// Network mode code: listen server, which also has a local client.
pub const RVE_NET_MODE_HOST: u32 = 1;
/// Network mode code: dedicated server.
pub const RVE_NET_MODE_SERVER: u32 = 2;
/// Network mode code: client connected to a server.
pub const RVE_NET_MODE_CLIENT: u32 = 3;

/// Message target code: the server.
pub const RVE_NET_TARGET_SERVER: u32 = 0;
/// Message target code: every connected peer.
pub const RVE_NET_TARGET_ALL: u32 = 1;
/// Message target code: the peer whose number is passed next to the code.
pub const RVE_NET_TARGET_PEER: u32 = 2;

/// Network status code: the request was accepted.
pub const RVE_NET_OK: u32 = 0;
/// Network status code: the host refused the request in the current phase or state.
pub const RVE_NET_REJECTED: u32 = 1;
/// Network status code: the arguments violate the message or peer limits.
pub const RVE_NET_INVALID_INPUT: u32 = 2;

/// Net event kind: a message from a peer. Also sets `value`.
pub const RVE_NET_EVENT_MESSAGE: u32 = 0;
/// Net event kind: a peer connected.
pub const RVE_NET_EVENT_PEER_CONNECTED: u32 = 1;
/// Net event kind: a peer disconnected; `reason` is set.
pub const RVE_NET_EVENT_PEER_DISCONNECTED: u32 = 2;

/// Returns one of the `RVE_NET_MODE_*` codes.
pub type RveNetModeFn = unsafe extern "C" fn(ctx: *mut c_void) -> u32;
/// Returns the local peer number.
pub type RveNetLocalPeerFn = unsafe extern "C" fn(ctx: *mut c_void) -> u32;
/// Copies up to `capacity` remote peer numbers into `out` and writes the total count to
/// `count`. A guest may call it with zero capacity to learn the count first.
pub type RveNetPeersFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    out: *mut u32,
    capacity: usize,
    count: *mut usize,
) -> bool;
/// Stages a message for `target_kind` (`RVE_NET_TARGET_*`) and `peer`; returns `RVE_NET_*`.
pub type RveNetSendFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    target_kind: u32,
    peer: u32,
    name: RveStr,
    value: *const RveValue,
    reliable: bool,
) -> u32;
/// Copies one object's network number into `out`; returns false when it has no identity.
pub type RveNetObjectIdFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut u32) -> bool;
/// Writes one object's network boolean into `out`; returns false when the object is unavailable.
pub type RveNetObjectBoolFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut bool) -> bool;
/// Stages the owner of one object; returns `RVE_NET_*`.
pub type RveNetObjectSetOwnerFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, peer: u32) -> u32;
/// Stages a message for the same object on the other side; returns `RVE_NET_*`.
pub type RveNetObjectSendFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    target_kind: u32,
    peer: u32,
    name: RveStr,
    value: *const RveValue,
    reliable: bool,
) -> u32;

/// Результат UI-вызова хоста: `RVE_UI_OK`, `RVE_UI_REJECTED` или `RVE_UI_INVALID_INPUT`.
pub const RVE_UI_OK: u32 = 0;
/// Хост отказал: устаревший хендл, неподдерживаемое свойство или запись запрещена в этой фазе.
pub const RVE_UI_REJECTED: u32 = 1;
/// Значение не подходит: не конечное число, неверный индекс, объявленная картинка не найдена.
pub const RVE_UI_INVALID_INPUT: u32 = 2;

/// Свойства канваса; передаются в `ui_get`/`ui_set` с элементом `0`.
pub const RVE_UI_PROP_CANVAS_VISIBLE: u32 = 0;
/// Слой канваса (`i64` в значении, хост проверяет диапазон `i32`).
pub const RVE_UI_PROP_CANVAS_LAYER: u32 = 1;
/// Текст `Text` или `InputField`.
pub const RVE_UI_PROP_TEXT: u32 = 2;
/// Значение элемента: число, флаг, индекс выпадающего списка (с нуля) или текст.
pub const RVE_UI_PROP_VALUE: u32 = 3;
pub const RVE_UI_PROP_VISIBLE: u32 = 4;
pub const RVE_UI_PROP_INTERACTABLE: u32 = 5;
/// Цвет элемента в `RveUiValue::color`.
pub const RVE_UI_PROP_COLOR: u32 = 6;

/// Вид значения в [`RveUiValue::kind`]; `NONE` означает отсутствие значения в событии.
pub const RVE_UI_VALUE_NONE: u32 = 0;
pub const RVE_UI_VALUE_NUMBER: u32 = 1;
pub const RVE_UI_VALUE_BOOL: u32 = 2;
pub const RVE_UI_VALUE_INDEX: u32 = 3;
pub const RVE_UI_VALUE_TEXT: u32 = 4;
pub const RVE_UI_VALUE_COLOR: u32 = 5;
/// Integer payload for the canvas layer.
pub const RVE_UI_VALUE_INTEGER: u32 = 6;

/// Вид события UI в [`RveUiEvent::kind`].
pub const RVE_UI_EVENT_CLICK: u32 = 0;
pub const RVE_UI_EVENT_VALUE_CHANGED: u32 = 1;
pub const RVE_UI_EVENT_SUBMIT: u32 = 2;
pub const RVE_UI_EVENT_CANCEL: u32 = 3;
pub const RVE_UI_EVENT_FOCUS: u32 = 4;
pub const RVE_UI_EVENT_BLUR: u32 = 5;
pub const RVE_UI_EVENT_HOVER_ENTER: u32 = 6;
pub const RVE_UI_EVENT_HOVER_EXIT: u32 = 7;

/// Значение элемента или свойства канваса. Индекс выпадающего списка считается с нуля.
/// Строка заимствована: хост или гость владеют её памятью только на время вызова.
#[repr(C)]
#[derive(Clone, Copy)]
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

/// Прямоугольник элемента: якоря, pivot и смещения в единицах канваса.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RveUiRect {
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    pub offset_min: [f32; 2],
    pub offset_max: [f32; 2],
}

/// Событие UI, доставляемое `on_ui_event`. Строки и значение действительны только для callback.
#[repr(C)]
#[derive(Clone, Copy)]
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

/// Opens a preloaded `.rveui` document owned by the calling object; `out` receives the canvas.
pub type RveUiOpenFn = unsafe extern "C" fn(ctx: *mut c_void, path: RveStr, out: *mut u64) -> u32;
/// Closes a canvas at commit; returns `RVE_UI_*`.
pub type RveUiCloseFn = unsafe extern "C" fn(ctx: *mut c_void, canvas: u64) -> u32;
/// Writes the canvas of an object's `ui_canvas` component; false when there is none.
pub type RveUiObjectCanvasFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut u64) -> bool;
/// Writes the focused element; false when nothing has focus.
pub type RveUiFocusedFn =
    unsafe extern "C" fn(ctx: *mut c_void, canvas: *mut u64, element: *mut u32) -> bool;
/// Whether the pointer was over interactive UI on the last update.
pub type RveUiPointerOverFn = unsafe extern "C" fn(ctx: *mut c_void) -> bool;
/// Writes the element index with this identifier; false when the canvas has no such element.
pub type RveUiFindFn =
    unsafe extern "C" fn(ctx: *mut c_void, canvas: u64, id: RveStr, out: *mut u32) -> bool;
/// Reads a canvas or element property into `out`.
pub type RveUiGetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    canvas: u64,
    element: u32,
    property: u32,
    out: *mut RveUiValue,
) -> u32;
/// Writes a canvas or element property from `value`.
pub type RveUiSetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    canvas: u64,
    element: u32,
    property: u32,
    value: *const RveUiValue,
) -> u32;
/// Reads an element rectangle into `out`.
pub type RveUiGetRectFn =
    unsafe extern "C" fn(ctx: *mut c_void, canvas: u64, element: u32, out: *mut RveUiRect) -> u32;
/// Writes an element rectangle.
pub type RveUiSetRectFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    canvas: u64,
    element: u32,
    rect: *const RveUiRect,
) -> u32;
/// Replaces the options of a dropdown; `options` holds `count` borrowed strings.
pub type RveUiSetOptionsFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    canvas: u64,
    element: u32,
    options: *const RveStr,
    count: usize,
) -> u32;
/// Sets the image of an `Image` or `Button` element to a declared `.png` path.
pub type RveUiSetImageFn =
    unsafe extern "C" fn(ctx: *mut c_void, canvas: u64, element: u32, path: RveStr) -> u32;
/// Moves focus to a focusable element.
pub type RveUiFocusFn = unsafe extern "C" fn(ctx: *mut c_void, canvas: u64, element: u32) -> u32;
/// Writes the current UI language as a call-scoped string value; `false` without project string
/// tables. Appended in ABI v27.
pub type RveUiLanguageFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut RveValue) -> bool;
/// Switches the UI language of every canvas; returns an `RVE_UI_*` status. Appended in ABI v27.
pub type RveUiSetLanguageFn = unsafe extern "C" fn(ctx: *mut c_void, language: RveStr) -> u32;
/// Guest `on_ui_event` callback.
pub type RveUiEventFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    event: RveUiEvent,
) -> RveStatus;

/// Runtime wind: direction in degrees, strength in m/s, gust strength 0..=1, frequency in Hz.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveWind {
    pub direction: f32,
    pub strength: f32,
    pub gust_strength: f32,
    pub gust_frequency: f32,
}

/// Host functions available during one guest call. The value is call-scoped and thread-local.
#[repr(C)]
pub struct RveHost {
    /// Opaque call-scoped host context passed back to every callback.
    pub ctx: *mut c_void,
    /// Time snapshot for the current lifecycle phase.
    pub time: RveTime,
    /// Current object's handle, encoded as `(generation << 32) | (index + 1)`. The generation
    /// keeps a stale handle from matching a reused slot; zero means no object.
    pub self_object: u64,
    /// Host error-reporting callback.
    pub set_error: RveSetErrorFn,
    /// Host logging callback.
    pub log: RveLogFn,
    /// Object lookup callback.
    pub find_object: RveFindObjectFn,
    /// Object-id callback.
    pub object_id: RveObjectStringFn,
    /// Object-name callback.
    pub object_name: RveObjectStringFn,
    /// Local-transform read callback.
    pub get_local: RveGetLocalFn,
    /// Local-transform write callback.
    pub set_local: RveSetLocalFn,
    /// World-matrix callback.
    pub world_matrix: RveWorldMatrixFn,
    /// Message-send callback.
    pub send: RveSendFn,
    /// Message-broadcast callback.
    pub broadcast: RveBroadcastFn,
    /// Key-state callback.
    pub key_state: RveKeyStateFn,
    /// Mouse-button-state callback.
    pub mouse_button_state: RveMouseButtonStateFn,
    /// Cursor-position callback.
    pub cursor_position: RveInputVectorFn,
    /// Mouse-delta callback.
    pub mouse_delta: RveInputVectorFn,
    /// Wheel-delta callback.
    pub wheel_delta: RveInputVectorFn,
    /// Camera-settings callbacks are appended in ABI v2; `None` marks an unavailable callback.
    pub get_camera_settings: Option<RveGetCameraSettingsFn>,
    /// Stages one object's camera settings; present in ABI v2.
    pub set_camera_settings: Option<RveSetCameraSettingsFn>,
    /// Returns the active camera; present in ABI v2.
    pub active_camera: Option<RveActiveCameraFn>,
    /// Stages the active camera selection; present in ABI v2.
    pub set_active_camera: Option<RveSetActiveCameraFn>,
    /// Registers a command owned by the active script; appended in ABI v4.
    pub register_command: Option<RveRegisterCommandFn>,
    /// Unregisters a command owned by the active script; appended in ABI v4.
    pub unregister_command: Option<RveUnregisterCommandFn>,
    /// Reads button action flags; appended in ABI v5.
    pub action_state: Option<RveActionStateFn>,
    /// Reads an axis or vector2 value; appended in ABI v5.
    pub action_value: Option<RveActionValueFn>,
    /// Copies the active input context name; appended in ABI v5.
    pub input_context: Option<RveInputContextFn>,
    /// Stages an input context change; appended in ABI v5.
    pub set_input_context: Option<RveSetInputContextFn>,
    /// Stages one action binding replacement; appended in ABI v5.
    pub rebind_action: Option<RveRebindActionFn>,
    /// Iterates one action binding slot; appended in ABI v5.
    pub action_binding: Option<RveActionBindingFn>,
    /// Stages resetting bindings; appended in ABI v5.
    pub reset_bindings: Option<RveResetBindingsFn>,
    /// Optional physics callbacks appended in ABI v6.
    pub raycast: Option<RvePhysicsRaycastFn>,
    pub get_velocity: Option<RvePhysicsVectorFn>,
    pub set_velocity: Option<RvePhysicsSetVectorFn>,
    pub add_impulse: Option<RvePhysicsSetVectorFn>,
    pub add_force: Option<RvePhysicsSetVectorFn>,
    pub move_character: Option<RvePhysicsMoveCharacterFn>,
    pub is_grounded: Option<RvePhysicsBoolFn>,
    pub set_collider_enabled: Option<RvePhysicsSetBoolFn>,
    pub is_collider_enabled: Option<RvePhysicsBoolFn>,
    /// Audio callbacks appended in ABI v7; `None` marks an unavailable callback.
    pub audio_play_source: Option<RveAudioObjectFn>,
    pub audio_stop_source: Option<RveAudioObjectFn>,
    pub audio_set_source_volume: Option<RveAudioObjectVolumeFn>,
    pub audio_play_clip: Option<RveAudioPlayClipFn>,
    pub audio_stop_voice: Option<RveAudioVoiceFn>,
    pub audio_set_group_volume: Option<RveAudioGroupVolumeFn>,
    /// Copies the cursor state applied by the host; appended in ABI v8.
    pub cursor_state: Option<RveCursorStateFn>,
    /// Stages cursor visibility; appended in ABI v8.
    pub set_cursor_visible: Option<RveSetCursorFn>,
    /// Stages cursor locking; appended in ABI v8.
    pub set_cursor_locked: Option<RveSetCursorFn>,
    /// Spawn, destroy, object-state and prefab callbacks appended in ABI v9; `None` marks an
    /// unavailable callback.
    pub spawn: Option<RveSpawnFn>,
    pub destroy: Option<RveDestroyObjectFn>,
    pub object_state: Option<RveObjectStateFn>,
    pub prefab_load: Option<RvePrefabRequestFn>,
    pub prefab_unload: Option<RvePrefabRequestFn>,
    pub prefab_state: Option<RvePrefabStateFn>,
    /// Animation callbacks appended in ABI v10; `None` marks an unavailable callback.
    pub animation_play: Option<RveAnimationPlayFn>,
    pub animation_set_weight: Option<RveAnimationSetWeightFn>,
    pub animation_set_parameter: Option<RveAnimationSetParameterFn>,
    pub animation_set_speed: Option<RveAnimationSetSpeedFn>,
    pub animation_stop: Option<RveAnimationStopFn>,
    /// Gamepad state and rumble callbacks appended in ABI v11; `None` marks an unavailable callback.
    pub gamepad_state: Option<RveGamepadStateFn>,
    pub gamepad_rumble: Option<RveGamepadRumbleFn>,
    /// Copies one camera's post-process settings; appended in ABI v12.
    pub get_post_process: Option<RveGetPostProcessFn>,
    /// Stages one camera's post-process settings; appended in ABI v12.
    pub set_post_process: Option<RveSetPostProcessFn>,
    /// Network callbacks appended in ABI v13; `None` marks an unavailable callback.
    pub net_mode: Option<RveNetModeFn>,
    pub net_local_peer: Option<RveNetLocalPeerFn>,
    pub net_peers: Option<RveNetPeersFn>,
    pub net_send: Option<RveNetSendFn>,
    pub net_object_id: Option<RveNetObjectIdFn>,
    pub net_object_owner: Option<RveNetObjectIdFn>,
    pub net_object_is_owner: Option<RveNetObjectBoolFn>,
    pub net_object_has_authority: Option<RveNetObjectBoolFn>,
    pub net_object_set_owner: Option<RveNetObjectSetOwnerFn>,
    pub net_object_send: Option<RveNetObjectSendFn>,
    /// Screen shader callbacks appended in ABI v14; `None` marks an unavailable callback.
    pub screen_shader_count: Option<RveScreenShaderCountFn>,
    pub get_screen_shader: Option<RveGetScreenShaderFn>,
    pub set_screen_shader: Option<RveSetScreenShaderFn>,
    /// UI callbacks appended in ABI v16; None on hosts without the game UI.
    pub ui_open: Option<RveUiOpenFn>,
    pub ui_close: Option<RveUiCloseFn>,
    pub ui_object_canvas: Option<RveUiObjectCanvasFn>,
    pub ui_focused: Option<RveUiFocusedFn>,
    pub ui_pointer_over: Option<RveUiPointerOverFn>,
    pub ui_find: Option<RveUiFindFn>,
    pub ui_get: Option<RveUiGetFn>,
    pub ui_set: Option<RveUiSetFn>,
    pub ui_get_rect: Option<RveUiGetRectFn>,
    pub ui_set_rect: Option<RveUiSetRectFn>,
    pub ui_set_options: Option<RveUiSetOptionsFn>,
    pub ui_set_image: Option<RveUiSetImageFn>,
    pub ui_focus: Option<RveUiFocusFn>,
    /// Hierarchy, activity, tag, layer and script-enable callbacks appended after the UI tail in ABI v17.
    /// None marks an unavailable callback.
    pub object_set_active: Option<RveObjectSetActiveFn>,
    pub object_is_active: Option<RveObjectBoolQueryFn>,
    pub object_active_in_hierarchy: Option<RveObjectBoolQueryFn>,
    pub object_parent: Option<RveObjectParentFn>,
    pub object_set_parent: Option<RveObjectSetParentFn>,
    pub object_children: Option<RveObjectListFn>,
    pub object_world_position: Option<RveObjectVec3QueryFn>,
    pub object_set_world_position: Option<RveObjectSetVec3Fn>,
    pub object_world_rotation: Option<RveObjectVec3QueryFn>,
    pub object_set_world_rotation: Option<RveObjectSetVec3Fn>,
    pub object_tag: Option<RveObjectStrQueryFn>,
    pub object_set_tag: Option<RveObjectSetStrFn>,
    pub object_layer: Option<RveObjectLayerQueryFn>,
    pub object_set_layer: Option<RveObjectSetLayerFn>,
    pub object_has_component: Option<RveObjectHasComponentFn>,
    pub find_objects_by_name: Option<RveFindObjectsFn>,
    pub find_objects_by_tag: Option<RveFindObjectsFn>,
    pub script_set_enabled: Option<RveScriptSetEnabledFn>,
    pub script_enabled: Option<RveScriptEnabledFn>,
    /// Runtime physics component, character, overlap and cast callbacks appended in ABI v18;
    /// `None` marks an unavailable callback.
    pub physics_get_collider: Option<RvePhysicsGetColliderFn>,
    pub physics_set_collider: Option<RvePhysicsSetColliderFn>,
    pub physics_get_rigid_body: Option<RvePhysicsGetRigidBodyFn>,
    pub physics_set_rigid_body: Option<RvePhysicsSetRigidBodyFn>,
    pub physics_get_controller: Option<RvePhysicsGetControllerFn>,
    pub physics_set_controller: Option<RvePhysicsSetControllerFn>,
    pub physics_simple_move: Option<RvePhysicsSimpleMoveFn>,
    pub physics_jump: Option<RvePhysicsBoolFn>,
    pub physics_vertical_velocity: Option<RvePhysicsFloatFn>,
    pub physics_overlaps: Option<RveObjectListFn>,
    pub physics_overlap: Option<RvePhysicsOverlapFn>,
    pub physics_raycast_all: Option<RvePhysicsRaycastAllFn>,
    pub physics_shape_cast: Option<RvePhysicsShapeCastFn>,
    /// Light, mesh renderer, particle, environment, LOD, audio source and voice callbacks appended
    /// in ABI v19; `None` marks an unavailable callback.
    pub light_get: Option<RveLightGetFn>,
    pub light_set: Option<RveLightSetFn>,
    pub mesh_get_visible: Option<RveObjectBoolQueryFn>,
    pub mesh_set_visible: Option<RveObjectSetBoolFn>,
    pub mesh_set_material_params: Option<RveMeshSetMaterialParamsFn>,
    pub particles_get_playing: Option<RveObjectBoolQueryFn>,
    pub particles_set_playing: Option<RveObjectSetBoolFn>,
    pub particles_command: Option<RveParticlesCommandFn>,
    pub environment_get: Option<RveEnvironmentGetFn>,
    pub environment_set: Option<RveEnvironmentSetFn>,
    pub lod_get: Option<RveLodGetFn>,
    pub lod_set: Option<RveLodSetFn>,
    pub audio_get_source: Option<RveAudioGetSourceFn>,
    pub audio_set_source: Option<RveAudioSetSourceFn>,
    pub audio_play_clip_ex: Option<RveAudioPlayClipExFn>,
    pub audio_set_voice_position: Option<RveAudioSetVoicePositionFn>,
    /// Replaces the material of every mesh part with a `.rvemat` declared in the scene; appended
    /// in ABI v19 after the audio callbacks.
    pub mesh_set_material_path: Option<RveMeshSetMaterialPathFn>,
    /// Full scaled and unscaled time snapshot appended in ABI v20.
    pub script_time: RveScriptTime,
    /// Stages a finite nonnegative time scale for the next frame; appended in ABI v20.
    pub set_time_scale: Option<RveSetTimeScaleFn>,
    /// Schedules a script-owned timer; a zero repeat interval denotes a one-shot timer.
    pub schedule_timer: Option<RveScheduleTimerFn>,
    /// Cancels a timer owned by the calling script.
    pub cancel_timer: Option<RveCancelTimerFn>,
    /// Reads a save value; returned strings and nested arrays remain valid for the guest callback.
    pub save_get: Option<RveSaveGetFn>,
    /// Stages a save value for the current script transaction.
    pub save_set: Option<RveSaveSetFn>,
    /// Stages removal of one save key.
    pub save_delete: Option<RveSaveKeyFn>,
    /// Checks whether a save key is present.
    pub save_has: Option<RveSaveKeyFn>,
    /// Copies sorted save keys into the caller's string array.
    pub save_keys: Option<RveSaveKeysFn>,
    /// Requests an atomic save flush at successful transaction commit.
    pub save_flush: Option<RveSaveFlushFn>,
    /// Reads or stages the root object's keep-on-load flag; appended in ABI v21.
    pub object_keep_on_load: Option<RveObjectBoolQueryFn>,
    pub object_set_keep_on_load: Option<RveObjectSetBoolFn>,
    /// Finds a script instance on an object by key (virtual path or heavy name); appended in ABI v22.
    pub object_script: Option<RveObjectScriptFn>,
    /// Reads a declared property of a script instance found by [`Self::object_script`].
    pub script_ref_get: Option<RveScriptRefGetFn>,
    /// Validates and stages a declared property write of another script instance.
    pub script_ref_set: Option<RveScriptRefSetFn>,
    /// Sends a message only to the chosen script instance.
    pub script_ref_send: Option<RveScriptRefSetFn>,
    /// Reads the enabled flag of a script instance found by [`Self::object_script`].
    pub script_ref_enabled: Option<RveObjectBoolQueryFn>,
    /// Stages the enabled flag of a script instance found by [`Self::object_script`].
    pub script_ref_set_enabled: Option<RveObjectSetBoolFn>,
    /// Requests loading a project scene at the end of the frame; the path must be enabled in the project. Appended in ABI v22.
    pub scene_load: Option<RveSceneLoadFn>,
    /// Writes the current scene name as a call-scoped string value. Appended in ABI v22.
    pub scene_current: Option<RveSceneCurrentFn>,
    /// Requests graceful application shutdown; appended in ABI v23.
    pub app_quit: Option<RveAppQuitFn>,
    /// Reads whether the window is in borderless fullscreen. Appended in ABI v24.
    pub window_fullscreen: Option<RveWindowFullscreenFn>,
    /// Stages a borderless fullscreen change for the end of the frame. Appended in ABI v24.
    pub window_set_fullscreen: Option<RveWindowSetFullscreenFn>,
    /// Stages a PNG screenshot of the window; an empty path selects the default folder.
    /// Appended in ABI v24.
    pub window_screenshot: Option<RveWindowScreenshotFn>,
    /// Stages a system file dialog and writes its nonzero id. Appended in ABI v24.
    pub file_dialog_open: Option<RveFileDialogOpenFn>,
    /// Reads a file dialog result by id. Appended in ABI v24.
    pub file_dialog_poll: Option<RveFileDialogPollFn>,
    /// Host request to abandon the running callback, read atomically by the guest: one byte, zero
    /// while the callback may continue. Null when the host never interrupts. Appended in ABI v25.
    pub interrupt: *const AtomicBool,
    /// Stops an object's audio source voice with a fade in seconds. Appended in ABI v26.
    pub audio_stop_source_fade: Option<RveAudioObjectFadeFn>,
    /// Stops a clip voice with a fade in seconds. Appended in ABI v26.
    pub audio_stop_voice_fade: Option<RveAudioVoiceFadeFn>,
    /// Sets one audio group's filters and reverb. Appended in ABI v26.
    pub audio_set_group_effects: Option<RveAudioGroupEffectsFn>,
    /// `audio_play_clip_ex` with streaming and fade-in options. Appended in ABI v26.
    pub audio_play_clip_playback: Option<RveAudioPlayClipPlaybackFn>,
    /// Reads an audio source's streaming and fade-in settings. Appended in ABI v26.
    pub audio_get_source_playback: Option<RveAudioGetPlaybackFn>,
    /// Writes an audio source's streaming and fade-in settings. Appended in ABI v26.
    pub audio_set_source_playback: Option<RveAudioSetPlaybackFn>,
    /// Reads the current UI language. Appended in ABI v27.
    pub ui_language: Option<RveUiLanguageFn>,
    /// Switches the UI language. Appended in ABI v27.
    pub ui_set_language: Option<RveUiSetLanguageFn>,
    /// Sets one live `.rvesound` parameter; appended in ABI v29.
    pub audio_set_param: Option<RveAudioSetParamFn>,
    /// Activates a `.rvemix` and writes its script-visible id; appended in ABI v29.
    pub audio_push_mix: Option<RveAudioPushMixFn>,
    /// Removes a previously pushed mix id; appended in ABI v29.
    pub audio_pop_mix: Option<RveAudioPopMixFn>,
    /// Starts a clip with playback and initial `.rvesound` parameters; appended in ABI v29.
    pub audio_play_clip_params: Option<RveAudioPlayClipParamsFn>,
    /// Visits an audio source's initial `.rvesound` parameters; appended in ABI v29.
    pub audio_get_source_params: Option<RveAudioGetSourceParamsFn>,
    /// Replaces an audio source's initial `.rvesound` parameters; appended in ABI v29.
    pub audio_set_source_params: Option<RveAudioSetSourceParamsFn>,
    /// Sets one live parameter on an audio source's current voice; appended in ABI v29.
    pub audio_set_source_param: Option<RveAudioSetSourceParamFn>,
    /// Selects HRTF or speaker panning (`RVE_SPATIALIZER_*`); appended in ABI v30.
    pub audio_set_spatializer: Option<RveAudioSetSpatializerFn>,
    /// Writes the current `RVE_SPATIALIZER_*` code; appended in ABI v30.
    pub audio_get_spatializer: Option<RveAudioGetSpatializerFn>,
    /// Sets the mode of a scene acoustic group; appended in ABI v30.
    pub audio_set_acoustic_group: Option<RveAudioSetAcousticGroupFn>,
    /// Sets the mode of an acoustic group in the object's prefab instance; appended in ABI v30.
    pub object_set_acoustic_group: Option<RveObjectSetAcousticGroupFn>,
    /// Streams a per-object Lit wetness override; appended in ABI v31.
    pub mesh_set_wetness: Option<unsafe extern "C" fn(*mut c_void, u64, f32) -> bool>,
    /// Streams a per-object Lit ripple strength override; appended in ABI v32.
    pub mesh_set_ripple_strength: Option<unsafe extern "C" fn(*mut c_void, u64, f32) -> bool>,
    /// Gamepad device, light, trigger and preset callbacks; appended in ABI v33.
    pub gamepad_device: Option<RveGamepadDeviceFn>,
    pub gamepad_rumble_triggers: Option<RveGamepadRumbleTriggersFn>,
    pub gamepad_set_light: Option<RveGamepadSetLightFn>,
    pub gamepad_set_player_lights: Option<RveGamepadSetPlayerLightsFn>,
    pub gamepad_set_trigger_effect: Option<RveGamepadSetTriggerEffectFn>,
    pub gamepad_play_preset: Option<RveGamepadPlayPresetFn>,
    pub gamepad_stop_preset: Option<RveGamepadStopPresetFn>,
    /// Volumetric fog of an object and the device-wide fog quality; appended in ABI v34.
    pub fog_get: Option<RveFogGetFn>,
    pub fog_set: Option<RveFogSetFn>,
    pub fog_get_quality: Option<RveFogGetQualityFn>,
    pub fog_set_quality: Option<RveFogSetQualityFn>,
    /// Reads runtime wind into a writable output. Appended in ABI 35.
    pub scene_wind: Option<unsafe extern "C" fn(*mut c_void, *mut RveWind) -> bool>,
    /// Updates fields selected by bits 0..3. Returns RveStatus. Appended in ABI 35.
    pub scene_set_wind: Option<unsafe extern "C" fn(*mut c_void, u32, *const RveWind) -> u32>,
    /// Finds a path over the scene navigation mesh. Appended in ABI 36.
    pub nav_find_path: Option<RveNavFindPathFn>,
    /// Joint component callbacks; appended in ABI v37.
    pub physics_get_joint: Option<RvePhysicsGetJointFn>,
    pub physics_set_joint: Option<RvePhysicsSetJointFn>,
    pub physics_remove_joint: Option<RvePhysicsRemoveJointFn>,
    /// ABI 38. Modes are 0 auto, 1 off and 2 on.
    pub physics_get_ccd: Option<unsafe extern "C" fn(*mut c_void, u64, *mut u32) -> bool>,
    pub physics_set_ccd: Option<unsafe extern "C" fn(*mut c_void, u64, u32) -> bool>,
    /// Spline component callbacks; appended in ABI v39.
    pub spline_get: Option<RveSplineGetFn>,
    pub spline_set: Option<RveSplineSetFn>,
    pub spline_remove: Option<RveSplineRemoveFn>,
    pub spline_edit_point: Option<RveSplineEditPointFn>,
    pub spline_length: Option<RveSplineLengthFn>,
    pub spline_sample: Option<RveSplineSampleFn>,
    /// ABI 40. Both functions return RVE_TERRAIN_* statuses.
    pub terrain_sample: Option<RveTerrainSampleFn>,
    pub terrain_is_loaded: Option<RveTerrainIsLoadedFn>,
    /// Spline ribbon and trail callbacks; appended in ABI v41.
    pub spline_mesh_get: Option<RveSplineMeshGetFn>,
    pub spline_mesh_set: Option<RveSplineMeshSetFn>,
    pub trail_get: Option<RveTrailGetFn>,
    pub trail_set: Option<RveTrailSetFn>,
    pub trail_add_point: Option<RveTrailAddPointFn>,
    pub trail_command: Option<RveTrailCommandFn>,
    pub object_local_position64: Option<RvePosition64Fn>,
    pub object_set_local_position64: Option<RveSetPosition64Fn>,
    pub object_world_position64: Option<RvePosition64Fn>,
    pub object_set_world_position64: Option<RveSetPosition64Fn>,
    pub spawn64: Option<RveSpawn64Fn>,
    pub contact_point64: Option<RveContactPoint64Fn>,
    pub nav_find_path64: Option<RveNavFindPath64Fn>,
    pub raycast64: Option<RvePhysicsRaycast64Fn>,
    pub physics_overlap64: Option<RvePhysicsOverlap64Fn>,
    pub physics_raycast_all64: Option<RvePhysicsRaycastAll64Fn>,
    pub physics_shape_cast64: Option<RvePhysicsShapeCast64Fn>,
    pub spline_sample64: Option<RveSplineSample64Fn>,
    pub trail_add_point64: Option<RveTrailAddPoint64Fn>,
    pub audio_play_clip64: Option<RveAudioPlayClip64Fn>,
    pub audio_set_voice_position64: Option<RveAudioSetVoicePosition64Fn>,
    /// Native character and sensor callbacks appended in ABI v43.
    pub character_command: Option<RveCharacterCommandFn>,
    pub emit_noise: Option<RveEmitNoiseFn>,
    pub character_frame: Option<RveCharacterFrameFn>,
    pub npc_status: Option<RveNpcStatusFn>,
    pub observation: Option<RveObservationFn>,
    pub character_event: Option<RveCharacterEventFn>,
}

impl RveHost {
    /// Whether the host asked the running callback to stop (ABI v25). Crate-private: the field
    /// is public, so a safe public method could dereference an arbitrary pointer.
    pub(crate) fn is_interrupted(&self) -> bool {
        // SAFETY: a non-null flag stays valid for the whole callback per the ABI contract.
        !self.interrupt.is_null() && unsafe { (*self.interrupt).load(Ordering::Acquire) }
    }

    /// Context pointer for a host callback. Panics once the host interrupted the callback, so a
    /// script stuck in a loop that calls the engine unwinds to its guarded entry point.
    pub(crate) fn call_ctx(&self) -> *mut c_void {
        if self.is_interrupted() {
            panic!("{RVE_INTERRUPTED_MESSAGE}");
        }
        self.ctx
    }
}

/// Panic message of a guest callback abandoned through [`RveHost::interrupt`].
pub const RVE_INTERRUPTED_MESSAGE: &str = "script interrupted by the host";

/// Streaming and fade-in settings of an audio source or clip. Appended in ABI v26.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveAudioPlayback {
    /// Decodes the clip in parts while it plays instead of loading it whole.
    pub stream: bool,
    /// Fade-in in seconds, `0..=MAX_AUDIO_FADE`; zero starts at full volume.
    pub fade_in: f32,
}

/// Reverb of an audio group bus; every field is in `0..=1`. Appended in ABI v26.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveAudioReverb {
    pub room_size: f32,
    pub damping: f32,
    /// Share of the processed signal; the dry signal stays at full volume.
    pub wet: f32,
}

/// Filters and reverb of an audio group bus. A zero cutoff disables its filter; other cutoffs
/// are in `10..=22000` Hz. Appended in ABI v26.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveAudioGroupEffects {
    pub lowpass_hz: f32,
    pub highpass_hz: f32,
    pub has_reverb: bool,
    pub reverb: RveAudioReverb,
}

/// Stops an object's audio voice with a fade; returns `RveStatus` as a `u32`. Appended in ABI v26.
pub type RveAudioObjectFadeFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, fade: f32) -> u32;
/// Stops a voice with a fade; returns `RveStatus` as a `u32`. Appended in ABI v26.
pub type RveAudioVoiceFadeFn = unsafe extern "C" fn(ctx: *mut c_void, voice: u64, fade: f32) -> u32;
/// Sets a group's effects; returns `RveStatus` as a `u32`. Appended in ABI v26.
pub type RveAudioGroupEffectsFn =
    unsafe extern "C" fn(ctx: *mut c_void, group: u32, effects: *const RveAudioGroupEffects) -> u32;
/// Starts a clip like `audio_play_clip_ex` with playback options and writes its voice id.
/// Appended in ABI v26.
pub type RveAudioPlayClipPlaybackFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    path: RveStr,
    params: *const RveAudioPlayExParams,
    playback: *const RveAudioPlayback,
    out_voice: *mut u64,
) -> u32;
/// Reads an audio source's playback settings; `false` without an audio source. Appended in v26.
pub type RveAudioGetPlaybackFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveAudioPlayback) -> bool;
/// Writes an audio source's playback settings; `false` when rejected. Appended in ABI v26.
pub type RveAudioSetPlaybackFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveAudioPlayback) -> bool;

/// One extension filter of [`RveFileDialog`]; extensions are given without a dot. Appended in
/// ABI v24.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RveFileDialogFilter {
    pub name: RveStr,
    pub extensions: *const RveStr,
    pub extension_count: usize,
}

/// System file dialog parameters; empty strings leave the choice to the system. Appended in
/// ABI v24.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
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

/// Writes the window fullscreen state into `out`. Appended in ABI v24.
pub type RveWindowFullscreenFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut bool) -> bool;
/// Stages a borderless fullscreen change. Appended in ABI v24.
pub type RveWindowSetFullscreenFn =
    unsafe extern "C" fn(ctx: *mut c_void, fullscreen: bool) -> bool;
/// Stages a window screenshot saved as PNG at `path`, or in the default folder for an empty
/// path. Appended in ABI v24.
pub type RveWindowScreenshotFn = unsafe extern "C" fn(ctx: *mut c_void, path: RveStr) -> bool;
/// Stages a file dialog; on success writes its nonzero id into `out`. Appended in ABI v24.
pub type RveFileDialogOpenFn =
    unsafe extern "C" fn(ctx: *mut c_void, dialog: *const RveFileDialog, out: *mut u64) -> bool;
/// Reads a file dialog result. `done` is false while the dialog is open. Once done, selected
/// paths are copied into `paths` (up to `capacity`), `count` receives their total number (zero
/// when cancelled) and the result is consumed when the calling script callback succeeds.
/// Strings remain valid until the calling guest callback ends. Appended in ABI v24.
pub type RveFileDialogPollFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    id: u64,
    paths: *mut RveStr,
    capacity: usize,
    count: *mut usize,
    done: *mut bool,
) -> bool;

/// Copies one save value into the output; the value is valid until the calling script callback ends.
pub type RveSaveGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, key: RveStr, out: *mut RveValue) -> bool;
/// Stages a save value after validating its tag and object references.
pub type RveSaveSetFn =
    unsafe extern "C" fn(ctx: *mut c_void, key: RveStr, value: *const RveValue) -> bool;
/// Reads or deletes a named save key. The callback is selected by the host field.
pub type RveSaveKeyFn = unsafe extern "C" fn(ctx: *mut c_void, key: RveStr) -> bool;
/// Copies sorted save keys into `keys`, writing the full count to `count`.
pub type RveSaveKeysFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    keys: *mut RveStr,
    capacity: usize,
    count: *mut usize,
) -> bool;
/// Stages a flush request for the current script transaction.
pub type RveSaveFlushFn = unsafe extern "C" fn(ctx: *mut c_void) -> bool;

/// Sets a boolean on an object (`mesh_set_visible`, `particles_set_playing`); appended in v19.
pub type RveObjectSetBoolFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: bool) -> bool;
/// Light kind code for `RveLightGetFn` and `RveLightSetFn`. Appended in ABI v19.
pub const RVE_LIGHT_DIRECTIONAL: u32 = 0;
/// Light kind code; see [`RVE_LIGHT_DIRECTIONAL`].
pub const RVE_LIGHT_POINT: u32 = 1;
/// Light kind code; see [`RVE_LIGHT_DIRECTIONAL`].
pub const RVE_LIGHT_SPOT: u32 = 2;
/// Particle command code for `particles_command`: restarts the emitter cycle. Appended in v19.
pub const RVE_PARTICLE_RESTART: u32 = 0;
/// Particle command code: one-shot burst of `count` particles. Appended in v19.
pub const RVE_PARTICLE_BURST: u32 = 1;
/// Largest burst accepted by `particles_command`; the host refuses larger counts.
pub const RVE_MAX_PARTICLE_BURST: u32 = 4096;
/// Audio rolloff code for [`RveAudioSourceState::rolloff`]. Appended in v19.
pub const RVE_AUDIO_ROLLOFF_INVERSE: u32 = 0;
/// Audio rolloff code; see [`RVE_AUDIO_ROLLOFF_INVERSE`].
pub const RVE_AUDIO_ROLLOFF_LINEAR: u32 = 1;

/// Light parameters for one light kind. Fields that a kind does not use are ignored on write and
/// zero on read. Appended in ABI v19.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// Procedural sky parameters in linear RGB. Appended in ABI v19.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveProceduralSky {
    pub zenith_color: [f32; 3],
    pub horizon_color: [f32; 3],
    pub ground_color: [f32; 3],
    pub sun_size_deg: f32,
    pub sun_intensity: f32,
}

/// Environment intensity and, for procedural environments, the sky. Appended in ABI v19.
/// `has_sky` is false for HDR environments; `sky` is then ignored on write.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RveEnvironmentState {
    pub intensity: f32,
    pub has_sky: bool,
    pub sky: RveProceduralSky,
}

/// Volumetric fog of an object, with the fields of the `volumetric_fog` component.
/// Appended in ABI v34.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RveFogState {
    pub size: [f32; 3],
    pub edge_softness: f32,
    pub height_falloff: f32,
    pub color: [f32; 3],
    pub density: f32,
    pub opacity: f32,
    pub noise_scale: f32,
    pub noise_strength: f32,
    pub wind: [f32; 3],
    pub turbulence: f32,
    pub scattering: f32,
    pub anisotropy: f32,
    /// `RVE_FOG_QUALITY_GLOBAL`, `_LOW`, `_MEDIUM` or `_HIGH`.
    pub quality: u32,
    pub receive_shadows: bool,
}

impl Default for RveFogState {
    /// The defaults of a new `volumetric_fog` component.
    fn default() -> Self {
        Self {
            size: [10.0, 4.0, 10.0],
            edge_softness: 1.0,
            height_falloff: 0.0,
            color: [1.0; 3],
            density: 0.15,
            opacity: 1.0,
            noise_scale: 3.0,
            noise_strength: 0.6,
            wind: [0.3, 0.0, 0.1],
            turbulence: 0.1,
            scattering: 0.5,
            anisotropy: 0.3,
            quality: RVE_FOG_QUALITY_GLOBAL,
            receive_shadows: true,
        }
    }
}

/// Mesh material factor overrides. A `has_*` flag set to false keeps the current value.
/// Appended in ABI v19.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// Audio source settings readable and writable by scripts. The clip is set by the scene and is
/// not part of this state. Appended in ABI v19.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// Options for `audio_play_clip_ex`. `follow` is an object handle, zero when unused. Appended in
/// ABI v19; `RveAudioParams` keeps its v7 layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// Reads one light of the given kind; returns `false` when the object has no such light.
pub type RveLightGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, kind: u32, out: *mut RveLightState) -> bool;
/// Writes one light of the given kind and its object-level enabled flag.
pub type RveLightSetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    kind: u32,
    value: *const RveLightState,
) -> bool;
/// Writes material factor overrides of a mesh renderer.
pub type RveMeshSetMaterialParamsFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    params: *const RveMeshMaterialParams,
) -> bool;
/// Replaces the material of every mesh part with the `.rvemat` at `path`. The path must be declared
/// in the scene's `[[assets]]`; otherwise the call returns `false` and changes nothing.
pub type RveMeshSetMaterialPathFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, path: RveStr) -> bool;
/// Restarts the emitter or queues a burst; `count` is used by bursts only.
pub type RveParticlesCommandFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, kind: u32, count: u32) -> bool;
/// Reads the environment of an object; returns `false` without an environment component.
pub type RveEnvironmentGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveEnvironmentState) -> bool;
/// Writes the environment intensity and, when `has_sky` is set, the procedural sky.
pub type RveEnvironmentSetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveEnvironmentState) -> bool;
/// Reads the volumetric fog of an object; returns `false` without a `volumetric_fog` component.
pub type RveFogGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveFogState) -> bool;
/// Replaces every parameter of the volumetric fog of an object.
pub type RveFogSetFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveFogState) -> bool;
/// Writes the device-wide `RVE_FOG_QUALITY_*` code visible to this call.
pub type RveFogGetQualityFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut u32) -> bool;
/// Selects the device-wide fog quality; `RVE_FOG_QUALITY_GLOBAL` is refused.
pub type RveFogSetQualityFn = unsafe extern "C" fn(ctx: *mut c_void, quality: u32) -> bool;
/// Copies LOD distances and the cull distance. Writes at most `capacity` distances and always
/// stores the full level count in `count`; `has_cull` tells whether `cull` is set.
pub type RveLodGetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    distances: *mut f32,
    capacity: usize,
    count: *mut usize,
    has_cull: *mut bool,
    cull: *mut f32,
) -> bool;
/// Sets LOD distances (one per level) and an optional cull distance.
pub type RveLodSetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    distances: *const f32,
    count: usize,
    has_cull: bool,
    cull: f32,
) -> bool;
/// Reads the audio source settings of an object.
pub type RveAudioGetSourceFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveAudioSourceState) -> bool;
/// Writes the audio source settings of an object; the clip is kept.
pub type RveAudioSetSourceFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const RveAudioSourceState) -> bool;
/// Starts a clip with spatial options and writes its voice id; returns the same status code as
/// `audio_play_clip`.
pub type RveAudioPlayClipExFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    path: RveStr,
    params: *const RveAudioPlayExParams,
    out_voice: *mut u64,
) -> u32;
/// Pins a voice's emitter at `position` and stops following its object.
pub type RveAudioSetVoicePositionFn =
    unsafe extern "C" fn(ctx: *mut c_void, voice: u64, position: *const [f32; 3]) -> u32;

/// Sets an object's own active flag. Returns `false` for a dead object or a refused write.
pub type RveObjectSetActiveFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, active: bool) -> bool;
/// Reads a boolean from an object into `out`; returns `false` for an unavailable object.
pub type RveObjectBoolQueryFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut bool) -> bool;
/// Writes the parent handle into `out`; `0` means no parent.
pub type RveObjectParentFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut u64) -> bool;
/// Sets the parent (`0` for a root). `keep_world` preserves the world pose.
pub type RveObjectSetParentFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, parent: u64, keep_world: bool) -> bool;
/// Writes up to `capacity` handles into `out` and the total count into `count`.
pub type RveObjectListFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    out: *mut u64,
    capacity: usize,
    count: *mut usize,
) -> bool;
/// Writes a `[x, y, z]` vector into `out`.
pub type RveObjectVec3QueryFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut [f32; 3]) -> bool;
/// Sets a `[x, y, z]` vector read from `value`.
pub type RveObjectSetVec3Fn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: *const [f32; 3]) -> bool;
/// Writes the object's tag into `out`; an empty string means no tag.
pub type RveObjectStrQueryFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut RveStr) -> bool;
pub type RveObjectSetStrFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, value: RveStr) -> bool;
pub type RveObjectLayerQueryFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, out: *mut u32) -> bool;
pub type RveObjectSetLayerFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, layer: u32) -> bool;
/// Tests a component name from [`RVE_COMPONENT_NAMES`] or `script:<path>`.
pub type RveObjectHasComponentFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, name: RveStr, out: *mut bool) -> bool;
/// Writes live objects with the given name or tag into `out`, up to `capacity`, and the total
/// count into `count`.
pub type RveFindObjectsFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    value: RveStr,
    out: *mut u64,
    capacity: usize,
    count: *mut usize,
) -> bool;
/// Sets the calling instance's enabled flag.
pub type RveScriptSetEnabledFn = unsafe extern "C" fn(ctx: *mut c_void, enabled: bool) -> bool;
/// Reads the calling instance's enabled flag into `out`.
pub type RveScriptEnabledFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut bool) -> bool;
/// Finds a script instance on `object` by key and writes its nonzero handle into `out`. Appended in ABI v22.
pub type RveObjectScriptFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, key: RveStr, out: *mut u64) -> bool;
/// Copies a declared property of script instance `script` into a call-scoped value. Appended in ABI v22.
pub type RveScriptRefGetFn =
    unsafe extern "C" fn(ctx: *mut c_void, script: u64, name: RveStr, out: *mut RveValue) -> bool;
/// Validates and stages a value for script instance `script` (property write or addressed message).
pub type RveScriptRefSetFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    script: u64,
    name: RveStr,
    value: *const RveValue,
) -> bool;
/// Requests a scene load for the end of the frame. Appended in ABI v22.
pub type RveSceneLoadFn = unsafe extern "C" fn(ctx: *mut c_void, path: RveStr) -> bool;
/// Copies the current scene name into `out`; valid until the calling guest callback ends.
pub type RveSceneCurrentFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut RveValue) -> bool;
/// Requests graceful application shutdown from the current script callback.
pub type RveAppQuitFn = unsafe extern "C" fn(ctx: *mut c_void) -> bool;

/// Guest factory callback.
pub type RveCreateFn = unsafe extern "C" fn(
    host: *const RveHost,
    params: *const RveParams,
    out: *mut *mut c_void,
) -> RveStatus;
/// Guest `on_start` and `on_destroy` callback.
pub type RveStartFn =
    unsafe extern "C" fn(instance: *mut c_void, host: *const RveHost) -> RveStatus;
/// Guest `on_update` callback.
pub type RveUpdateFn =
    unsafe extern "C" fn(instance: *mut c_void, host: *const RveHost, dt: f32) -> RveStatus;
/// Guest timer callback appended to the script descriptor in ABI v20.
pub type RveTimerFn =
    unsafe extern "C" fn(instance: *mut c_void, host: *const RveHost, tag: RveStr) -> RveStatus;
/// Guest property-write callback appended to the script descriptor in ABI v22.
pub type RveSetPropertyFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    name: RveStr,
    value: *const RveValue,
    phase: u32,
) -> RveStatus;
/// Named animation marker delivered to a guest script for one callback.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveAnimationMarker {
    /// Marker name.
    pub marker: RveStr,
    /// Motion that crossed the marker.
    pub motion: RveStr,
    /// Clip containing the marker.
    pub clip: RveStr,
}
/// Guest callback appended to the script descriptor in ABI v28.
pub type RveAnimationMarkerFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    event: *const RveAnimationMarker,
) -> RveStatus;
/// Changes the transactional time scale for the current script callback.
pub type RveSetTimeScaleFn = unsafe extern "C" fn(ctx: *mut c_void, scale: f32) -> bool;
/// Schedules a script-owned timer. A zero repeat interval denotes a one-shot timer.
pub type RveScheduleTimerFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    delay_seconds: f64,
    repeat_seconds: f64,
    tag: RveStr,
    timer_id: *mut u64,
) -> u32;
/// Cancels a script-owned timer and reports whether it was active.
pub type RveCancelTimerFn =
    unsafe extern "C" fn(ctx: *mut c_void, timer_id: u64, canceled: *mut bool) -> u32;
/// Guest message callback.
pub type RveMessageFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    sender: RveStr,
    name: RveStr,
    value: *const RveValue,
) -> RveStatus;
/// Guest `on_destroy` callback, with the same arguments as `on_start`.
pub type RveDestroyFn = RveStartFn;
/// Guest instance destructor callback.
pub type RveDropFn = unsafe extern "C" fn(instance: *mut c_void) -> RveStatus;
/// Guest command callback.
pub type RveCommandFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    name: RveStr,
    args: *const RveStr,
    arg_count: usize,
) -> RveStatus;
/// Guest collision and trigger callback.
pub type RveCollisionFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    event: RveCollisionEvent,
) -> RveStatus;

/// Script descriptor layout used by ABI versions 1 and 2.
#[repr(C)]
pub struct RveScriptDescV1 {
    /// ASCII script name in the `[A-Za-z0-9_]{1,64}` format.
    pub name: RveStr,
    /// Creates one guest instance.
    pub create: RveCreateFn,
    /// Runs the instance's start callback.
    pub start: RveStartFn,
    /// Runs the instance's update callback.
    pub update: RveUpdateFn,
    /// Runs the instance's message callback.
    pub message: RveMessageFn,
    /// Runs the instance's destroy callback.
    pub destroy: RveDestroyFn,
    /// Releases one successfully created instance.
    pub drop: RveDropFn,
}

/// Script descriptor layout used by ABI version 3.
#[repr(C)]
pub struct RveScriptDescV3 {
    /// ASCII script name in the `[A-Za-z0-9_]{1,64}` format.
    pub name: RveStr,
    /// Creates one guest instance.
    pub create: RveCreateFn,
    /// Runs the instance's start callback.
    pub start: RveStartFn,
    /// Runs the instance's update callback.
    pub update: RveUpdateFn,
    /// Runs the instance's message callback.
    pub message: RveMessageFn,
    /// Runs the instance's destroy callback.
    pub destroy: RveDestroyFn,
    /// Releases one successfully created instance.
    pub drop: RveDropFn,
    /// Declared parameters in declaration order; null only when `param_count` is zero.
    pub params: *const RveParamDescV13,
    /// Number of parameter descriptors. Zero means the script declares no schema.
    pub param_count: usize,
}

/// Script descriptor layout shared by ABI versions 4 and 5.
///
/// The optional command callback was appended in v4; ABI v5 kept this descriptor unchanged.
/// Versions 1 and 2 use [`RveScriptDescV1`], and version 3 uses [`RveScriptDescV3`]; both are
/// normalized by the host.
#[repr(C)]
pub struct RveScriptDescV4 {
    /// ASCII script name in the `[A-Za-z0-9_]{1,64}` format.
    pub name: RveStr,
    /// Creates one guest instance.
    pub create: RveCreateFn,
    /// Runs the instance's start callback.
    pub start: RveStartFn,
    /// Runs the instance's update callback.
    pub update: RveUpdateFn,
    /// Runs the instance's message callback.
    pub message: RveMessageFn,
    /// Runs the instance's destroy callback.
    pub destroy: RveDestroyFn,
    /// Releases one successfully created instance.
    pub drop: RveDropFn,
    /// Declared parameters in declaration order; null only when `param_count` is zero.
    pub params: *const RveParamDescV13,
    /// Number of parameter descriptors. Zero means the script declares no schema.
    pub param_count: usize,
    /// Optional callback for console commands registered by this script.
    pub command: Option<RveCommandFn>,
}

/// Guest network event callback. `event` is valid only for the call.
pub type RveNetEventFn = unsafe extern "C" fn(
    instance: *mut c_void,
    host: *const RveHost,
    event: RveNetEvent,
) -> RveStatus;

/// One network event delivered to a guest instance. Text fields are empty and `value` is null
/// when the event kind does not use them.
#[repr(C)]
#[derive(Clone, Copy)]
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

/// One exported guest script implementation in ABI version 6 through 12.
#[repr(C)]
pub struct RveScriptDescV6 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDescV13,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    /// Optional collision and trigger callback appended in ABI v6.
    pub collision: Option<RveCollisionFn>,
}

/// ABI v13–v14 descriptor layout, kept for modules with pre-v15 parameter descriptors.
#[repr(C)]
pub struct RveScriptDescV13 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDescV13,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
}

/// ABI v15 reference-branch descriptor layout: typed parameters and network events, before UI
/// callbacks. The UI branch appended one nullable ui_event callback to this descriptor stride.
#[repr(C)]
pub struct RveScriptDescV15 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
}

/// ABI v16 descriptor layout; ui_event was appended after the v15 descriptor tail.
#[repr(C)]
pub struct RveScriptDescV16 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
}

/// ABI v17 descriptor layout; lifecycle callbacks follow the ABI v16 ui_event tail.
#[repr(C)]
pub struct RveScriptDescV17 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
    pub on_enable: Option<RveStartFn>,
    pub on_disable: Option<RveStartFn>,
}

/// ABI v18 adds physics callbacks to the host and keeps the ABI v17 descriptor layout.
pub type RveScriptDescV18 = RveScriptDescV17;

/// ABI v19 descriptor layout, retained so old modules can be normalized without reading past it.
#[repr(C)]
pub struct RveScriptDescV19 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
    pub on_enable: Option<RveStartFn>,
    pub on_disable: Option<RveStartFn>,
}

/// ABI v20 and v21 script descriptor, retained so modules with these layouts load without reading the v22 tail.
#[repr(C)]
pub struct RveScriptDescV20 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
    pub on_enable: Option<RveStartFn>,
    pub on_disable: Option<RveStartFn>,
    pub on_fixed_update: Option<RveUpdateFn>,
    pub on_late_update: Option<RveUpdateFn>,
    pub on_timer: Option<RveTimerFn>,
}

/// Script descriptor layout shared by ABI versions 22 through 27.
#[repr(C)]
pub struct RveScriptDescV22 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
    pub on_enable: Option<RveStartFn>,
    pub on_disable: Option<RveStartFn>,
    pub on_fixed_update: Option<RveUpdateFn>,
    pub on_late_update: Option<RveUpdateFn>,
    pub on_timer: Option<RveTimerFn>,
    /// Applies a declared property written by another script before this instance's next
    /// callback. Appended in ABI v22; modules that predate it never receive writes.
    pub set_property: Option<RveSetPropertyFn>,
}

/// Script descriptor layout shared by ABI versions 28 through 36: the v22 layout plus the
/// animation-marker callback.
#[repr(C)]
pub struct RveScriptDescV28 {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
    pub on_enable: Option<RveStartFn>,
    pub on_disable: Option<RveStartFn>,
    pub on_fixed_update: Option<RveUpdateFn>,
    pub on_late_update: Option<RveUpdateFn>,
    pub on_timer: Option<RveTimerFn>,
    /// Applies a declared property written by another script; appended in ABI v22.
    pub set_property: Option<RveSetPropertyFn>,
    /// Receives a named animation marker; appended in ABI v28.
    pub animation_marker: Option<RveAnimationMarkerFn>,
}

/// Current script descriptor (ABI v37 and later): the v28 layout plus the joint-break callback.
#[repr(C)]
pub struct RveScriptDesc {
    pub name: RveStr,
    pub create: RveCreateFn,
    pub start: RveStartFn,
    pub update: RveUpdateFn,
    pub message: RveMessageFn,
    pub destroy: RveDestroyFn,
    pub drop: RveDropFn,
    pub params: *const RveParamDesc,
    pub param_count: usize,
    pub command: Option<RveCommandFn>,
    pub collision: Option<RveCollisionFn>,
    pub net_event: Option<RveNetEventFn>,
    pub ui_event: Option<RveUiEventFn>,
    pub on_enable: Option<RveStartFn>,
    pub on_disable: Option<RveStartFn>,
    pub on_fixed_update: Option<RveUpdateFn>,
    pub on_late_update: Option<RveUpdateFn>,
    pub on_timer: Option<RveTimerFn>,
    /// Applies a declared property written by another script; appended in ABI v22.
    pub set_property: Option<RveSetPropertyFn>,
    /// Receives a named animation marker; appended in ABI v28.
    pub animation_marker: Option<RveAnimationMarkerFn>,
    /// Receives a joint break; appended in ABI v37.
    pub joint_break: Option<RveJointBreakFn>,
}

/// Parameter kind: boolean.
pub const RVE_PARAM_BOOL: u32 = 0;
/// Parameter kind: signed 64-bit integer.
pub const RVE_PARAM_INT: u32 = 1;
/// Parameter kind: 64-bit floating-point number.
pub const RVE_PARAM_FLOAT: u32 = 2;
/// Parameter kind: UTF-8 string.
pub const RVE_PARAM_STRING: u32 = 3;
/// Parameter kind: array of three floating-point numbers.
pub const RVE_PARAM_VEC3: u32 = 4;
/// Parameter kind: object reference.
pub const RVE_PARAM_OBJECT: u32 = 5;
/// Parameter kind: component-constrained object reference.
pub const RVE_PARAM_COMPONENT: u32 = 6;
/// Parameter kind: asset path with optional extension constraint.
pub const RVE_PARAM_ASSET: u32 = 7;
/// Parameter kind: string from a fixed set of values.
pub const RVE_PARAM_ENUM: u32 = 8;
/// Parameter kind: RGB color in `[0, 1]`.
pub const RVE_PARAM_COLOR: u32 = 9;
/// Parameter kind: array of values described recursively by `argument`.
pub const RVE_PARAM_ARRAY: u32 = 10;

/// [`RveParamDesc::flags`] bit: `min` is set.
pub const RVE_PARAM_HAS_MIN: u32 = 1;
/// [`RveParamDesc::flags`] bit: `max` is set.
pub const RVE_PARAM_HAS_MAX: u32 = 2;

/// ABI v3–v14 parameter descriptor retained for loading older modules.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveParamDescV13 {
    /// Parameter name in the `[A-Za-z_][A-Za-z0-9_]*` format, at most 64 bytes.
    pub name: RveStr,
    /// One of the `RVE_PARAM_*` kinds.
    pub kind: u32,
    /// Default value; it must match `kind` and the declared range.
    pub default: RveValue,
    /// Inclusive lower bound, read only with [`RVE_PARAM_HAS_MIN`].
    pub min: f64,
    /// Inclusive upper bound, read only with [`RVE_PARAM_HAS_MAX`].
    pub max: f64,
    /// `RVE_PARAM_HAS_*` bits; other bits must be zero.
    pub flags: u32,
    /// Optional UTF-8 label for editors; empty means none.
    pub label: RveStr,
}

/// One declared script parameter. All pointers refer to process-lifetime data.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RveParamDesc {
    pub name: RveStr,
    pub kind: u32,
    pub default: RveValue,
    pub min: f64,
    pub max: f64,
    pub flags: u32,
    pub label: RveStr,
    /// Component name, asset extension, enum values, or nested array kind; empty when unused.
    pub argument: RveStr,
}

/// Static script table returned from `rve_script_module`.
#[repr(C)]
pub struct RveModule {
    /// ABI version and header size, checked before the remaining fields.
    pub header: RveHeader,
    /// Pointer to `script_count` immutable descriptors.
    pub scripts: *const RveScriptDesc,
    /// Number of script descriptors.
    pub script_count: usize,
}

/// One initial or live sound-event parameter. Appended in ABI v29.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RveAudioEventParam {
    /// UTF-8 parameter name, valid for the duration of the callback.
    pub name: RveStr,
    pub value: f32,
}

/// Visits one borrowed sound-event parameter before returning to the host.
pub type RveAudioParamVisitorFn =
    unsafe extern "C" fn(user_data: *mut c_void, param: RveAudioEventParam);
/// Sets one live `.rvesound` parameter; returns `RveStatus` as a `u32`.
pub type RveAudioSetParamFn =
    unsafe extern "C" fn(ctx: *mut c_void, voice: u64, name: RveStr, value: f32) -> u32;
/// Pushes a `.rvemix` and writes a nonzero script-visible mix id; returns `RveStatus` as a `u32`.
pub type RveAudioPushMixFn =
    unsafe extern "C" fn(ctx: *mut c_void, path: RveStr, out_mix: *mut u64) -> u32;
/// Pops a script-visible mix id; returns `RveStatus` as a `u32`.
pub type RveAudioPopMixFn = unsafe extern "C" fn(ctx: *mut c_void, mix: u64) -> u32;
/// Starts a clip with playback settings and initial sound-event parameters; returns a voice id.
pub type RveAudioPlayClipParamsFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    path: RveStr,
    params: *const RveAudioPlayExParams,
    playback: *const RveAudioPlayback,
    event_params: *const RveAudioEventParam,
    event_param_count: usize,
    out_voice: *mut u64,
) -> u32;
/// Visits audio source parameters; a null visitor, missing source, or rejected call returns false.
/// Option has the same pointer representation as the visitor function pointer.
pub type RveAudioGetSourceParamsFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    visitor: Option<RveAudioParamVisitorFn>,
    user_data: *mut c_void,
) -> bool;
/// Replaces audio source parameters; `false` when rejected.
pub type RveAudioSetSourceParamsFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    object: u64,
    params: *const RveAudioEventParam,
    param_count: usize,
) -> bool;
/// Sets one live parameter on an audio source's current voice; returns `RveStatus` as a `u32`.
pub type RveAudioSetSourceParamFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, name: RveStr, value: f32) -> u32;
/// Selects a spatializer by `RVE_SPATIALIZER_*` code; returns `RveStatus` as a `u32`.
pub type RveAudioSetSpatializerFn = unsafe extern "C" fn(ctx: *mut c_void, spatializer: u32) -> u32;
/// Writes the spatializer code visible to this call; `false` when unavailable.
pub type RveAudioGetSpatializerFn = unsafe extern "C" fn(ctx: *mut c_void, out: *mut u32) -> bool;
/// Sets a scene acoustic group to an `RVE_ACOUSTIC_GROUP_*` mode; returns `RveStatus` as a `u32`.
pub type RveAudioSetAcousticGroupFn =
    unsafe extern "C" fn(ctx: *mut c_void, name: RveStr, mode: u32) -> u32;
/// Sets an acoustic group of the object's top-level prefab instance; returns `RveStatus` as a
/// `u32`. A dead or pending object returns `RveStatus::Error` without emitting an event.
pub type RveObjectSetAcousticGroupFn =
    unsafe extern "C" fn(ctx: *mut c_void, object: u64, name: RveStr, mode: u32) -> u32;

impl RveModule {
    /// Constructs a module header around a process-lifetime descriptor slice.
    pub const fn new(scripts: &'static [RveScriptDesc]) -> Self {
        Self {
            header: RveHeader {
                abi_version: RVE_SCRIPT_ABI_VERSION,
                header_size: std::mem::size_of::<RveHeader>() as u32,
            },
            scripts: scripts.as_ptr(),
            script_count: scripts.len(),
        }
    }
}

// These pointers are only dereferenced through the documented unsafe ABI contracts. The SDK
// macros use these types in immutable process-lifetime tables.
unsafe impl Sync for RveStr {}
unsafe impl Sync for RveArray {}
unsafe impl Sync for RveValueData {}
unsafe impl Sync for RveValue {}
unsafe impl Sync for RveParamEntry {}
unsafe impl Sync for RveParamDesc {}
unsafe impl Sync for RveParamDescV13 {}
unsafe impl Sync for RveScriptDescV1 {}
unsafe impl Sync for RveScriptDescV3 {}
unsafe impl Sync for RveScriptDescV4 {}
unsafe impl Sync for RveScriptDescV6 {}
unsafe impl Sync for RveScriptDescV13 {}
unsafe impl Sync for RveScriptDescV15 {}
unsafe impl Sync for RveScriptDescV16 {}
unsafe impl Sync for RveScriptDescV17 {}
unsafe impl Sync for RveScriptDescV19 {}
unsafe impl Sync for RveScriptDescV22 {}
unsafe impl Sync for RveScriptDescV28 {}
unsafe impl Sync for RveScriptDesc {}
unsafe impl Sync for RveModule {}

#[cfg(test)]
mod tests {
    use super::{
        Key, MouseButton, PhysicalInput, RVE_ANTI_ALIASING_DLSS, RVE_ANTI_ALIASING_FSR,
        RVE_ANTI_ALIASING_FXAA, RVE_ANTI_ALIASING_NONE, RVE_ANTI_ALIASING_TAA, RVE_AO_QUALITY_HIGH,
        RVE_EXPOSURE_MODE_AUTO, RVE_EXPOSURE_MODE_MANUAL, RVE_SCRIPT_ABI_VERSION,
        RVE_TONEMAPPER_ACES, RVE_TONEMAPPER_NEUTRAL, RVE_TONEMAPPER_NONE, RVE_TRIGGER_STAY,
        RveAnimationStopFn, RveCameraSettings, RveGamepadRumbleFn, RveGamepadStateFn,
        RveGetCameraSettingsFn, RveGetPostProcessFn, RveHost, RvePhysicsShapeCastFn,
        RvePostProcessSettings, RveScriptEnabledFn,
    };

    #[test]
    fn key_codes_and_names_are_stable() {
        assert_eq!(Key::A as u32, 0);
        assert_eq!(Key::Z as u32, 25);
        assert_eq!(Key::Digit0 as u32, 26);
        assert_eq!(Key::Digit9 as u32, 35);
        assert_eq!(Key::F1 as u32, 36);
        assert_eq!(Key::F12 as u32, 47);
        assert_eq!(Key::SuperRight as u32, 64);

        for code in 0..=(Key::SuperRight as u32) {
            assert_eq!(Key::from_code(code).map(|key| key as u32), Some(code));
        }
        assert_eq!(Key::from_code(Key::SuperRight as u32 + 1), None);

        assert_eq!(Key::from_name("F1"), Some(Key::F1));
        assert_eq!(Key::from_name("F12"), Some(Key::F12));
        assert_eq!(Key::from_name("Digit9"), Some(Key::Digit9));
        assert_eq!(Key::from_name("ControlRight"), Some(Key::ControlRight));
        assert_eq!(Key::from_name("A"), Some(Key::A));
        assert_eq!(Key::from_name("Space"), Some(Key::Space));
        assert_eq!(Key::from_name("UnknownKey"), None);

        for code in 0..=25_u32 {
            let name = char::from(b'A' + code as u8).to_string();
            assert_eq!(
                Key::from_name(&name).map(|key| key as u32),
                Some(code),
                "key name {name}"
            );
        }
    }

    #[test]
    fn mouse_button_codes_and_names_are_stable() {
        assert_eq!(MouseButton::Left as u32, 0);
        assert_eq!(MouseButton::Right as u32, 1);
        assert_eq!(MouseButton::Middle as u32, 2);
        assert_eq!(MouseButton::Back as u32, 3);
        assert_eq!(MouseButton::Forward as u32, 4);

        for code in 0..=(MouseButton::Forward as u32) {
            assert_eq!(
                MouseButton::from_code(code).map(|button| button as u32),
                Some(code)
            );
        }
        assert_eq!(
            MouseButton::from_code(MouseButton::Forward as u32 + 1),
            None
        );

        assert_eq!(MouseButton::from_name("Left"), Some(MouseButton::Left));
        assert_eq!(MouseButton::from_name("Right"), Some(MouseButton::Right));
        assert_eq!(MouseButton::from_name("Middle"), Some(MouseButton::Middle));
        assert_eq!(MouseButton::from_name("Back"), Some(MouseButton::Back));
        assert_eq!(
            MouseButton::from_name("Forward"),
            Some(MouseButton::Forward)
        );
        assert_eq!(MouseButton::from_name("UnknownButton"), None);
    }

    #[test]
    fn physical_input_names_are_stable_and_explicit_for_mouse_buttons() {
        assert_eq!(
            PhysicalInput::from_name("Space"),
            Some(PhysicalInput::Key(Key::Space))
        );
        assert_eq!(
            PhysicalInput::from_name("Mouse.Left"),
            Some(PhysicalInput::MouseButton(MouseButton::Left))
        );
        assert_eq!(PhysicalInput::Key(Key::ArrowUp).name(), "ArrowUp");
        assert_eq!(
            PhysicalInput::MouseButton(MouseButton::Forward).name(),
            "Mouse.Forward"
        );
        assert_eq!(PhysicalInput::from_name("Left"), None);
        assert_eq!(PhysicalInput::from_name("Mouse.Unknown"), None);
        assert_eq!(PhysicalInput::from_name("Mouse.Left.Extra"), None);
    }

    #[test]
    fn camera_settings_codes_and_c_layout_are_stable_and_appended_to_host() {
        assert_eq!(RVE_ANTI_ALIASING_FXAA, 0);
        assert_eq!(RVE_ANTI_ALIASING_NONE, 1);
        assert_eq!(RVE_ANTI_ALIASING_TAA, 2);
        assert_eq!(RVE_ANTI_ALIASING_FSR, 3);
        assert_eq!(RVE_ANTI_ALIASING_DLSS, 4);
        assert_eq!(RVE_TONEMAPPER_ACES, 0);
        assert_eq!(RVE_TONEMAPPER_NEUTRAL, 1);
        assert_eq!(RVE_TONEMAPPER_NONE, 2);
        assert_eq!(std::mem::size_of::<RveCameraSettings>(), 40);
        assert_eq!(std::mem::align_of::<RveCameraSettings>(), 4);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, fov_deg), 0);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, near), 4);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, far), 8);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, render_scale), 12);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, clear_color), 16);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, exposure_ev), 28);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, anti_aliasing), 32);
        assert_eq!(std::mem::offset_of!(RveCameraSettings, tonemapper), 36);
        assert_eq!(
            std::mem::offset_of!(RveHost, get_camera_settings),
            std::mem::offset_of!(RveHost, wheel_delta)
                + std::mem::size_of::<super::RveInputVectorFn>()
        );
        assert_eq!(
            std::mem::size_of::<Option<RveGetCameraSettingsFn>>(),
            std::mem::size_of::<RveGetCameraSettingsFn>()
        );
    }

    #[test]
    fn post_process_settings_are_c_layout_and_appended_to_host_in_v12() {
        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(RVE_EXPOSURE_MODE_AUTO, 1);
        assert_eq!(RVE_AO_QUALITY_HIGH, 2);
        assert_eq!(std::mem::align_of::<RvePostProcessSettings>(), 4);
        assert_eq!(
            std::mem::offset_of!(RvePostProcessSettings, exposure_enabled),
            0
        );
        assert_eq!(std::mem::offset_of!(RvePostProcessSettings, exposure_ev), 8);
        assert_eq!(std::mem::offset_of!(RvePostProcessSettings, tonemapper), 40);
        assert_eq!(std::mem::offset_of!(RvePostProcessSettings, bloom_tint), 64);
        assert_eq!(
            std::mem::offset_of!(RvePostProcessSettings, motion_samples),
            228
        );
        assert_eq!(std::mem::size_of::<RvePostProcessSettings>(), 236);
        assert_eq!(
            std::mem::offset_of!(RveHost, gamepad_state),
            std::mem::offset_of!(RveHost, animation_stop)
                + std::mem::size_of::<Option<RveAnimationStopFn>>()
        );
        assert_eq!(
            std::mem::offset_of!(RveHost, gamepad_rumble),
            std::mem::offset_of!(RveHost, gamepad_state)
                + std::mem::size_of::<Option<RveGamepadStateFn>>()
        );
        assert_eq!(
            std::mem::offset_of!(RveHost, get_post_process),
            std::mem::offset_of!(RveHost, gamepad_rumble)
                + std::mem::size_of::<Option<RveGamepadRumbleFn>>()
        );
        assert_eq!(
            std::mem::offset_of!(RveHost, set_post_process),
            std::mem::offset_of!(RveHost, get_post_process)
                + std::mem::size_of::<Option<RveGetPostProcessFn>>()
        );
        // Camera settings keep the v2 layout: post-process data never changes it.
        assert_eq!(std::mem::size_of::<RveCameraSettings>(), 40);
    }

    #[test]
    fn post_process_defaults_match_engine_defaults() {
        let defaults = RvePostProcessSettings::default();
        assert_eq!(defaults.exposure_enabled, 1);
        assert_eq!(defaults.exposure_mode, RVE_EXPOSURE_MODE_MANUAL);
        assert_eq!(defaults.tonemapper, RVE_TONEMAPPER_ACES);
        assert_eq!(defaults.bloom_enabled, 0);
        assert_eq!(defaults.motion_samples, 12);
    }

    #[test]
    fn runtime_physics_callbacks_follow_the_hierarchy_tail() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(RVE_TRIGGER_STAY, 4);
        assert_eq!(
            offset_of!(RveHost, physics_get_collider),
            offset_of!(RveHost, script_enabled) + size_of::<Option<RveScriptEnabledFn>>()
        );
    }

    #[test]
    fn component_callbacks_append_after_the_v18_physics_tail() {
        use std::mem::{offset_of, size_of};

        assert_eq!(
            offset_of!(RveHost, light_get),
            offset_of!(RveHost, physics_shape_cast) + size_of::<Option<RvePhysicsShapeCastFn>>()
        );
        assert_eq!(
            offset_of!(RveHost, mesh_set_material_path)
                + size_of::<Option<super::RveMeshSetMaterialPathFn>>(),
            offset_of!(RveHost, script_time)
        );
    }

    #[test]
    fn abi20_clock_and_script_callbacks_append_to_the_v19_prefixes() {
        use std::mem::{align_of, offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(super::RVE_SCRIPT_ABI_MIN_VERSION, 3);
        assert_eq!(size_of::<super::RveScriptTime>(), 40);
        assert_eq!(align_of::<super::RveScriptTime>(), 8);
        assert_eq!(offset_of!(super::RveScriptTime, dt), 0);
        assert_eq!(offset_of!(super::RveScriptTime, unscaled_dt), 4);
        assert_eq!(offset_of!(super::RveScriptTime, elapsed), 8);
        assert_eq!(offset_of!(super::RveScriptTime, unscaled_elapsed), 16);
        assert_eq!(offset_of!(super::RveScriptTime, fixed_dt), 24);
        assert_eq!(offset_of!(super::RveScriptTime, scale), 28);
        assert_eq!(offset_of!(super::RveScriptTime, frame), 32);

        assert_eq!(
            offset_of!(super::RveHost, script_time),
            offset_of!(super::RveHost, mesh_set_material_path)
                + size_of::<Option<super::RveMeshSetMaterialPathFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, set_time_scale),
            offset_of!(super::RveHost, script_time) + size_of::<super::RveScriptTime>()
        );
        assert_eq!(
            offset_of!(super::RveHost, schedule_timer),
            offset_of!(super::RveHost, set_time_scale)
                + size_of::<Option<super::RveSetTimeScaleFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, cancel_timer),
            offset_of!(super::RveHost, schedule_timer)
                + size_of::<Option<super::RveScheduleTimerFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, save_get),
            offset_of!(super::RveHost, cancel_timer) + size_of::<Option<super::RveCancelTimerFn>>()
        );

        assert_eq!(
            size_of::<super::RveScriptDescV19>(),
            offset_of!(super::RveScriptDesc, on_fixed_update)
        );
        assert_eq!(
            offset_of!(super::RveScriptDesc, on_late_update),
            offset_of!(super::RveScriptDesc, on_fixed_update)
                + size_of::<Option<super::RveUpdateFn>>()
        );
        assert_eq!(
            offset_of!(super::RveScriptDesc, on_timer),
            offset_of!(super::RveScriptDesc, on_late_update)
                + size_of::<Option<super::RveUpdateFn>>()
        );
        assert_eq!(
            offset_of!(super::RveScriptDesc, set_property),
            offset_of!(super::RveScriptDesc, on_timer) + size_of::<Option<super::RveTimerFn>>()
        );
        assert_eq!(
            size_of::<super::RveScriptDescV22>(),
            offset_of!(super::RveScriptDescV22, set_property)
                + size_of::<Option<super::RveSetPropertyFn>>()
        );
        assert_eq!(
            offset_of!(super::RveScriptDesc, animation_marker),
            size_of::<super::RveScriptDescV22>()
        );
        assert_eq!(
            size_of::<super::RveScriptDescV28>(),
            offset_of!(super::RveScriptDescV28, animation_marker)
                + size_of::<Option<super::RveAnimationMarkerFn>>()
        );
        assert_eq!(
            offset_of!(super::RveScriptDesc, joint_break),
            size_of::<super::RveScriptDescV28>()
        );
        assert_eq!(
            size_of::<super::RveScriptDesc>(),
            offset_of!(super::RveScriptDesc, joint_break)
                + size_of::<Option<super::RveJointBreakFn>>()
        );
        assert_eq!(
            size_of::<super::RveScriptDescV20>(),
            offset_of!(super::RveScriptDescV20, on_timer) + size_of::<Option<super::RveTimerFn>>()
        );
    }

    #[test]
    fn abi21_callbacks_append_after_the_abi20_host_tail() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(
            offset_of!(super::RveHost, save_set),
            offset_of!(super::RveHost, save_get) + size_of::<Option<super::RveSaveGetFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, save_delete),
            offset_of!(super::RveHost, save_set) + size_of::<Option<super::RveSaveSetFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, save_has),
            offset_of!(super::RveHost, save_delete) + size_of::<Option<super::RveSaveKeyFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, save_flush),
            offset_of!(super::RveHost, save_keys) + size_of::<Option<super::RveSaveKeysFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, object_keep_on_load),
            offset_of!(super::RveHost, save_flush) + size_of::<Option<super::RveSaveFlushFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, object_set_keep_on_load),
            offset_of!(super::RveHost, object_keep_on_load)
                + size_of::<Option<super::RveObjectBoolQueryFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, object_script),
            offset_of!(super::RveHost, object_set_keep_on_load)
                + size_of::<Option<super::RveObjectSetBoolFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, script_ref_get),
            offset_of!(super::RveHost, object_script)
                + size_of::<Option<super::RveObjectScriptFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, script_ref_set),
            offset_of!(super::RveHost, script_ref_get)
                + size_of::<Option<super::RveScriptRefGetFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, script_ref_send),
            offset_of!(super::RveHost, script_ref_set)
                + size_of::<Option<super::RveScriptRefSetFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, script_ref_enabled),
            offset_of!(super::RveHost, script_ref_send)
                + size_of::<Option<super::RveScriptRefSetFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, script_ref_set_enabled),
            offset_of!(super::RveHost, script_ref_enabled)
                + size_of::<Option<super::RveObjectBoolQueryFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, scene_load),
            offset_of!(super::RveHost, script_ref_set_enabled)
                + size_of::<Option<super::RveObjectSetBoolFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, scene_current),
            offset_of!(super::RveHost, scene_load) + size_of::<Option<super::RveSceneLoadFn>>()
        );
    }

    #[test]
    fn abi23_app_quit_callback_appends_after_the_scene_host_tail() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(super::RVE_SCRIPT_ABI_MIN_VERSION, 3);
        assert_eq!(
            offset_of!(super::RveHost, app_quit),
            offset_of!(super::RveHost, scene_current)
                + size_of::<Option<super::RveSceneCurrentFn>>()
        );
        assert_eq!(
            offset_of!(super::RveHost, window_fullscreen),
            offset_of!(super::RveHost, app_quit) + size_of::<Option<super::RveAppQuitFn>>()
        );
    }

    #[test]
    fn abi24_window_and_dialog_callbacks_append_after_the_abi23_quit_callback() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<Option<super::RveWindowFullscreenFn>>(), pointer);
        assert_eq!(
            offset_of!(super::RveHost, window_set_fullscreen),
            offset_of!(super::RveHost, window_fullscreen) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, window_screenshot),
            offset_of!(super::RveHost, window_set_fullscreen) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, file_dialog_open),
            offset_of!(super::RveHost, window_screenshot) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, file_dialog_poll),
            offset_of!(super::RveHost, file_dialog_open) + pointer
        );
        assert_eq!(offset_of!(super::RveFileDialog, title), pointer);
        assert_eq!(size_of::<super::RveFileDialog>(), pointer * 9);
        assert_eq!(size_of::<super::RveFileDialogFilter>(), pointer * 4);
        assert_eq!(super::RVE_FILE_DIALOG_PICK_FOLDER, 3);
    }

    #[test]
    fn abi25_interrupt_flag_appends_after_the_abi24_dialog_callbacks() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        let pointer = size_of::<usize>();
        assert_eq!(
            offset_of!(super::RveHost, interrupt),
            offset_of!(super::RveHost, file_dialog_poll) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, audio_stop_source_fade),
            offset_of!(super::RveHost, interrupt) + pointer
        );
    }

    #[test]
    fn abi26_audio_callbacks_append_after_the_abi25_interrupt_flag() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, audio_stop_source_fade),
            offset_of!(super::RveHost, audio_stop_voice_fade),
            offset_of!(super::RveHost, audio_set_group_effects),
            offset_of!(super::RveHost, audio_play_clip_playback),
            offset_of!(super::RveHost, audio_get_source_playback),
            offset_of!(super::RveHost, audio_set_source_playback),
        ];
        assert_eq!(tail[0], offset_of!(super::RveHost, interrupt) + pointer);
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(offset_of!(super::RveHost, ui_language), tail[5] + pointer);
        assert_eq!(size_of::<super::RveAudioPlayback>(), 8);
        assert_eq!(offset_of!(super::RveAudioPlayback, fade_in), 4);
        assert_eq!(size_of::<super::RveAudioGroupEffects>(), 24);
        assert_eq!(offset_of!(super::RveAudioGroupEffects, reverb), 12);
    }

    #[test]
    fn abi27_ui_language_callbacks_append_after_the_abi26_audio_tail() {
        use std::mem::{offset_of, size_of};

        assert_eq!(RVE_SCRIPT_ABI_VERSION, 43);
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<Option<super::RveUiLanguageFn>>(), pointer);
        assert_eq!(
            offset_of!(super::RveHost, ui_language),
            offset_of!(super::RveHost, audio_set_source_playback) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, ui_set_language),
            offset_of!(super::RveHost, ui_language) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, audio_set_param),
            offset_of!(super::RveHost, ui_set_language) + pointer
        );
    }

    #[test]
    fn abi29_appends_audio_event_callbacks_without_changing_old_audio_layouts() {
        use std::mem::{offset_of, size_of};

        let pointer = size_of::<usize>();
        assert_eq!(
            size_of::<Option<super::RveAudioParamVisitorFn>>(),
            size_of::<super::RveAudioParamVisitorFn>()
        );
        let tail = [
            offset_of!(super::RveHost, audio_set_param),
            offset_of!(super::RveHost, audio_push_mix),
            offset_of!(super::RveHost, audio_pop_mix),
            offset_of!(super::RveHost, audio_play_clip_params),
            offset_of!(super::RveHost, audio_get_source_params),
            offset_of!(super::RveHost, audio_set_source_params),
            offset_of!(super::RveHost, audio_set_source_param),
        ];
        assert_eq!(
            tail[0],
            offset_of!(super::RveHost, ui_set_language) + pointer
        );
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, audio_set_spatializer),
            tail[6] + size_of::<Option<super::RveAudioSetSourceParamFn>>()
        );

        assert_eq!(size_of::<super::RveAudioParams>(), 24);
        assert_eq!(offset_of!(super::RveAudioParams, position), 12);
        assert_eq!(size_of::<super::RveAudioSourceState>(), 36);
        assert_eq!(offset_of!(super::RveAudioSourceState, force_mono), 32);
        assert_eq!(size_of::<super::RveAudioPlayExParams>(), 48);
        assert_eq!(offset_of!(super::RveAudioPlayExParams, force_mono), 44);
        assert_eq!(size_of::<super::RveAudioPlayback>(), 8);
        assert_eq!(offset_of!(super::RveAudioPlayback, fade_in), 4);
        assert_eq!(size_of::<super::RveAudioEventParam>(), 24);
        assert_eq!(offset_of!(super::RveAudioEventParam, value), 16);
    }

    #[test]
    fn trigger_effects_round_trip_through_the_c_layout_and_unknown_modes_fail() {
        use super::{GamepadTriggerEffect, RveTriggerEffect};
        let mut zones = [0; super::RVE_TRIGGER_ZONES];
        zones[3] = 8;
        for effect in [
            GamepadTriggerEffect::Off,
            GamepadTriggerEffect::Feedback {
                start: 2,
                strength: 5,
            },
            GamepadTriggerEffect::Weapon {
                start: 2,
                end: 6,
                strength: 8,
            },
            GamepadTriggerEffect::Vibration {
                start: 0,
                strength: 3,
                frequency: 40,
            },
            GamepadTriggerEffect::Zones { zones },
        ] {
            assert_eq!(
                GamepadTriggerEffect::from_abi(&effect.to_abi()),
                Some(effect)
            );
        }
        let unknown = RveTriggerEffect {
            mode: 99,
            ..RveTriggerEffect::default()
        };
        assert_eq!(GamepadTriggerEffect::from_abi(&unknown), None);
        let large = RveTriggerEffect {
            mode: super::RVE_TRIGGER_EFFECT_FEEDBACK,
            start: 1000,
            ..RveTriggerEffect::default()
        };
        assert_eq!(
            GamepadTriggerEffect::from_abi(&large),
            Some(GamepadTriggerEffect::Feedback {
                start: u8::MAX,
                strength: 0,
            })
        );
    }

    #[test]
    fn pad_kinds_round_trip_by_code_and_name() {
        use super::GamepadKind;
        for kind in GamepadKind::ALL {
            assert_eq!(GamepadKind::from_code(kind.code()), Some(kind));
            assert_eq!(GamepadKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(GamepadKind::from_code(99), None);
    }

    #[test]
    fn abi33_gamepad_callbacks_follow_the_ripple_callback_in_order() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, mesh_set_ripple_strength),
            offset_of!(super::RveHost, gamepad_device),
            offset_of!(super::RveHost, gamepad_rumble_triggers),
            offset_of!(super::RveHost, gamepad_set_light),
            offset_of!(super::RveHost, gamepad_set_player_lights),
            offset_of!(super::RveHost, gamepad_set_trigger_effect),
            offset_of!(super::RveHost, gamepad_play_preset),
            offset_of!(super::RveHost, gamepad_stop_preset),
        ];
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, scene_wind),
            tail[7] + 5 * pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, scene_set_wind),
            tail[7] + 6 * pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, object_local_position64),
            tail[7] + 27 * pointer
        );
        assert_eq!(size_of::<super::RveGamepadTouch>(), 12);
        assert_eq!(size_of::<super::RveGamepadDevice>(), 32);
        assert_eq!(offset_of!(super::RveGamepadDevice, touch), 8);
        assert_eq!(size_of::<super::RveTriggerEffect>(), 32);
        assert_eq!(offset_of!(super::RveTriggerEffect, zones), 20);
    }

    #[test]
    fn abi35_wind_callbacks_append_after_the_abi34_fog_prefix() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        assert_eq!(super::RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(
            offset_of!(super::RveHost, scene_wind),
            offset_of!(super::RveHost, fog_set_quality) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, scene_set_wind),
            offset_of!(super::RveHost, scene_wind) + pointer
        );
        assert_eq!(
            offset_of!(super::RveHost, nav_find_path),
            offset_of!(super::RveHost, scene_set_wind) + pointer
        );
    }

    #[test]
    fn abi37_joint_callbacks_append_after_the_abi36_navigation_tail() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, nav_find_path),
            offset_of!(super::RveHost, physics_get_joint),
            offset_of!(super::RveHost, physics_set_joint),
            offset_of!(super::RveHost, physics_remove_joint),
            offset_of!(super::RveHost, physics_get_ccd),
            offset_of!(super::RveHost, physics_set_ccd),
        ];
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, object_local_position64),
            tail[5] + 15 * pointer
        );
        assert_eq!(offset_of!(super::RveJointValue, kind), 8);
        assert_eq!(offset_of!(super::RveJointValue, limits_deg), 48);
        assert_eq!(offset_of!(super::RveJointValue, break_torque), 88);
        assert_eq!(offset_of!(super::RveJointValue, has_connected_anchor), 92);
        assert_eq!(size_of::<super::RveJointValue>(), 96);
        assert_eq!(size_of::<super::RveJointBreakEvent>(), 16);
        assert_eq!(
            [
                super::RVE_JOINT_FIXED,
                super::RVE_JOINT_BALL_SOCKET,
                super::RVE_JOINT_HINGE,
                super::RVE_JOINT_DISTANCE,
                super::RVE_JOINT_SPRING,
                super::RVE_JOINT_NONE,
            ],
            [0, 1, 2, 3, 4, u32::MAX]
        );
    }

    #[test]
    fn abi39_spline_callbacks_append_after_the_abi38_ccd_tail() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, physics_set_ccd),
            offset_of!(super::RveHost, spline_get),
            offset_of!(super::RveHost, spline_set),
            offset_of!(super::RveHost, spline_remove),
            offset_of!(super::RveHost, spline_edit_point),
            offset_of!(super::RveHost, spline_length),
            offset_of!(super::RveHost, spline_sample),
        ];
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, object_local_position64),
            tail[6] + 9 * pointer
        );
        assert_eq!(size_of::<super::RveSplineInfo>(), 12);
        assert_eq!(size_of::<super::RveSplinePoint>(), 36);
        assert_eq!(offset_of!(super::RveSplinePoint, out_tangent), 24);
        assert_eq!(size_of::<super::RveSplineSample>(), 32);
        assert_eq!(offset_of!(super::RveSplineSample, t), 24);
        assert_eq!(
            [
                super::RVE_SPLINE_LINEAR,
                super::RVE_SPLINE_CATMULL_ROM,
                super::RVE_SPLINE_BEZIER,
            ],
            [0, 1, 2]
        );
        assert_eq!(
            [
                super::RVE_SPLINE_OK,
                super::RVE_SPLINE_EMPTY,
                super::RVE_SPLINE_REJECTED,
            ],
            [0, 1, 2]
        );
        assert_eq!(
            [
                super::RVE_SPLINE_POINT_INSERT,
                super::RVE_SPLINE_POINT_SET,
                super::RVE_SPLINE_POINT_REMOVE,
            ],
            [0, 1, 2]
        );
        assert_eq!(
            [super::RVE_SPLINE_BY_T, super::RVE_SPLINE_BY_DISTANCE],
            [0, 1]
        );
    }

    #[test]
    fn abi40_terrain_layout_and_codes_are_stable() {
        use super::*;
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let abi39_size = offset_of!(RveHost, spline_sample) + pointer;
        #[cfg(target_pointer_width = "64")]
        assert_eq!(abi39_size, 1736);
        assert_eq!(offset_of!(RveHost, terrain_sample), abi39_size);
        assert_eq!(offset_of!(RveHost, terrain_is_loaded), abi39_size + pointer);
        assert_eq!(
            offset_of!(RveHost, object_local_position64),
            abi39_size + 8 * pointer
        );
        assert_eq!(offset_of!(RveTerrainLayer, weight), 8);
        assert_eq!(size_of::<RveTerrainLayer>(), 16);
        assert_eq!(offset_of!(RveTerrainSample, normal), 8);
        assert_eq!(offset_of!(RveTerrainSample, flags), 32);
        assert_eq!(offset_of!(RveTerrainSample, layer_count), 36);
        assert_eq!(offset_of!(RveTerrainSample, layers), 40);
        assert_eq!(size_of::<RveTerrainSample>(), 168);
        assert_eq!(
            [
                RVE_TERRAIN_OK,
                RVE_TERRAIN_OUTSIDE,
                RVE_TERRAIN_NOT_LOADED,
                RVE_TERRAIN_INVALID_OBJECT,
                RVE_TERRAIN_INVALID_POINT,
                RVE_TERRAIN_UNAVAILABLE,
                RVE_TERRAIN_INVALID_ARGUMENT
            ],
            [0, 1, 2, 3, 4, 5, 6]
        );
        assert_eq!(
            [RVE_TERRAIN_ALLOW_APPROXIMATE, RVE_TERRAIN_APPROXIMATE],
            [1, 1]
        );
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn abi42_appends_nullable_callbacks_after_the_complete_abi41_prefix() {
        use super::*;
        use std::mem::{align_of, offset_of, size_of};
        let fields = [
            offset_of!(RveHost, trail_command),
            offset_of!(RveHost, object_local_position64),
            offset_of!(RveHost, object_set_local_position64),
            offset_of!(RveHost, object_world_position64),
            offset_of!(RveHost, object_set_world_position64),
            offset_of!(RveHost, spawn64),
            offset_of!(RveHost, contact_point64),
            offset_of!(RveHost, nav_find_path64),
            offset_of!(RveHost, raycast64),
            offset_of!(RveHost, physics_overlap64),
            offset_of!(RveHost, physics_raycast_all64),
            offset_of!(RveHost, physics_shape_cast64),
            offset_of!(RveHost, spline_sample64),
            offset_of!(RveHost, trail_add_point64),
            offset_of!(RveHost, audio_play_clip64),
            offset_of!(RveHost, audio_set_voice_position64),
        ];
        assert_eq!(fields[1], 1800);
        for offsets in fields.windows(2) {
            assert_eq!(offsets[1] - offsets[0], size_of::<usize>());
        }
        assert_eq!(
            offset_of!(RveHost, character_command),
            1800 + 15 * size_of::<usize>()
        );
        assert_eq!(
            (
                size_of::<RveRaycastHit64>(),
                align_of::<RveRaycastHit64>(),
                offset_of!(RveRaycastHit64, normal)
            ),
            (48, 8, 32)
        );
        assert_eq!(
            (
                size_of::<RveSpawnOptions64>(),
                align_of::<RveSpawnOptions64>(),
                offset_of!(RveSpawnOptions64, position)
            ),
            (120, 8, 96)
        );
        assert_eq!(
            (
                size_of::<RveSplineSample64>(),
                align_of::<RveSplineSample64>(),
                offset_of!(RveSplineSample64, tangent)
            ),
            (48, 8, 24)
        );
        assert_eq!(
            (
                size_of::<RveAudioPlayExParams64>(),
                align_of::<RveAudioPlayExParams64>(),
                offset_of!(RveAudioPlayExParams64, follow)
            ),
            (64, 8, 40)
        );
    }

    #[test]
    fn abi41_ribbon_callbacks_append_after_the_abi40_terrain_tail() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, terrain_is_loaded),
            offset_of!(super::RveHost, spline_mesh_get),
            offset_of!(super::RveHost, spline_mesh_set),
            offset_of!(super::RveHost, trail_get),
            offset_of!(super::RveHost, trail_set),
            offset_of!(super::RveHost, trail_add_point),
            offset_of!(super::RveHost, trail_command),
        ];
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, object_local_position64),
            tail[6] + pointer
        );
        assert_eq!(size_of::<super::RveSplineMeshValue>(), 24);
        assert_eq!(offset_of!(super::RveSplineMeshValue, color), 8);
        assert_eq!(size_of::<super::RveTrailValue>(), 32);
        assert_eq!(offset_of!(super::RveTrailValue, fade_time), 12);
        assert_eq!(offset_of!(super::RveTrailValue, color), 16);
        assert_eq!(
            [
                super::RVE_RIBBON_OK,
                super::RVE_RIBBON_EMPTY,
                super::RVE_RIBBON_REJECTED,
            ],
            [0, 1, 2]
        );
        assert_eq!([super::RVE_TRAIL_BREAK, super::RVE_TRAIL_CLEAR], [0, 1]);
    }

    #[test]
    fn abi36_navigation_callback_ends_the_abi36_prefix() {
        use std::mem::{offset_of, size_of};
        assert_eq!(super::RVE_SCRIPT_ABI_VERSION, 43);
        assert_eq!(
            offset_of!(super::RveHost, physics_get_joint),
            offset_of!(super::RveHost, nav_find_path) + size_of::<usize>()
        );
        assert_eq!(
            [
                super::RVE_NAV_COMPLETE,
                super::RVE_NAV_PARTIAL,
                super::RVE_NAV_UNAVAILABLE,
                super::RVE_NAV_START_OFF_MESH,
                super::RVE_NAV_SEARCH_LIMIT,
                super::RVE_NAV_PATH_TOO_LONG,
                super::RVE_NAV_INVALID_POINT,
            ],
            [0, 1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn abi34_fog_callbacks_follow_the_gamepad_callbacks_in_order() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, gamepad_stop_preset),
            offset_of!(super::RveHost, fog_get),
            offset_of!(super::RveHost, fog_set),
            offset_of!(super::RveHost, fog_get_quality),
            offset_of!(super::RveHost, fog_set_quality),
        ];
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, object_local_position64),
            tail[4] + 23 * pointer
        );
        assert_eq!(size_of::<super::RveFogState>(), 80);
        assert_eq!(offset_of!(super::RveFogState, quality), 72);
        assert_eq!(offset_of!(super::RveFogState, receive_shadows), 76);
        assert_eq!(
            [
                super::RVE_FOG_QUALITY_GLOBAL,
                super::RVE_FOG_QUALITY_LOW,
                super::RVE_FOG_QUALITY_MEDIUM,
                super::RVE_FOG_QUALITY_HIGH,
                super::RVE_FOG_QUALITY_OFF,
            ],
            [0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn abi32_ripple_callback_keeps_the_wetness_and_material_factor_abi() {
        use std::mem::{offset_of, size_of};
        let pointer = size_of::<usize>();
        let ripple_offset = offset_of!(super::RveHost, mesh_set_ripple_strength);
        assert_eq!(
            ripple_offset,
            offset_of!(super::RveHost, mesh_set_wetness) + pointer
        );
        assert_eq!(size_of::<super::RveMeshMaterialParams>(), 36);
    }

    #[test]
    fn abi30_appends_acoustic_callbacks_after_the_abi29_audio_tail() {
        use std::mem::{offset_of, size_of};

        assert_eq!(super::RVE_SCRIPT_ABI_VERSION, 43);
        let pointer = size_of::<usize>();
        let tail = [
            offset_of!(super::RveHost, audio_set_spatializer),
            offset_of!(super::RveHost, audio_get_spatializer),
            offset_of!(super::RveHost, audio_set_acoustic_group),
            offset_of!(super::RveHost, object_set_acoustic_group),
        ];
        assert_eq!(
            tail[0],
            offset_of!(super::RveHost, audio_set_source_param) + pointer
        );
        for pair in tail.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(
            offset_of!(super::RveHost, mesh_set_wetness),
            tail[3] + size_of::<Option<super::RveObjectSetAcousticGroupFn>>()
        );
        assert_eq!(
            [super::RVE_SPATIALIZER_HRTF, super::RVE_SPATIALIZER_PANNING],
            [0, 1]
        );
        assert_eq!(
            [
                super::RVE_ACOUSTIC_GROUP_AUTO,
                super::RVE_ACOUSTIC_GROUP_DETAIL,
                super::RVE_ACOUSTIC_GROUP_PROXY,
                super::RVE_ACOUSTIC_GROUP_OFF,
            ],
            [0, 1, 2, 3]
        );
    }
}
