//! Gamepad input for RVE: an SDL3 backend, a pure event translator, and a slot mapper that
//! assigns up to four pads to slots 1..=4 and builds processed snapshots.

mod backend;
mod capture;
pub use capture::JoystickInfo;
mod effects;
mod gate;
mod mapper;
mod preset;
mod steam;
mod translate;

pub use backend::{GamepadBackend, PadInfo};
pub use effects::{MAX_TRIGGER_STRENGTH, encode_trigger_effect};
pub use gate::PadGate;
pub use mapper::{
    GamepadMapper, GamepadSnapshot, GamepadTuning, PadSnapshot, SLOT_COUNT, TOUCH_FINGERS,
    TouchPoint,
};
pub use preset::{
    BUILT_IN_DEVICES, CurveKey, CustomDevice, Interpolation, MAX_PRESET_SECONDS,
    PAD_PRESET_EXTENSION, PadPreset, PlayState, PlayerLightsKey, PresetCache, PresetChannel,
    PresetFrame, PresetTrack, PresetTrigger, TriggerEffectKey, TriggerMode, device_capabilities,
    new_guid, play_state, sample_curve,
};
pub use translate::MapperEvent;

/// Версия крейта `engine-input`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
