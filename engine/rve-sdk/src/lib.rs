//! Source SDK for Rust scripts loaded by the RVE player.
//!
//! The guest ABI catches Rust unwinds at every exported callback. A game profile using
//! `panic = "abort"` still terminates the process on panic because aborting panics cannot unwind.

pub mod abi;
mod characters;
mod components;
mod joint;
mod math;
/// Call-scoped path queries over the scene navigation mesh (ABI 36).
pub mod navigation;
mod physics64;
pub use physics64::PhysicsRaycastHit64;
mod platform;
mod ribbon;
/// Call-scoped runtime scene API (ABI 35).
pub mod scene;
mod spline;
pub mod terrain;

/// Version of this SDK crate, as declared in its `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use abi::RveScriptTime;
pub use abi::{
    GamepadAxis, GamepadButton, GamepadKind, GamepadTrigger, GamepadTriggerEffect, Key,
    MouseButton, PhysicalInput,
};
use abi::{
    RVE_ANTI_ALIASING_DLSS, RVE_ANTI_ALIASING_FSR, RVE_ANTI_ALIASING_FXAA, RVE_ANTI_ALIASING_NONE,
    RVE_ANTI_ALIASING_TAA, RVE_BODY_DYNAMIC, RVE_BODY_KINEMATIC, RVE_BODY_STATIC, RVE_COLLIDER_BOX,
    RVE_COLLIDER_CAPSULE, RVE_COLLIDER_CONVEX_MESH, RVE_COLLIDER_SPHERE,
    RVE_COLLIDER_TRIANGLE_MESH, RVE_NET_INVALID_INPUT, RVE_NET_MODE_CLIENT, RVE_NET_MODE_HOST,
    RVE_NET_MODE_SERVER, RVE_NET_OK, RVE_NET_TARGET_ALL, RVE_NET_TARGET_PEER,
    RVE_NET_TARGET_SERVER, RVE_QUERY_BOX, RVE_QUERY_CAPSULE, RVE_QUERY_SPHERE, RVE_TONEMAPPER_ACES,
    RVE_TONEMAPPER_NEUTRAL, RVE_TONEMAPPER_NONE, RVE_VALUE_ARRAY, RVE_VALUE_BOOL, RVE_VALUE_FLOAT,
    RVE_VALUE_INT, RVE_VALUE_STR, RveArray, RveCameraSettings, RveCharacterMoveResult,
    RveColliderValue, RveControllerValue, RveHost, RveParams, RvePostProcessSettings,
    RveQueryOptions, RveQueryShape, RveRaycastHit, RveRigidBodyValue, RveScreenShaderState, RveStr,
    RveTime, RveTransform, RveValue, RveValueData,
};
use abi::{
    RVE_UI_EVENT_BLUR, RVE_UI_EVENT_CANCEL, RVE_UI_EVENT_CLICK, RVE_UI_EVENT_FOCUS,
    RVE_UI_EVENT_HOVER_ENTER, RVE_UI_EVENT_HOVER_EXIT, RVE_UI_EVENT_SUBMIT,
    RVE_UI_EVENT_VALUE_CHANGED, RVE_UI_INVALID_INPUT, RVE_UI_OK, RVE_UI_PROP_CANVAS_LAYER,
    RVE_UI_PROP_CANVAS_VISIBLE, RVE_UI_PROP_COLOR, RVE_UI_PROP_INTERACTABLE, RVE_UI_PROP_TEXT,
    RVE_UI_PROP_VALUE, RVE_UI_PROP_VISIBLE, RVE_UI_VALUE_BOOL, RVE_UI_VALUE_COLOR,
    RVE_UI_VALUE_INDEX, RVE_UI_VALUE_INTEGER, RVE_UI_VALUE_NONE, RVE_UI_VALUE_NUMBER,
    RVE_UI_VALUE_TEXT, RveUiRect, RveUiValue,
};
pub use characters::*;
pub use components::{ComponentError, FogQuality, LightKind, MAX_LOD_READ};
pub use joint::{HingeMotor, Joint, JointBreak, JointKind};
pub use math::{Quat, Vec3};
pub use platform::{FileDialog, FileDialogFilter, FileDialogId, FileDialogKind, FileDialogPoll};
pub use ribbon::{RibbonError, SplineMesh, Trail};
pub use spline::{Spline, SplineError, SplineKind, SplinePoint, SplineSample, SplineSample64};
use std::collections::BTreeMap;
use std::marker::PhantomData;

/// Owned script value, independent of the borrowed ABI memory.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Boolean value.
    Bool(bool),
    /// Signed integer value.
    Int(i64),
    /// Floating-point value.
    Float(f64),
    /// Owned UTF-8 string.
    String(String),
    /// Ordered array of values.
    Array(Vec<Value>),
    /// A reference to a world object.
    Object(Object),
    /// A virtual asset path.
    Asset(String),
}

/// Owned script parameters in deterministic key order.
pub type Params = BTreeMap<String, Value>;

/// A malformed borrowed ABI value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValueError(
    /// Description of malformed ABI data.
    pub String,
);

impl std::fmt::Display for ValueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValueError {}

impl RveValue {
    /// Copies a borrowed ABI value into guest-owned memory.
    ///
    /// # Safety
    /// All nonempty strings and arrays reachable from this value must point to initialized,
    /// readable storage for the duration of this call. The `tag` must select the active union
    /// field.
    pub unsafe fn into_owned(self) -> Result<Value, ValueError> {
        // SAFETY: the caller guarantees pointer validity and tag/union agreement.
        unsafe { owned_value(self) }
    }
}

impl RveParams {
    /// Copies a borrowed ABI parameter table into guest-owned memory.
    ///
    /// # Safety
    /// If `len` is nonzero, `entries` must point to `len` initialized entries. Every key and
    /// value must satisfy the pointer contract of [`RveValue::into_owned`]. Duplicate keys are
    /// rejected.
    pub unsafe fn into_owned(self) -> Result<Params, ValueError> {
        if self.len == 0 {
            return Ok(Params::new());
        }
        if self.entries.is_null() {
            return Err(ValueError("null parameter entries".to_owned()));
        }
        // SAFETY: validated non-null and guaranteed readable by the caller.
        let entries = unsafe { std::slice::from_raw_parts(self.entries, self.len) };
        let mut params = Params::new();
        for entry in entries {
            // SAFETY: the caller guarantees each borrowed key is readable UTF-8.
            let key = unsafe { entry.key.to_str() }
                .map_err(|error| ValueError(format!("parameter key is not UTF-8: {error}")))?
                .to_owned();
            // SAFETY: inherited from this method's contract.
            let value = unsafe { entry.value.into_owned() }?;
            if params.insert(key.clone(), value).is_some() {
                return Err(ValueError(format!("duplicate parameter key {key:?}")));
            }
        }
        Ok(params)
    }
}

unsafe fn owned_value(value: RveValue) -> Result<Value, ValueError> {
    use abi::{
        RVE_VALUE_ARRAY, RVE_VALUE_ASSET, RVE_VALUE_BOOL, RVE_VALUE_FLOAT, RVE_VALUE_INT,
        RVE_VALUE_OBJECT, RVE_VALUE_STR,
    };
    match value.tag {
        RVE_VALUE_BOOL => {
            // SAFETY: the tag selects the bool union field.
            Ok(Value::Bool(unsafe { value.data.boolean }))
        }
        RVE_VALUE_INT => {
            // SAFETY: the tag selects the i64 union field.
            Ok(Value::Int(unsafe { value.data.integer }))
        }
        RVE_VALUE_FLOAT => {
            // SAFETY: the tag selects the f64 union field.
            Ok(Value::Float(unsafe { value.data.float }))
        }
        RVE_VALUE_STR | RVE_VALUE_ASSET => {
            // SAFETY: the tag selects the borrowed string union field.
            let string = unsafe { value.data.string };
            // SAFETY: forwarded from the caller's contract.
            let string = unsafe { string.to_str() }
                .map_err(|error| ValueError(format!("value string is not UTF-8: {error}")))?;
            if value.tag == RVE_VALUE_ASSET {
                Ok(Value::Asset(string.to_owned()))
            } else {
                Ok(Value::String(string.to_owned()))
            }
        }
        RVE_VALUE_OBJECT => {
            // SAFETY: the tag selects the object-handle union field.
            Ok(Value::Object(Object {
                handle: unsafe { value.data.object },
            }))
        }
        RVE_VALUE_ARRAY => {
            // SAFETY: the tag selects the borrowed array union field.
            let array = unsafe { value.data.array };
            if array.len == 0 {
                return Ok(Value::Array(Vec::new()));
            }
            if array.ptr.is_null() {
                return Err(ValueError("null array values".to_owned()));
            }
            // SAFETY: forwarded from the caller's pointer contract.
            let values = unsafe { std::slice::from_raw_parts(array.ptr, array.len) };
            values
                .iter()
                .copied()
                // SAFETY: all nested values are covered by the caller's contract.
                .map(|value| unsafe { owned_value(value) })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        tag => Err(ValueError(format!("unknown value tag {tag}"))),
    }
}

/// Local transform exposed to a guest script. Rotation is in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// Local position.
    pub position: [f32; 3],
    /// Local Euler rotation in degrees.
    pub rotation_deg: [f32; 3],
    /// Local scale.
    pub scale: [f32; 3],
}

impl From<RveTransform> for Transform {
    fn from(value: RveTransform) -> Self {
        Self {
            position: value.position,
            rotation_deg: value.rotation_deg,
            scale: value.scale,
        }
    }
}

impl From<Transform> for RveTransform {
    fn from(value: Transform) -> Self {
        Self {
            position: value.position,
            rotation_deg: value.rotation_deg,
            scale: value.scale,
        }
    }
}

/// Camera anti-aliasing mode supported by the renderer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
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

impl AntiAliasing {
    /// Converts a stable ABI code into a supported anti-aliasing mode.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            RVE_ANTI_ALIASING_FXAA => Some(Self::Fxaa),
            RVE_ANTI_ALIASING_NONE => Some(Self::None),
            RVE_ANTI_ALIASING_TAA => Some(Self::Taa),
            RVE_ANTI_ALIASING_FSR => Some(Self::Fsr),
            RVE_ANTI_ALIASING_DLSS => Some(Self::Dlss),
            _ => None,
        }
    }

    /// Returns the stable ABI code for this mode.
    pub const fn code(self) -> u32 {
        self as u32
    }
}

/// HDR-to-display tone mapping operator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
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

impl Tonemapper {
    /// Converts a stable ABI code into a supported tonemapper.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            RVE_TONEMAPPER_ACES => Some(Self::Aces),
            RVE_TONEMAPPER_NEUTRAL => Some(Self::Neutral),
            RVE_TONEMAPPER_NONE => Some(Self::None),
            _ => None,
        }
    }

    /// Returns the stable ABI code for this tonemapper.
    pub const fn code(self) -> u32 {
        self as u32
    }
}

/// Flattened projection, render, and color settings for one scene camera.
#[derive(Clone, Copy, Debug, PartialEq)]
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

impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            fov_deg: 60.0,
            near: 0.1,
            far: 1000.0,
            render_scale: 1.0,
            clear_color: [0.1, 0.1, 0.12],
            exposure_ev: 0.0,
            anti_aliasing: AntiAliasing::Fxaa,
            tonemapper: Tonemapper::Aces,
        }
    }
}

impl TryFrom<RveCameraSettings> for CameraSettings {
    type Error = ();

    fn try_from(value: RveCameraSettings) -> Result<Self, Self::Error> {
        let settings = Self {
            fov_deg: value.fov_deg,
            near: value.near,
            far: value.far,
            render_scale: value.render_scale,
            clear_color: value.clear_color,
            exposure_ev: value.exposure_ev,
            anti_aliasing: AntiAliasing::from_code(value.anti_aliasing).ok_or(())?,
            tonemapper: Tonemapper::from_code(value.tonemapper).ok_or(())?,
        };
        if settings.is_valid() {
            Ok(settings)
        } else {
            Err(())
        }
    }
}

impl From<CameraSettings> for RveCameraSettings {
    fn from(value: CameraSettings) -> Self {
        Self {
            fov_deg: value.fov_deg,
            near: value.near,
            far: value.far,
            render_scale: value.render_scale,
            clear_color: value.clear_color,
            exposure_ev: value.exposure_ev,
            anti_aliasing: value.anti_aliasing.code(),
            tonemapper: value.tonemapper.code(),
        }
    }
}

impl CameraSettings {
    fn is_valid(self) -> bool {
        self.fov_deg.is_finite()
            && self.fov_deg > 0.0
            && self.fov_deg < 180.0
            && self.near.is_finite()
            && self.far.is_finite()
            && self.near > 0.0
            && self.far > self.near
            && self.render_scale.is_finite()
            && self.render_scale > 0.0
            && self.render_scale <= 1.0
            && self
                .clear_color
                .into_iter()
                .all(|value| value.is_finite() && value >= 0.0)
            && self.exposure_ev.is_finite()
            && (-16.0..=16.0).contains(&self.exposure_ev)
    }
}

/// Lifecycle implemented by a guest script.
pub trait Script: 'static {
    /// Called once before the first update.
    fn on_start(&mut self, _ctx: &mut Context<'_>) {}
    /// Called for each update with the frame delta in seconds.
    fn on_update(&mut self, _ctx: &mut Context<'_>, _dt: f32) {}
    /// Called zero or more times before `on_update`, with the fixed simulation delta.
    fn on_fixed_update(&mut self, _ctx: &mut Context<'_>, _dt: f32) {}
    /// Called after updates, messages, timers, and coroutines for this frame.
    fn on_late_update(&mut self, _ctx: &mut Context<'_>, _dt: f32) {}
    /// Called when a timer scheduled by this instance expires.
    fn on_timer(&mut self, _ctx: &mut Context<'_>, _tag: &str) {}
    /// Reads a declared property of this instance. The default returns the value held in the
    /// instance's params: the creation value, or the latest write the host delivered.
    fn get_property(&self, ctx: &Context<'_>, name: &str) -> Option<Value> {
        ctx.properties.get(name).cloned()
    }
    /// Validates a property write made by another script or the editor before any property setter
    /// is called. This hook must be pure: it must not mutate script state, context state, or other
    /// externally visible state. Return an error to reject the pending property batch; no setter
    /// has run at this point.
    fn validate_property(
        &self,
        _ctx: &Context<'_>,
        _name: &str,
        _value: &Value,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Commits a property write after every pending write has passed validation. The default
    /// stores the value in the instance's params. Overrides that keep their own state can return it
    /// from `get_property`. This is an infallible commit hook: it must not reject, panic, or change
    /// unrelated state, and should only update the backing value for this property. The host catches
    /// panics, but cannot roll back arbitrary script state changed by a panicking or stateful setter.
    fn set_property(&mut self, ctx: &mut Context<'_>, name: &str, value: Value) {
        ctx.properties.insert(name.to_owned(), value);
    }
    /// Called when a message is delivered to this script.
    fn on_message(&mut self, _ctx: &mut Context<'_>, _sender: &str, _name: &str, _value: &Value) {}
    /// Called when a named animation marker reaches this object's script.
    fn on_animation_marker(&mut self, _ctx: &mut Context<'_>, _marker: &AnimationMarker) {}
    /// Called when this object begins touching another collider.
    fn on_collision_enter(
        &mut self,
        _ctx: &mut Context<'_>,
        _other: Object,
        _contact: CollisionContact,
    ) {
    }
    /// Called when this object stops touching another collider.
    fn on_collision_exit(&mut self, _ctx: &mut Context<'_>, _other: Object) {}
    /// Called when this object begins overlapping a trigger.
    fn on_trigger_enter(&mut self, _ctx: &mut Context<'_>, _other: Object) {}
    /// Called when this object stops overlapping a trigger.
    fn on_trigger_exit(&mut self, _ctx: &mut Context<'_>, _other: Object) {}
    /// Called once per update frame while this object overlaps a trigger pair. Runs on every frame
    /// of an active pair, including the frame it begins, and not per physics substep.
    fn on_trigger_stay(&mut self, _ctx: &mut Context<'_>, _other: Object) {}
    /// Called when a joint between this object and another body breaks. Runs on both objects; the
    /// joint is already removed.
    fn on_joint_break(&mut self, _ctx: &mut Context<'_>, _event: JointBreak) {}
    /// Called when this instance starts running: it was enabled and its object is active.
    /// Runs right before `on_start` on the first run.
    fn on_enable(&mut self, _ctx: &mut Context<'_>) {}
    /// Called when a running instance stops: it was disabled or its object became inactive.
    fn on_disable(&mut self, _ctx: &mut Context<'_>) {}
    /// Called when the script host is destroyed after this instance has started.
    fn on_destroy(&mut self, _ctx: &mut Context<'_>) {}
    /// Called when a registered developer-console command is submitted.
    fn on_command(&mut self, _ctx: &mut Context<'_>, _name: &str, _args: &[&str]) {}
    /// Called when a network message for this object or broadcast reaches the script.
    fn on_net_message(&mut self, _ctx: &mut Context<'_>, _peer: u32, _name: &str, _value: &Value) {}
    /// Called when a peer connects; delivered to every instance with this callback.
    fn on_peer_connected(&mut self, _ctx: &mut Context<'_>, _peer: u32) {}
    /// Called when a peer disconnects; delivered to every instance with this callback.
    fn on_peer_disconnected(&mut self, _ctx: &mut Context<'_>, _peer: u32, _reason: &str) {}
    /// Called for a UI event on a canvas owned by this object, at the start of update.
    fn on_ui_event(&mut self, _ctx: &mut Context<'_>, _event: UiEvent) {}
}

/// Call-scoped access to the host and this script's object.
///
/// The host pointer is valid only while a guest callback is running. `Context` is deliberately
/// neither `Send` nor `Sync`.
pub struct Context<'a> {
    host: &'a RveHost,
    initial_transform: Transform,
    /// Mutable local transform of this script's object.
    pub transform: Transform,
    /// Console logging and command registration for this script instance.
    pub console: Console<'a>,
    /// Declared property values of this instance; see [`Script::get_property`].
    properties: &'a mut Params,
    declared_properties: &'a [String],
    pending_properties: Vec<(String, Value)>,
    _not_send_or_sync: PhantomData<*const ()>,
}

/// Failure of a save operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveError {
    /// The host does not provide save callbacks.
    Unavailable,
    /// The host rejected the key, value, or current callback phase.
    Rejected,
    /// The host returned a malformed value.
    InvalidValue(ValueError),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "save callbacks are unavailable in this host",
            Self::Rejected => "the host rejected the save operation",
            Self::InvalidValue(error) => return write!(formatter, "invalid save value: {error}"),
        })
    }
}

impl std::error::Error for SaveError {}

/// Call-scoped save-data access from [`Context::save`].
pub struct Save<'a> {
    host: &'a RveHost,
}

impl Save<'_> {
    /// Reads a value, returning `None` when the key does not exist.
    pub fn get(&self, key: &str) -> Result<Option<Value>, SaveError> {
        let callback = self.host.save_get.ok_or(SaveError::Unavailable)?;
        let mut value = RveValue::integer(0);
        // SAFETY: the callback only borrows `key` and writes a value backed by its call context.
        if !unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(key), &mut value) } {
            return Ok(None);
        }
        // SAFETY: the host keeps all nested buffers alive until the current guest callback ends.
        unsafe { value.into_owned() }
            .map(Some)
            .map_err(SaveError::InvalidValue)
    }

    /// Stages a value write for this script callback's transaction.
    pub fn set(&self, key: &str, value: &Value) -> Result<(), SaveError> {
        let callback = self.host.save_set.ok_or(SaveError::Unavailable)?;
        let value = BorrowedAbiValue::new(value);
        // SAFETY: the key and recursive value buffers live through the synchronous callback.
        if unsafe {
            callback(
                self.host.call_ctx(),
                RveStr::from_str_ref(key),
                &value.value,
            )
        } {
            Ok(())
        } else {
            Err(SaveError::Rejected)
        }
    }

    /// Removes a key. Returns `false` when it was not present.
    pub fn delete(&self, key: &str) -> Result<bool, SaveError> {
        let callback = self.host.save_delete.ok_or(SaveError::Unavailable)?;
        // SAFETY: the key bytes live through this synchronous callback.
        Ok(unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(key)) })
    }

    /// Checks whether a key is present.
    pub fn has(&self, key: &str) -> Result<bool, SaveError> {
        let callback = self.host.save_has.ok_or(SaveError::Unavailable)?;
        // SAFETY: the key bytes live through this synchronous callback.
        Ok(unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(key)) })
    }

    /// Returns save keys in sorted order.
    pub fn keys(&self) -> Result<Vec<String>, SaveError> {
        let callback = self.host.save_keys.ok_or(SaveError::Unavailable)?;
        let mut count = 0;
        // SAFETY: the zero-capacity query only writes `count`.
        if !unsafe { callback(self.host.call_ctx(), std::ptr::null_mut(), 0, &mut count) } {
            return Err(SaveError::Rejected);
        }
        let mut keys = vec![RveStr::empty(); count];
        // SAFETY: the host writes at most `count` borrowed strings into this buffer.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                keys.as_mut_ptr(),
                keys.len(),
                &mut count,
            )
        } {
            return Err(SaveError::Rejected);
        }
        keys.into_iter()
            .take(count)
            .map(|key| {
                // SAFETY: each key remains in the host call context until this callback returns.
                unsafe { key.to_str() }
                    .map(str::to_owned)
                    .map_err(|error| SaveError::InvalidValue(ValueError(error.to_string())))
            })
            .collect()
    }

    /// Requests an atomic flush after this callback commits.
    pub fn flush(&self) -> Result<(), SaveError> {
        let callback = self.host.save_flush.ok_or(SaveError::Unavailable)?;
        // SAFETY: the host callback stages a write request in the active transaction.
        if unsafe { callback(self.host.call_ctx()) } {
            Ok(())
        } else {
            Err(SaveError::Rejected)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsoleLevel {
    Log,
    Warning,
    Error,
}

/// Call-scoped console API exposed to a script.
pub struct Console<'a> {
    host: &'a RveHost,
}

/// Read-only snapshot of keyboard, mouse, and wheel input for the current script callback.
pub struct Input<'a> {
    host: &'a RveHost,
}

/// Stick side for [`GamepadState::stick`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GamepadStick {
    Left,
    Right,
}

/// Read-only gamepad snapshot for one slot, or for the aggregate of all slots.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GamepadState {
    state: abi::RveGamepadState,
}

impl GamepadState {
    /// Returns whether a gamepad is connected in this slot (any slot for the aggregate).
    pub fn connected(&self) -> bool {
        self.state.connected != 0
    }

    /// Returns whether a button is currently held.
    pub fn down(&self, button: GamepadButton) -> bool {
        self.state.down & (1 << button as u32) != 0
    }

    /// Returns whether a button became held since the previous script update.
    pub fn pressed(&self, button: GamepadButton) -> bool {
        self.state.pressed & (1 << button as u32) != 0
    }

    /// Returns whether a button became released since the previous script update.
    pub fn released(&self, button: GamepadButton) -> bool {
        self.state.released & (1 << button as u32) != 0
    }

    /// Returns an analog axis value: sticks in [-1, 1] and triggers in [0, 1].
    pub fn axis(&self, axis: GamepadAxis) -> f32 {
        self.state.axes[axis as usize]
    }

    /// Returns a stick as `[x, y]`, with positive `y` pointing up.
    pub fn stick(&self, stick: GamepadStick) -> [f32; 2] {
        match stick {
            GamepadStick::Left => [self.axis(GamepadAxis::LeftX), self.axis(GamepadAxis::LeftY)],
            GamepadStick::Right => [
                self.axis(GamepadAxis::RightX),
                self.axis(GamepadAxis::RightY),
            ],
        }
    }
}

/// Kind, capabilities and touchpad of one gamepad slot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GamepadDevice {
    device: abi::RveGamepadDevice,
}

impl GamepadDevice {
    /// Returns the pad family, or [`GamepadKind::None`] for an empty slot.
    pub fn kind(&self) -> GamepadKind {
        GamepadKind::from_code(self.device.kind).unwrap_or_default()
    }

    /// Returns whether the pad has a capability (`abi::RVE_PAD_CAP_*`).
    pub fn has(&self, capability: u32) -> bool {
        self.device.caps & capability == capability
    }

    /// Returns touchpad finger `finger` (0 or 1) as `(down, [x, y])`, with `x` to the right and
    /// `y` downwards in [0, 1]. Unknown fingers are up.
    pub fn touch(&self, finger: usize) -> (bool, [f32; 2]) {
        self.device
            .touch
            .get(finger)
            .map_or((false, [0.0; 2]), |touch| {
                (touch.down != 0, [touch.x, touch.y])
            })
    }
}

/// Physics query access available during one script callback.
pub struct Physics<'a> {
    host: &'a RveHost,
}

/// Result of a physics raycast.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsRaycastHit {
    pub object: Object,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

/// Result of character capsule movement.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CharacterMove {
    pub translation: [f32; 3],
    pub grounded: bool,
    pub collided: bool,
}

/// Collider shape of a script collider component. Mesh shapes can be read but not written.
/// Appended in ABI v18.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColliderShape {
    Box,
    Sphere,
    Capsule,
    ConvexMesh,
    TriangleMesh,
}

/// Collider component read or written by scripts. `size` is the full box extent; `radius` and
/// `height` apply to spheres and capsules. Appended in ABI v18.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collider {
    pub shape: ColliderShape,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub offset: [f32; 3],
    pub trigger: bool,
}

/// Rigid body kind. Appended in ABI v18.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Static,
    Kinematic,
    Dynamic,
}

/// Rigid body component values. Appended in ABI v18.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigidBody {
    pub kind: BodyKind,
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}

/// Character controller component values. `jump_height` and `use_gravity` drive
/// `Object::simple_move` and `Object::jump`. Appended in ABI v18.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterController {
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

/// Shape of an overlap or cast query. Appended in ABI v18.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QueryShape {
    Sphere { radius: f32 },
    Box { size: [f32; 3] },
    Capsule { radius: f32, height: f32 },
}

/// Options of overlap, raycast-all and shape-cast queries. Appended in ABI v18.
#[derive(Clone, Copy, Debug)]
pub struct QueryOptions<'a> {
    /// Bit `n` enables collider layer `n`.
    pub layer_mask: u32,
    pub include_triggers: bool,
    /// Objects whose bodies are skipped by the query.
    pub ignore: &'a [Object],
}

impl Default for QueryOptions<'_> {
    fn default() -> Self {
        Self {
            layer_mask: u32::MAX,
            include_triggers: false,
            ignore: &[],
        }
    }
}

fn collider_to_abi(value: Collider) -> RveColliderValue {
    RveColliderValue {
        shape: match value.shape {
            ColliderShape::Box => RVE_COLLIDER_BOX,
            ColliderShape::Sphere => RVE_COLLIDER_SPHERE,
            ColliderShape::Capsule => RVE_COLLIDER_CAPSULE,
            ColliderShape::ConvexMesh => RVE_COLLIDER_CONVEX_MESH,
            ColliderShape::TriangleMesh => RVE_COLLIDER_TRIANGLE_MESH,
        },
        trigger: value.trigger,
        size: value.size,
        radius: value.radius,
        height: value.height,
        offset: value.offset,
    }
}

fn collider_from_abi(value: RveColliderValue) -> Result<Collider, PhysicsError> {
    let shape = match value.shape {
        RVE_COLLIDER_BOX => ColliderShape::Box,
        RVE_COLLIDER_SPHERE => ColliderShape::Sphere,
        RVE_COLLIDER_CAPSULE => ColliderShape::Capsule,
        RVE_COLLIDER_CONVEX_MESH => ColliderShape::ConvexMesh,
        RVE_COLLIDER_TRIANGLE_MESH => ColliderShape::TriangleMesh,
        _ => return Err(PhysicsError::InvalidInput),
    };
    Ok(Collider {
        shape,
        size: value.size,
        radius: value.radius,
        height: value.height,
        offset: value.offset,
        trigger: value.trigger,
    })
}

/// Continuous collision detection policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum CcdMode {
    #[default]
    Auto = 0,
    Off = 1,
    On = 2,
}

fn rigid_body_to_abi(value: RigidBody) -> RveRigidBodyValue {
    RveRigidBodyValue {
        kind: match value.kind {
            BodyKind::Static => RVE_BODY_STATIC,
            BodyKind::Kinematic => RVE_BODY_KINEMATIC,
            BodyKind::Dynamic => RVE_BODY_DYNAMIC,
        },
        mass: value.mass,
        linear_damping: value.linear_damping,
        angular_damping: value.angular_damping,
        gravity_scale: value.gravity_scale,
        lock_rotation: value.lock_rotation,
    }
}

fn rigid_body_from_abi(value: RveRigidBodyValue) -> Result<RigidBody, PhysicsError> {
    let kind = match value.kind {
        RVE_BODY_STATIC => BodyKind::Static,
        RVE_BODY_KINEMATIC => BodyKind::Kinematic,
        RVE_BODY_DYNAMIC => BodyKind::Dynamic,
        _ => return Err(PhysicsError::InvalidInput),
    };
    Ok(RigidBody {
        kind,
        mass: value.mass,
        linear_damping: value.linear_damping,
        angular_damping: value.angular_damping,
        gravity_scale: value.gravity_scale,
        lock_rotation: value.lock_rotation,
    })
}

fn controller_to_abi(value: CharacterController) -> RveControllerValue {
    RveControllerValue {
        radius: value.radius,
        height: value.height,
        step_height: value.step_height,
        max_slope_deg: value.max_slope_deg,
        snap_distance: value.snap_distance,
        skin: value.skin,
        push_strength: value.push_strength,
        jump_height: value.jump_height,
        gravity_scale: value.gravity_scale,
        use_gravity: value.use_gravity,
    }
}

fn controller_from_abi(value: RveControllerValue) -> CharacterController {
    CharacterController {
        radius: value.radius,
        height: value.height,
        step_height: value.step_height,
        max_slope_deg: value.max_slope_deg,
        snap_distance: value.snap_distance,
        skin: value.skin,
        push_strength: value.push_strength,
        jump_height: value.jump_height,
        gravity_scale: value.gravity_scale,
        use_gravity: value.use_gravity,
    }
}

fn query_shape_to_abi(shape: QueryShape) -> Result<RveQueryShape, PhysicsError> {
    let value = match shape {
        QueryShape::Sphere { radius } => RveQueryShape {
            kind: RVE_QUERY_SPHERE,
            size: [0.0; 3],
            radius,
            height: 0.0,
        },
        QueryShape::Box { size } => RveQueryShape {
            kind: RVE_QUERY_BOX,
            size,
            radius: 0.0,
            height: 0.0,
        },
        QueryShape::Capsule { radius, height } => RveQueryShape {
            kind: RVE_QUERY_CAPSULE,
            size: [0.0; 3],
            radius,
            height,
        },
    };
    let finite = value
        .size
        .into_iter()
        .chain([value.radius, value.height])
        .all(f32::is_finite);
    if finite {
        Ok(value)
    } else {
        Err(PhysicsError::InvalidInput)
    }
}

/// Contact data for collision-enter callbacks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CollisionContact {
    pub point: [f32; 3],
    /// Points from this script object's collider toward the other collider.
    pub normal: [f32; 3],
}

/// Owned animation marker data delivered by the script host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnimationMarker {
    /// Marker name.
    pub marker: String,
    /// Motion that crossed the marker.
    pub motion: String,
    /// Clip containing the marker.
    pub clip: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhysicsError {
    Unavailable,
    Rejected,
    InvalidInput,
}

impl std::fmt::Display for PhysicsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "physics callback is unavailable in this host",
            Self::Rejected => "physics operation was rejected by the host",
            Self::InvalidInput => "physics input must be finite and valid",
        })
    }
}

impl std::error::Error for PhysicsError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioError {
    /// The host predates ABI v7 and provides no audio callbacks.
    Unavailable,
    /// The host refused the request; the reason is reported in the host's script events.
    Rejected,
    /// A volume or position is not finite, or a volume is outside `0.0..=MAX_AUDIO_VOLUME`.
    InvalidInput,
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "audio callback is unavailable in this host",
            Self::Rejected => "audio operation was rejected by the host",
            Self::InvalidInput => "audio input must be finite and valid",
        })
    }
}

impl std::error::Error for AudioError {}

/// Mixer group for clips and group volume changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioGroup {
    Master,
    Music,
    Effects,
    Ambient,
}

impl AudioGroup {
    fn code(self) -> u32 {
        match self {
            Self::Master => abi::RVE_AUDIO_GROUP_MASTER,
            Self::Music => abi::RVE_AUDIO_GROUP_MUSIC,
            Self::Effects => abi::RVE_AUDIO_GROUP_EFFECTS,
            Self::Ambient => abi::RVE_AUDIO_GROUP_AMBIENT,
        }
    }
}

/// Spatial output mode for [`Context::set_spatializer`]. Needs ABI v30.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Spatializer {
    /// HRTF binaural output, intended for headphones.
    Hrtf,
    /// Speaker panning.
    Panning,
}

impl Spatializer {
    fn code(self) -> u32 {
        match self {
            Self::Hrtf => abi::RVE_SPATIALIZER_HRTF,
            Self::Panning => abi::RVE_SPATIALIZER_PANNING,
        }
    }

    fn from_code(code: u32) -> Option<Self> {
        match code {
            abi::RVE_SPATIALIZER_HRTF => Some(Self::Hrtf),
            abi::RVE_SPATIALIZER_PANNING => Some(Self::Panning),
            _ => None,
        }
    }
}

/// Mode of an acoustic group for [`Context::set_acoustic_group`] and
/// [`Object::set_acoustic_group`]. Needs ABI v30.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcousticGroupMode {
    /// Detail while the listener is inside the group's bounds, otherwise proxy.
    Auto,
    Detail,
    Proxy,
    /// No shapes of the group are simulated.
    Off,
}

impl AcousticGroupMode {
    pub(crate) fn code(self) -> u32 {
        match self {
            Self::Auto => abi::RVE_ACOUSTIC_GROUP_AUTO,
            Self::Detail => abi::RVE_ACOUSTIC_GROUP_DETAIL,
            Self::Proxy => abi::RVE_ACOUSTIC_GROUP_PROXY,
            Self::Off => abi::RVE_ACOUSTIC_GROUP_OFF,
        }
    }
}

/// Options for [`Context::play_clip`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipOptions {
    pub group: AudioGroup,
    pub volume: f32,
    pub looping: bool,
    /// Makes the clip spatial around this point; `None` plays it without position.
    pub position: Option<[f32; 3]>,
}

impl Default for ClipOptions {
    fn default() -> Self {
        Self {
            group: AudioGroup::Effects,
            volume: 1.0,
            looping: false,
            position: None,
        }
    }
}

/// Options for [`Context::play_clip`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipOptions64 {
    pub group: AudioGroup,
    pub volume: f32,
    pub looping: bool,
    /// Makes the clip spatial around this point; `None` plays it without position.
    pub position: Option<[f64; 3]>,
}

impl Default for ClipOptions64 {
    fn default() -> Self {
        Self {
            group: AudioGroup::Effects,
            volume: 1.0,
            looping: false,
            position: None,
        }
    }
}

fn audio_status(status: u32) -> Result<(), AudioError> {
    if status == abi::RveStatus::Ok as u32 {
        Ok(())
    } else {
        Err(AudioError::Rejected)
    }
}

/// Наибольшая громкость (×4). Совпадает с `engine_scene::MAX_AUDIO_VOLUME`: rve-sdk не зависит от
/// engine-scene, поэтому константа повторяется здесь.
pub const MAX_AUDIO_VOLUME: f32 = 4.0;

/// Наибольшая длительность fade-in и fade-out в секундах. Совпадает с
/// `engine_scene::MAX_AUDIO_FADE`.
pub const MAX_AUDIO_FADE: f32 = 60.0;

fn audio_fade(seconds: f32) -> Result<f32, AudioError> {
    if seconds.is_finite() && (0.0..=MAX_AUDIO_FADE).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(AudioError::InvalidInput)
    }
}

fn audio_volume(volume: f32) -> Result<f32, AudioError> {
    if volume.is_finite() && (0.0..=MAX_AUDIO_VOLUME).contains(&volume) {
        Ok(volume)
    } else {
        Err(AudioError::InvalidInput)
    }
}

impl Object {
    /// Starts this object's `audio_source` clip.
    pub fn play_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError> {
        let callback = ctx.host.audio_play_source.ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this guest callback.
        audio_status(unsafe { callback(ctx.host.call_ctx(), self.handle) })
    }

    /// Stops this object's current `audio_source` voice.
    pub fn stop_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError> {
        let callback = ctx.host.audio_stop_source.ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this guest callback.
        audio_status(unsafe { callback(ctx.host.call_ctx(), self.handle) })
    }

    /// Stops this object's current `audio_source` voice, fading out over `seconds`
    /// (`0..=MAX_AUDIO_FADE`; zero is the short click-free stop). Needs ABI v26.
    pub fn stop_sound_fade(&self, ctx: &mut Context<'_>, seconds: f32) -> Result<(), AudioError> {
        let seconds = audio_fade(seconds)?;
        let callback = ctx
            .host
            .audio_stop_source_fade
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this guest callback.
        audio_status(unsafe { callback(ctx.host.call_ctx(), self.handle, seconds) })
    }

    /// Sets the volume of this object's current voice and of its next starts.
    pub fn set_sound_volume(&self, ctx: &mut Context<'_>, volume: f32) -> Result<(), AudioError> {
        let volume = audio_volume(volume)?;
        let callback = ctx
            .host
            .audio_set_source_volume
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this guest callback.
        audio_status(unsafe { callback(ctx.host.call_ctx(), self.handle, volume) })
    }
}

impl Context<'_> {
    /// Starts a clip by virtual path (`.wav` or `.ogg`, declared in the scene's `[[assets]]`) and
    /// returns its voice id, which can later be passed to [`Context::stop_voice`].
    pub fn play_clip(&mut self, path: &str, options: ClipOptions) -> Result<u64, AudioError> {
        let volume = audio_volume(options.volume)?;
        let position = match options.position {
            Some(position) if position.iter().all(|axis| axis.is_finite()) => position,
            Some(_) => return Err(AudioError::InvalidInput),
            None => [0.0; 3],
        };
        let callback = self.host.audio_play_clip.ok_or(AudioError::Unavailable)?;
        let params = abi::RveAudioParams {
            group: options.group.code(),
            volume,
            looping: options.looping,
            has_position: options.position.is_some(),
            position,
        };
        let mut voice = 0;
        // SAFETY: path, params and output storage remain valid during this script call.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(path),
                &params,
                &mut voice,
            )
        })?;
        Ok(voice)
    }

    /// Stops one voice returned by [`Context::play_clip`]. Unknown ids are ignored by the host.
    pub fn stop_voice(&mut self, voice: u64) -> Result<(), AudioError> {
        let callback = self.host.audio_stop_voice.ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        audio_status(unsafe { callback(self.host.call_ctx(), voice) })
    }

    /// Stops one voice, fading out over `seconds` (`0..=MAX_AUDIO_FADE`). Needs ABI v26.
    pub fn stop_voice_fade(&mut self, voice: u64, seconds: f32) -> Result<(), AudioError> {
        let seconds = audio_fade(seconds)?;
        let callback = self
            .host
            .audio_stop_voice_fade
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        audio_status(unsafe { callback(self.host.call_ctx(), voice, seconds) })
    }

    /// Sets one group's low-pass, high-pass and reverb; `Master` processes the whole mix and
    /// `RveAudioGroupEffects::default()` turns every effect off. Needs ABI v26.
    pub fn set_group_effects(
        &mut self,
        group: AudioGroup,
        effects: &abi::RveAudioGroupEffects,
    ) -> Result<(), AudioError> {
        let callback = self
            .host
            .audio_set_group_effects
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: effects point to a live value for this script call.
        audio_status(unsafe { callback(self.host.call_ctx(), group.code(), effects) })
    }

    /// Sets one mixer group's volume; `Master` multiplies every group.
    pub fn set_group_volume(&mut self, group: AudioGroup, volume: f32) -> Result<(), AudioError> {
        let volume = audio_volume(volume)?;
        let callback = self
            .host
            .audio_set_group_volume
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        audio_status(unsafe { callback(self.host.call_ctx(), group.code(), volume) })
    }

    /// Sets one live parameter of a `.rvesound` voice. Unknown names and out-of-range values are
    /// reported asynchronously by the audio core. Needs ABI v29.
    pub fn set_param(&mut self, voice: u64, name: &str, value: f32) -> Result<(), AudioError> {
        if voice == 0 || !value.is_finite() {
            return Err(AudioError::InvalidInput);
        }
        let callback = self.host.audio_set_param.ok_or(AudioError::Unavailable)?;
        // SAFETY: name remains valid during this synchronous callback.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                voice,
                abi::RveStr::from_str_ref(name),
                value,
            )
        })
    }

    /// Pushes a `.rvemix` and returns the id used by [`Context::pop_mix`]. Needs ABI v29.
    pub fn push_mix(&mut self, path: &str) -> Result<u64, AudioError> {
        let callback = self.host.audio_push_mix.ok_or(AudioError::Unavailable)?;
        let mut mix = 0;
        // SAFETY: path and output storage remain valid during this synchronous callback.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(path),
                &mut mix,
            )
        })?;
        Ok(mix)
    }

    /// Pops a script-visible mix id. Unknown nonzero ids are ignored by the host. Needs ABI v29.
    pub fn pop_mix(&mut self, mix: u64) -> Result<(), AudioError> {
        if mix == 0 {
            return Err(AudioError::InvalidInput);
        }
        let callback = self.host.audio_pop_mix.ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        audio_status(unsafe { callback(self.host.call_ctx(), mix) })
    }

    /// Selects HRTF or speaker panning for spatial voices. Needs ABI v30.
    pub fn set_spatializer(&mut self, spatializer: Spatializer) -> Result<(), AudioError> {
        let callback = self
            .host
            .audio_set_spatializer
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: host callback is valid during this script call.
        audio_status(unsafe { callback(self.host.call_ctx(), spatializer.code()) })
    }

    /// Spatializer visible to this call, including a change made earlier in it. Needs ABI v30.
    pub fn spatializer(&mut self) -> Option<Spatializer> {
        let callback = self.host.audio_get_spatializer?;
        let mut code = 0;
        // SAFETY: the output slot is valid during this synchronous callback.
        unsafe { callback(self.host.call_ctx(), &mut code) }
            .then(|| Spatializer::from_code(code))
            .flatten()
    }

    /// Sets the mode of the scene acoustic group `name`. A group without shapes in the scene
    /// gets a one-time host warning; the mode still applies to shapes added later. Needs ABI v30.
    pub fn set_acoustic_group(
        &mut self,
        name: &str,
        mode: AcousticGroupMode,
    ) -> Result<(), AudioError> {
        if name.is_empty() {
            return Err(AudioError::InvalidInput);
        }
        let callback = self
            .host
            .audio_set_acoustic_group
            .ok_or(AudioError::Unavailable)?;
        // SAFETY: name remains valid during this synchronous callback.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(name),
                mode.code(),
            )
        })
    }

    /// Starts a clip with playback options and initial `.rvesound` parameter values. Needs ABI v29.
    pub fn play_clip_with_params(
        &mut self,
        path: &str,
        params: &abi::RveAudioPlayExParams,
        playback: &abi::RveAudioPlayback,
        event_params: &BTreeMap<String, f32>,
    ) -> Result<u64, AudioError> {
        if event_params.values().any(|value| !value.is_finite()) {
            return Err(AudioError::InvalidInput);
        }
        let callback = self
            .host
            .audio_play_clip_params
            .ok_or(AudioError::Unavailable)?;
        let event_params = event_params
            .iter()
            .map(|(name, value)| abi::RveAudioEventParam {
                name: abi::RveStr::from_str_ref(name),
                value: *value,
            })
            .collect::<Vec<_>>();
        let mut voice = 0;
        // SAFETY: path, options, params and output storage remain valid during this callback.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(path),
                params,
                playback,
                event_params.as_ptr(),
                event_params.len(),
                &mut voice,
            )
        })?;
        Ok(voice)
    }

    /// Plays a clip at an optional world point in metres.
    pub fn play_clip64(&mut self, path: &str, options: ClipOptions64) -> Result<u64, AudioError> {
        self.play_clip_spatial64(
            path,
            &abi::RveAudioPlayExParams64 {
                group: options.group.code(),
                volume: audio_volume(options.volume)?,
                looping: options.looping,
                has_position: options.position.is_some(),
                position: options.position.unwrap_or_default(),
                spatial_blend: 1.,
                min_distance: 1.,
                max_distance: 30.,
                ..Default::default()
            },
        )
    }

    pub fn play_clip_spatial64(
        &mut self,
        path: &str,
        params: &abi::RveAudioPlayExParams64,
    ) -> Result<u64, AudioError> {
        self.play_clip_playback64(path, params, &Default::default())
    }

    pub fn play_clip_playback64(
        &mut self,
        path: &str,
        params: &abi::RveAudioPlayExParams64,
        playback: &abi::RveAudioPlayback,
    ) -> Result<u64, AudioError> {
        self.play_clip_with_params64(path, params, playback, &BTreeMap::new())
    }
    pub fn play_clip_with_params64(
        &mut self,
        path: &str,
        params: &abi::RveAudioPlayExParams64,
        playback: &abi::RveAudioPlayback,
        event_params: &BTreeMap<String, f32>,
    ) -> Result<u64, AudioError> {
        if (params.has_position
            && (params.follow != 0 || !params.position.into_iter().all(f64::is_finite)))
            || event_params.values().any(|value| !value.is_finite())
        {
            return Err(AudioError::InvalidInput);
        }
        let callback = self.host.audio_play_clip64.ok_or(AudioError::Unavailable)?;
        let event_params = event_params
            .iter()
            .map(|(name, value)| abi::RveAudioEventParam {
                name: abi::RveStr::from_str_ref(name),
                value: *value,
            })
            .collect::<Vec<_>>();
        let mut voice = 0;
        // SAFETY: path, options, params and output storage remain valid during this callback.
        audio_status(unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(path),
                params,
                playback,
                event_params.as_ptr(),
                event_params.len(),
                &mut voice,
            )
        })?;
        Ok(voice)
    }
}

/// Optional settings for [`Context::spawn`]. Unset fields keep the prefab's own values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpawnOptions {
    position64: Option<[f64; 3]>,
    position: Option<[f32; 3]>,
    rotation_deg: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
    velocity: Option<[f32; 3]>,
    parent: Option<Object>,
    name: Option<String>,
    id: Option<String>,
}

impl SpawnOptions {
    /// Creates options with every field unset.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the new root's local position.
    pub fn position(mut self, value: [f32; 3]) -> Self {
        self.position = Some(value);
        self.position64 = None;
        self
    }

    /// Sets the local position in metres, replacing any earlier position.
    pub fn position64(mut self, value: [f64; 3]) -> Self {
        self.position = None;
        self.position64 = Some(value);
        self
    }

    /// Sets the new root's local Euler rotation in degrees.
    pub fn rotation_deg(mut self, value: [f32; 3]) -> Self {
        self.rotation_deg = Some(value);
        self
    }

    /// Sets the new root's local scale.
    pub fn scale(mut self, value: [f32; 3]) -> Self {
        self.scale = Some(value);
        self
    }

    /// Sets the initial velocity. The host applies it only to a dynamic root.
    pub fn velocity(mut self, value: [f32; 3]) -> Self {
        self.velocity = Some(value);
        self
    }

    /// Makes the new root a child of `parent`, which must be a live object.
    pub fn parent(mut self, parent: Object) -> Self {
        self.parent = Some(parent);
        self
    }

    /// Sets the new root's display name.
    pub fn name(mut self, name: &str) -> Self {
        self.name = Some(name.to_owned());
        self
    }

    /// Sets the new root's scene id, `[A-Za-z0-9_-]{1,64}`. The host refuses an id in use.
    pub fn id(mut self, id: &str) -> Self {
        self.id = Some(id.to_owned());
        self
    }

    /// Builds the ABI struct. Its strings borrow from `self` and are valid for one host call.
    fn to_abi(&self) -> abi::RveSpawnOptions {
        let mut options = abi::RveSpawnOptions {
            flags: 0,
            position: [0.0; 3],
            rotation_deg: [0.0; 3],
            scale: [0.0; 3],
            velocity: [0.0; 3],
            parent: 0,
            name: abi::RveStr::empty(),
            id: abi::RveStr::empty(),
        };
        if let Some(value) = self.position {
            options.flags |= abi::RVE_SPAWN_HAS_POSITION;
            options.position = value;
        }
        if let Some(value) = self.rotation_deg {
            options.flags |= abi::RVE_SPAWN_HAS_ROTATION;
            options.rotation_deg = value;
        }
        if let Some(value) = self.scale {
            options.flags |= abi::RVE_SPAWN_HAS_SCALE;
            options.scale = value;
        }
        if let Some(value) = self.velocity {
            options.flags |= abi::RVE_SPAWN_HAS_VELOCITY;
            options.velocity = value;
        }
        if let Some(parent) = self.parent {
            options.flags |= abi::RVE_SPAWN_HAS_PARENT;
            options.parent = parent.handle;
        }
        if let Some(name) = &self.name {
            options.flags |= abi::RVE_SPAWN_HAS_NAME;
            options.name = abi::RveStr::from_str_ref(name);
        }
        if let Some(id) = &self.id {
            options.flags |= abi::RVE_SPAWN_HAS_ID;
            options.id = abi::RveStr::from_str_ref(id);
        }
        options
    }
}

/// Heavy-prefab state reported by [`Prefabs::state`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrefabState {
    /// The path is not in the project's prefab list.
    Unknown,
    /// A fast prefab of the scene; it is always in memory.
    Resident,
    /// A heavy prefab that is not in memory.
    Unloaded,
    /// A heavy prefab whose load is in progress.
    Loading,
    /// A heavy prefab in memory.
    Loaded,
    /// A heavy prefab whose unload is in progress.
    Unloading,
    /// A heavy prefab whose load failed.
    Failed,
    /// The host predates ABI v9 and provides no prefab callbacks.
    Unavailable,
}

impl PrefabState {
    fn from_abi(code: u32) -> Self {
        match code {
            abi::RVE_PREFAB_RESIDENT => Self::Resident,
            abi::RVE_PREFAB_UNLOADED => Self::Unloaded,
            abi::RVE_PREFAB_LOADING => Self::Loading,
            abi::RVE_PREFAB_LOADED => Self::Loaded,
            abi::RVE_PREFAB_UNLOADING => Self::Unloading,
            abi::RVE_PREFAB_FAILED => Self::Failed,
            _ => Self::Unknown,
        }
    }
}

/// Heavy-prefab loading and state, from [`Context::prefabs`]. Load and unload requests take
/// effect when the current phase ends; [`Prefabs::state`] reports what the host knows now.
#[derive(Clone, Copy)]
pub struct Prefabs<'a> {
    host: &'a RveHost,
}

impl Prefabs<'_> {
    /// Requests a heavy prefab load. Returns `false` for an unknown path, a refused request, or a
    /// host without ABI v9.
    pub fn load(&self, path: &str) -> bool {
        self.request(self.host.prefab_load, path)
    }

    /// Requests a heavy prefab unload once its last instance and pending spawns are gone.
    /// Returns `false` for an unknown path, a refused request, or a host without ABI v9.
    pub fn unload(&self, path: &str) -> bool {
        self.request(self.host.prefab_unload, path)
    }

    /// Returns the prefab's state.
    pub fn state(&self, path: &str) -> PrefabState {
        let Some(callback) = self.host.prefab_state else {
            return PrefabState::Unavailable;
        };
        // SAFETY: the host callback and borrowed path are valid during this guest call.
        let code = unsafe { callback(self.host.call_ctx(), abi::RveStr::from_str_ref(path)) };
        PrefabState::from_abi(code)
    }

    fn request(&self, callback: Option<abi::RvePrefabRequestFn>, path: &str) -> bool {
        let Some(callback) = callback else {
            return false;
        };
        // SAFETY: the host callback and borrowed path are valid during this guest call.
        unsafe { callback(self.host.call_ctx(), abi::RveStr::from_str_ref(path)) }
    }
}

impl Context<'_> {
    /// Spawns a prefab by its project path without a leading slash, for example
    /// `prefabs/bullet.rveprefab`, and returns its pending object.
    ///
    /// The object enters the world when the current phase ends. Its `on_start` runs at the next
    /// update, before messages. `None` means the host refused the request (the reason is in the
    /// script events), an option is not finite, or the host predates ABI v9.
    pub fn spawn(&mut self, prefab: &str, options: &SpawnOptions) -> Option<Object> {
        let finite = [
            options.position,
            options.rotation_deg,
            options.scale,
            options.velocity,
        ]
        .into_iter()
        .flatten()
        .all(finite_vector);
        if !finite {
            return None;
        }
        if let Some(position) = options.position64 {
            let callback = self.host.spawn64?;
            if !position.into_iter().all(f64::is_finite) {
                return None;
            }
            let options = abi::RveSpawnOptions64 {
                options: options.to_abi(),
                position,
            };
            // SAFETY: the options and borrowed strings outlive the call.
            let handle = unsafe {
                callback(
                    self.host.call_ctx(),
                    abi::RveStr::from_str_ref(prefab),
                    &options,
                )
            };
            return (handle != 0).then_some(Object { handle });
        }
        let callback = self.host.spawn?;
        let options = options.to_abi();
        // SAFETY: the prefab path and the options, with their borrowed strings, outlive this call.
        let handle = unsafe {
            callback(
                self.host.call_ctx(),
                abi::RveStr::from_str_ref(prefab),
                &options,
            )
        };
        (handle != 0).then_some(Object { handle })
    }

    /// Returns the heavy-prefab API for this call.
    pub fn prefabs(&self) -> Prefabs<'_> {
        Prefabs { host: self.host }
    }
}

/// Animation operation failure in guest code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationError {
    /// The host predates ABI v10 and provides no animation callbacks.
    Unavailable,
    /// The host refused the request; the reason is reported in the host's script events.
    Rejected,
    /// A fade, weight, parameter or speed is not finite, or a fade or speed is negative.
    InvalidInput,
}

impl std::fmt::Display for AnimationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "animation callback is unavailable in this host",
            Self::Rejected => "animation operation was rejected by the host",
            Self::InvalidInput => "animation input must be finite and valid",
        })
    }
}

impl std::error::Error for AnimationError {}

/// Options for [`Object::play_animation`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayAnimationOptions<'a> {
    /// Crossfade duration in seconds; zero switches at once.
    pub fade: f32,
    /// `None` keeps the component's default loop setting.
    pub looping: Option<bool>,
    /// Motion that starts when this one finishes.
    pub then: Option<&'a str>,
}

fn animation_status(status: u32) -> Result<(), AnimationError> {
    if status == abi::RveStatus::Ok as u32 {
        Ok(())
    } else {
        Err(AnimationError::Rejected)
    }
}

fn non_negative_finite(value: f32) -> Result<f32, AnimationError> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(AnimationError::InvalidInput)
    }
}

fn finite(value: f32) -> Result<f32, AnimationError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(AnimationError::InvalidInput)
    }
}

impl Object {
    /// Starts `motion` on this object's `animator` with a crossfade and optional loop and `then`.
    pub fn play_animation(
        &self,
        ctx: &mut Context<'_>,
        motion: &str,
        options: PlayAnimationOptions<'_>,
    ) -> Result<(), AnimationError> {
        let fade = non_negative_finite(options.fade)?;
        let callback = ctx.host.animation_play.ok_or(AnimationError::Unavailable)?;
        let params = abi::RvePlayAnimationParams {
            fade,
            looping: match options.looping {
                None => -1,
                Some(false) => 0,
                Some(true) => 1,
            },
            then: abi::RveStr::from_str_ref(options.then.unwrap_or("")),
        };
        // SAFETY: the host callback, the motion string and the params stay valid during this callback.
        animation_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                abi::RveStr::from_str_ref(motion),
                &params,
            )
        })
    }

    /// Sets the manual weight of one motion; the other motions keep their weights.
    pub fn set_animation_weight(
        &self,
        ctx: &mut Context<'_>,
        motion: &str,
        weight: f32,
        fade: f32,
    ) -> Result<(), AnimationError> {
        let weight = finite(weight)?;
        let fade = non_negative_finite(fade)?;
        let callback = ctx
            .host
            .animation_set_weight
            .ok_or(AnimationError::Unavailable)?;
        // SAFETY: the host callback and the motion string stay valid during this callback.
        animation_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                abi::RveStr::from_str_ref(motion),
                weight,
                fade,
            )
        })
    }

    /// Sets one blend tree parameter on this object's animator.
    pub fn set_animation_parameter(
        &self,
        ctx: &mut Context<'_>,
        name: &str,
        value: f32,
    ) -> Result<(), AnimationError> {
        let value = finite(value)?;
        let callback = ctx
            .host
            .animation_set_parameter
            .ok_or(AnimationError::Unavailable)?;
        // SAFETY: the host callback and the parameter name stay valid during this callback.
        animation_status(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                abi::RveStr::from_str_ref(name),
                value,
            )
        })
    }

    /// Sets the speed of this object's animator; zero freezes all motions.
    pub fn set_animation_speed(
        &self,
        ctx: &mut Context<'_>,
        speed: f32,
    ) -> Result<(), AnimationError> {
        let speed = non_negative_finite(speed)?;
        let callback = ctx
            .host
            .animation_set_speed
            .ok_or(AnimationError::Unavailable)?;
        // SAFETY: the host callback stays valid during this callback.
        animation_status(unsafe { callback(ctx.host.call_ctx(), self.handle, speed) })
    }

    /// Stops every motion of this object's animator at once.
    pub fn stop_animation(&self, ctx: &mut Context<'_>) -> Result<(), AnimationError> {
        let callback = ctx.host.animation_stop.ok_or(AnimationError::Unavailable)?;
        // SAFETY: the host callback stays valid during this callback.
        animation_status(unsafe { callback(ctx.host.call_ctx(), self.handle) })
    }
}

/// Copyable handle to a scene object. It remains stable while its scene is loaded and may be
/// stored in a script struct. Every operation on it requires the current callback's `Context`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Object {
    handle: u64,
}

/// Handle to another script instance, from [`Object::script`]. It becomes stale when that instance
/// is removed (its object was destroyed or its scene was replaced). Stale handles never reach a
/// different instance. Refused calls (stale handle, undeclared name, out-of-range value, or a call
/// outside update callbacks) return `None` or `false` and do not fail the calling callback; a
/// malformed value does fail it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptRef {
    handle: u64,
}

impl ScriptRef {
    /// Reads a declared property. Returns `None` for a stale handle or an undeclared name.
    pub fn get(&self, ctx: &Context<'_>, name: &str) -> Option<Value> {
        let callback = ctx.host.script_ref_get?;
        let mut value = RveValue::integer(0);
        // SAFETY: the host keeps the value's nested buffers alive until this guest callback ends.
        if !unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                RveStr::from_str_ref(name),
                &mut value,
            )
        } {
            return None;
        }
        // SAFETY: the host keeps all nested buffers alive until the current guest callback ends.
        unsafe { value.into_owned() }.ok()
    }

    /// Stages a declared property write. The value is validated and coerced by the host when the
    /// call is made; the write commits with the calling callback.
    pub fn set(&self, ctx: &mut Context<'_>, name: &str, value: &Value) -> bool {
        let Some(callback) = ctx.host.script_ref_set else {
            return false;
        };
        let value = BorrowedAbiValue::new(value);
        // SAFETY: the name and recursive value buffers live through the synchronous callback.
        unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                RveStr::from_str_ref(name),
                &value.value,
            )
        }
    }

    /// Sends a message to this instance only, not to other scripts on its object.
    pub fn send(&self, ctx: &mut Context<'_>, name: &str, value: &Value) -> bool {
        let Some(callback) = ctx.host.script_ref_send else {
            return false;
        };
        let value = BorrowedAbiValue::new(value);
        // SAFETY: the name and recursive value buffers live through the synchronous callback.
        unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                RveStr::from_str_ref(name),
                &value.value,
            )
        }
    }

    /// Reads the enabled flag. Returns `None` for a stale handle.
    pub fn enabled(&self, ctx: &Context<'_>) -> Option<bool> {
        let callback = ctx.host.script_ref_enabled?;
        let mut enabled = false;
        // SAFETY: the output slot lives through this synchronous host call.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut enabled) }.then_some(enabled)
    }

    /// Stages the enabled flag; it takes effect at the end of the current phase.
    pub fn set_enabled(&self, ctx: &mut Context<'_>, enabled: bool) -> bool {
        let Some(callback) = ctx.host.script_ref_set_enabled else {
            return false;
        };
        // SAFETY: the host pointer remains valid during this guest callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, enabled) }
    }
}

impl Object {
    /// Queues this object's subtree for removal, including a pending object from [`Context::spawn`].
    ///
    /// A zero delay removes it at the end of the current phase. A positive delay is measured on
    /// the script clock; when several destroys target the same object, the earliest due time wins.
    /// Returns `false` for a dead object, a refused request, a negative or non-finite delay, or a
    /// host without ABI v9.
    pub fn destroy(&self, ctx: &mut Context<'_>, delay: f32) -> bool {
        if !delay.is_finite() || delay < 0.0 {
            return false;
        }
        let Some(callback) = ctx.host.destroy else {
            return false;
        };
        // SAFETY: the host callback is valid during this guest call.
        unsafe { callback(ctx.host.call_ctx(), self.handle, delay) }
    }

    /// Returns `true` while the object is in the world.
    pub fn is_alive(&self, ctx: &Context<'_>) -> bool {
        self.state_code(ctx) == Some(abi::RVE_OBJECT_ALIVE)
    }

    /// Returns `true` from [`Context::spawn`] until the phase that applies the spawn ends.
    pub fn is_pending(&self, ctx: &Context<'_>) -> bool {
        self.state_code(ctx) == Some(abi::RVE_OBJECT_PENDING)
    }

    /// Returns the host's state code, or `None` when the host predates ABI v9.
    fn state_code(&self, ctx: &Context<'_>) -> Option<u32> {
        let callback = ctx.host.object_state?;
        // SAFETY: the host callback is valid during this guest call.
        Some(unsafe { callback(ctx.host.call_ctx(), self.handle) })
    }
}

impl<'a> Context<'a> {
    /// Returns the object this script instance is attached to.
    pub fn object(&self) -> Object {
        Object {
            handle: self.host.self_object,
        }
    }

    /// Returns call-scoped access to project save data.
    pub fn save(&self) -> Save<'_> {
        Save { host: self.host }
    }

    #[cfg(test)]
    fn new(host: &'a RveHost, properties: &'a mut Params) -> Result<Self, String> {
        Self::new_with_declared_properties(host, properties, &[])
    }

    fn new_with_declared_properties(
        host: &'a RveHost,
        properties: &'a mut Params,
        declared_properties: &'a [String],
    ) -> Result<Self, String> {
        let mut transform = RveTransform::default();
        // SAFETY: the host object is valid for this callback and owns this output slot.
        let ok = unsafe { (host.get_local)(host.ctx, host.self_object, &mut transform) };
        if !ok {
            return Err("could not read the script object's local transform".to_owned());
        }
        let initial_transform = transform.into();
        Ok(Self {
            host,
            initial_transform,
            transform: initial_transform,
            console: Console { host },
            properties,
            declared_properties,
            pending_properties: Vec::new(),
            _not_send_or_sync: PhantomData,
        })
    }

    fn sync_script_properties(&mut self, script: &dyn Script) -> Result<(), String> {
        self.sync_script_properties_except(script, None)
    }

    fn sync_script_properties_except(
        &mut self,
        script: &dyn Script,
        excluded: Option<&str>,
    ) -> Result<(), String> {
        for index in 0..self.declared_properties.len() {
            let name = &self.declared_properties[index];
            if excluded == Some(name.as_str()) {
                continue;
            }
            let Some(value) = script.get_property(self, name) else {
                continue;
            };
            let mut canonical = value.clone();
            if let Some(callback) = self.host.script_ref_set {
                let borrowed = BorrowedAbiValue::new(&value);
                // Handle zero is reserved for the calling instance's own property mirror.
                // SAFETY: the name and recursive value buffers live through the synchronous callback.
                if !unsafe {
                    callback(
                        self.host.call_ctx(),
                        0,
                        RveStr::from_str_ref(name),
                        &borrowed.value,
                    )
                } {
                    return Err(format!("script property {name:?} was rejected by the host"));
                }
                if let Some(callback) = self.host.script_ref_get {
                    let mut output = RveValue::integer(0);
                    // SAFETY: the host returns a value owned by the active ABI call context.
                    if !unsafe {
                        callback(
                            self.host.call_ctx(),
                            0,
                            RveStr::from_str_ref(name),
                            &mut output,
                        )
                    } {
                        return Err(format!("script property {name:?} could not be read back"));
                    }
                    // SAFETY: the host keeps nested buffers alive through this synchronous call.
                    canonical = unsafe { output.into_owned() }
                        .map_err(|error| format!("script property {name:?}: {error}"))?;
                }
            }
            self.pending_properties.push((name.clone(), canonical));
        }
        Ok(())
    }

    fn commit(self) -> Result<(), String> {
        if self.transform != self.initial_transform {
            if !self
                .transform
                .position
                .into_iter()
                .chain(self.transform.rotation_deg)
                .chain(self.transform.scale)
                .all(f32::is_finite)
            {
                return Err("script produced a non-finite transform".to_owned());
            }
            let transform: RveTransform = self.transform.into();
            // A script that noticed `is_interrupted` and returned still commits its work, so this
            // write does not panic on an interrupt.
            // SAFETY: the host pointer and transform are valid for the duration of this callback.
            let ok =
                unsafe { (self.host.set_local)(self.host.ctx, self.host.self_object, &transform) };
            if !ok {
                return Err("could not write the script object's local transform".to_owned());
            }
        }
        for (name, value) in self.pending_properties {
            self.properties.insert(name, value);
        }
        Ok(())
    }

    /// Whether the host asked this callback to stop, for example after the editor watchdog fired.
    /// Every engine call made afterwards panics and the instance is disabled; a long computation
    /// that does not call the engine should check this and return.
    pub fn is_interrupted(&self) -> bool {
        self.host.is_interrupted()
    }

    /// Returns the host's time snapshot for this lifecycle call.
    pub fn time(&self) -> RveTime {
        self.host.time
    }

    /// Returns the full scaled and unscaled time snapshot for this callback.
    pub fn script_time(&self) -> RveScriptTime {
        self.host.script_time
    }

    /// Stages a finite nonnegative time scale for the next frame.
    pub fn set_time_scale(&self, scale: f32) -> Result<(), String> {
        if !scale.is_finite() || scale < 0.0 {
            return Err("time scale must be finite and nonnegative".to_owned());
        }
        let callback = self
            .host
            .set_time_scale
            .ok_or_else(|| "time scale is unavailable on this host".to_owned())?;
        // SAFETY: the callback and host context are valid during this guest call.
        if unsafe { callback(self.host.call_ctx(), scale) } {
            Ok(())
        } else {
            Err("could not stage time scale".to_owned())
        }
    }

    /// Schedules a timer owned by this script. Repeating timers require a positive interval.
    pub fn schedule(
        &self,
        delay: f64,
        repeat: Option<f64>,
        tag: impl AsRef<str>,
    ) -> Result<TimerId, String> {
        if !delay.is_finite() || delay < 0.0 {
            return Err("timer delay must be finite and nonnegative".to_owned());
        }
        if repeat.is_some_and(|interval| !interval.is_finite() || interval <= 0.0) {
            return Err("timer repeat interval must be finite and positive".to_owned());
        }
        let callback = self
            .host
            .schedule_timer
            .ok_or_else(|| "timers are unavailable on this host".to_owned())?;
        let mut id = 0;
        let repeat = repeat.unwrap_or(0.0);
        // SAFETY: the tag and output slot remain valid for this synchronous callback.
        let status = unsafe {
            callback(
                self.host.call_ctx(),
                delay,
                repeat,
                RveStr::from_str_ref(tag.as_ref()),
                &mut id,
            )
        };
        if status == 0 && id != 0 {
            Ok(TimerId(id))
        } else {
            Err("could not schedule script timer".to_owned())
        }
    }

    /// Cancels a timer previously scheduled by this script instance.
    pub fn cancel_timer(&self, id: TimerId) -> Result<bool, String> {
        let callback = self
            .host
            .cancel_timer
            .ok_or_else(|| "timers are unavailable on this host".to_owned())?;
        let mut canceled = false;
        // SAFETY: the output slot and host context remain valid during this callback.
        let status = unsafe { callback(self.host.call_ctx(), id.0, &mut canceled) };
        if status == 0 {
            Ok(canceled)
        } else {
            Err("could not cancel script timer".to_owned())
        }
    }

    /// Returns the input snapshot available during this callback.
    pub fn input(&self) -> Input<'_> {
        Input { host: self.host }
    }

    /// Network state and messaging. Methods return [`NetError::Unavailable`] without host callbacks.
    pub fn net(&self) -> Net<'_> {
        Net { host: self.host }
    }

    /// Game UI: canvases of preloaded `.rveui` documents and their elements.
    pub fn ui(&self) -> Ui<'_> {
        Ui { host: self.host }
    }

    /// Returns physics queries available during this callback.
    pub fn physics(&self) -> Physics<'_> {
        Physics { host: self.host }
    }

    /// Returns this script object's stable runtime handle.
    pub fn object_id(&self) -> Option<String> {
        self.object_string(self.host.object_id)
    }

    /// Returns this script object's display name.
    pub fn object_name(&self) -> Option<String> {
        self.object_string(self.host.object_name)
    }

    /// Finds a scene object by its stable scene id.
    pub fn find(&self, id: &str) -> Option<Object> {
        // SAFETY: the host pointer and borrowed id are valid for this callback.
        let handle =
            unsafe { (self.host.find_object)(self.host.call_ctx(), RveStr::from_str_ref(id)) };
        (handle != 0).then_some(Object { handle })
    }

    /// Returns the currently active scene camera, or `None` if this host lacks ABI v2 camera
    /// callbacks.
    pub fn active_camera(&self) -> Option<Object> {
        let callback = self.host.active_camera?;
        // SAFETY: host callback pointers and context are valid during this guest callback.
        let handle = unsafe { callback(self.host.call_ctx()) };
        (handle != 0).then_some(Object { handle })
    }

    /// Stages a message for the object with `target_id`. Returns false for an unknown target or
    /// when the current phase does not allow mutations.
    pub fn send(&mut self, target_id: &str, name: &str, value: &Value) -> bool {
        let value = BorrowedAbiValue::new(value);
        // SAFETY: strings and the recursive ABI value remain alive for the duration of this call.
        unsafe {
            (self.host.send)(
                self.host.call_ctx(),
                RveStr::from_str_ref(target_id),
                RveStr::from_str_ref(name),
                &value.value,
            )
        }
    }

    /// Requests loading a project scene. The request is checked against the project's enabled
    /// scenes now and runs after this frame; the current scene changes only if that load succeeds.
    /// Returns `false` for an undeclared path or a call outside update callbacks, without failing
    /// the calling callback.
    pub fn load_scene(&mut self, path: &str) -> bool {
        let Some(callback) = self.host.scene_load else {
            return false;
        };
        // SAFETY: the path bytes live through this synchronous host call.
        unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(path)) }
    }

    /// Requests graceful application shutdown after the current successful callback.
    /// Returns `false` when this host lacks the callback or disallows writes in this phase.
    pub fn quit(&mut self) -> bool {
        let Some(callback) = self.host.app_quit else {
            return false;
        };
        // SAFETY: the host context is valid for the duration of this guest callback.
        unsafe { callback(self.host.call_ctx()) }
    }

    /// Returns call-scoped runtime scene access (ABI 35).
    pub fn scene(&self) -> scene::Scene<'_> {
        scene::Scene { host: self.host }
    }

    /// Returns read-only world-space terrain queries (ABI 40).
    pub fn terrain(&self) -> terrain::Terrain<'_> {
        terrain::Terrain { host: self.host }
    }

    /// Returns call-scoped access to the navigation mesh of the current scene (ABI 36).
    pub fn navigation(&self) -> navigation::Navigation<'_> {
        navigation::Navigation { host: self.host }
    }

    /// Returns the name of the current scene, or `None` if the host does not report one.
    pub fn current_scene(&self) -> Option<String> {
        let callback = self.host.scene_current?;
        let mut value = RveValue::integer(0);
        // SAFETY: the host keeps the string alive until this guest callback ends.
        if !unsafe { callback(self.host.call_ctx(), &mut value) } {
            return None;
        }
        // SAFETY: the host keeps all nested buffers alive until the current guest callback ends.
        match unsafe { value.into_owned() } {
            Ok(Value::String(name)) => Some(name),
            _ => None,
        }
    }

    /// Stages a message for every enabled script instance.
    pub fn broadcast(&mut self, name: &str, value: &Value) -> bool {
        let value = BorrowedAbiValue::new(value);
        // SAFETY: the name and recursive ABI value remain alive for the duration of this call.
        unsafe {
            (self.host.broadcast)(
                self.host.call_ctx(),
                RveStr::from_str_ref(name),
                &value.value,
            )
        }
    }

    /// Appends an informational event to the host's script event queue.
    pub fn log_info(&self, message: impl AsRef<str>) {
        // SAFETY: the string is borrowed only for the host call.
        unsafe {
            (self.host.log)(
                self.host.call_ctx(),
                abi::RVE_LOG_INFO,
                RveStr::from_str_ref(message.as_ref()),
            )
        }
    }

    /// Appends a warning event to the host's script event queue.
    pub fn log_warn(&self, message: impl AsRef<str>) {
        // SAFETY: the string is borrowed only for the host call.
        unsafe {
            (self.host.log)(
                self.host.call_ctx(),
                abi::RVE_LOG_WARN,
                RveStr::from_str_ref(message.as_ref()),
            )
        }
    }

    /// Appends an error event to the host's script event queue.
    pub fn log_error(&self, message: impl AsRef<str>) {
        // SAFETY: the string is borrowed only for the host call.
        unsafe {
            (self.host.log)(
                self.host.call_ctx(),
                abi::RVE_LOG_ERROR,
                RveStr::from_str_ref(message.as_ref()),
            )
        }
    }

    /// Stages an input context change. Returns false when unavailable or invalid.
    pub fn set_input_context(&mut self, name: &str) -> bool {
        let Some(callback) = self.host.set_input_context else {
            return false;
        };
        // SAFETY: the context name is borrowed for the duration of the callback.
        unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(name)) }
    }

    /// Stages cursor visibility for this callback. Returns false when the host lacks ABI v8 support.
    pub fn set_cursor_visible(&mut self, visible: bool) -> bool {
        self.host
            .set_cursor_visible
            .is_some_and(|callback| unsafe { callback(self.host.call_ctx(), visible) })
    }

    /// Stages cursor locking for this callback. Returns false when the host lacks ABI v8 support.
    pub fn set_cursor_locked(&mut self, locked: bool) -> bool {
        self.host
            .set_cursor_locked
            .is_some_and(|callback| unsafe { callback(self.host.call_ctx(), locked) })
    }

    /// Replaces one action binding slot. Returns false when unavailable or invalid.
    pub fn rebind(
        &mut self,
        context: &str,
        action: &str,
        slot: &str,
        inputs: &[PhysicalInput],
    ) -> bool {
        let names: Vec<_> = inputs.iter().map(|input| input.name()).collect();
        let abi_names: Vec<_> = names
            .iter()
            .map(|name| RveStr::from_str_ref(name))
            .collect();
        self.rebind_names(context, action, slot, &abi_names)
    }

    /// Replaces an axis or vector's analog source. Pass None to clear it.
    /// Returns false for an invalid source, action, or a host without analog rebinding.
    pub fn rebind_analog(&mut self, context: &str, action: &str, source: Option<&str>) -> bool {
        let name = source.map(RveStr::from_str_ref);
        self.rebind_names(context, action, "analog", name.as_slice())
    }

    fn rebind_names(
        &mut self,
        context: &str,
        action: &str,
        slot: &str,
        abi_names: &[RveStr],
    ) -> bool {
        let Some(callback) = self.host.rebind_action else {
            return false;
        };
        // SAFETY: all strings and the array remain alive for the callback.
        unsafe {
            callback(
                self.host.call_ctx(),
                RveStr::from_str_ref(context),
                RveStr::from_str_ref(action),
                RveStr::from_str_ref(slot),
                abi_names.as_ptr(),
                abi_names.len(),
            )
        }
    }

    /// Stages restoration of all input bindings to their project defaults.
    pub fn reset_bindings(&mut self) -> bool {
        self.host
            .reset_bindings
            .is_some_and(|callback| unsafe { callback(self.host.call_ctx()) })
    }

    fn object_string(&self, callback: abi::RveObjectStringFn) -> Option<String> {
        let mut value = RveStr::empty();
        // SAFETY: the host pointer and output slot are valid during this callback.
        if !unsafe { callback(self.host.call_ctx(), self.host.self_object, &mut value) } {
            return None;
        }
        // SAFETY: the host keeps returned strings alive through the current guest callback.
        unsafe { value.to_str().ok().map(str::to_owned) }
    }
}

/// Opaque identifier returned by [`Context::schedule`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TimerId(u64);

impl Console<'_> {
    pub fn write(&self, message: impl AsRef<str>, level: ConsoleLevel) {
        let level = match level {
            ConsoleLevel::Log => abi::RVE_LOG_INFO,
            ConsoleLevel::Warning => abi::RVE_LOG_WARN,
            ConsoleLevel::Error => abi::RVE_LOG_ERROR,
        };
        // SAFETY: the string is borrowed only for the host call.
        unsafe {
            (self.host.log)(
                self.host.call_ctx(),
                level,
                RveStr::from_str_ref(message.as_ref()),
            )
        }
    }

    pub fn register(&self, name: &str, description: Option<&str>) -> Result<(), String> {
        let callback = self
            .host
            .register_command
            .ok_or_else(|| "console commands are unavailable in this script ABI".to_owned())?;
        // SAFETY: both strings are borrowed only during the host callback.
        let status = unsafe {
            callback(
                self.host.call_ctx(),
                RveStr::from_str_ref(name),
                description.map_or_else(RveStr::empty, RveStr::from_str_ref),
            )
        };
        if status == abi::RveStatus::Ok as u32 {
            Ok(())
        } else {
            Err(format!("host rejected console command {name:?} ({status})"))
        }
    }

    pub fn unregister(&self, name: &str) -> Result<(), String> {
        let callback = self
            .host
            .unregister_command
            .ok_or_else(|| "console commands are unavailable in this script ABI".to_owned())?;
        // SAFETY: the name is borrowed only during the host callback.
        let status = unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(name)) };
        if status == abi::RveStatus::Ok as u32 {
            Ok(())
        } else {
            Err(format!(
                "host rejected console command removal {name:?} ({status})"
            ))
        }
    }
}

impl Input<'_> {
    /// Returns whether a button action is currently down.
    pub fn action_down(&self, name: &str) -> bool {
        self.action_state(name) & abi::RVE_INPUT_DOWN != 0
    }

    /// Returns whether a button action became down this frame.
    pub fn action_pressed(&self, name: &str) -> bool {
        self.action_state(name) & abi::RVE_INPUT_PRESSED != 0
    }

    /// Returns whether a button action became released this frame.
    pub fn action_released(&self, name: &str) -> bool {
        self.action_state(name) & abi::RVE_INPUT_RELEASED != 0
    }

    /// Reads an axis action, or returns `None` when unavailable, unknown, or the wrong kind.
    pub fn axis(&self, name: &str) -> Option<f32> {
        self.action_value(name, abi::RVE_ACTION_AXIS)
            .map(|value| value[0])
    }

    /// Reads a vector2 action, or returns `None` when unavailable, unknown, or the wrong kind.
    pub fn vector(&self, name: &str) -> Option<[f32; 2]> {
        self.action_value(name, abi::RVE_ACTION_VECTOR2)
    }

    /// Returns the active input context when this host exposes ABI v5 input actions.
    pub fn context(&self) -> Option<String> {
        let callback = self.host.input_context?;
        let mut value = RveStr::empty();
        // SAFETY: output storage is local and returned strings are callback-scoped.
        if !unsafe { callback(self.host.call_ctx(), &mut value) } {
            return None;
        }
        // SAFETY: ABI v5 host keeps this borrowed string alive through the callback.
        unsafe { value.to_str().ok().map(str::to_owned) }
    }

    /// Returns a slot's bindings, including `Some(Vec::new())` for an empty valid slot.
    pub fn bindings(&self, context: &str, action: &str, slot: &str) -> Option<Vec<String>> {
        let callback = self.host.action_binding?;
        let mut values = Vec::new();
        for index in 0..=abi::RVE_INPUT_MAX_BINDINGS {
            let mut value = RveStr::empty();
            // SAFETY: names and output storage are valid during the host callback.
            if !unsafe {
                callback(
                    self.host.call_ctx(),
                    RveStr::from_str_ref(context),
                    RveStr::from_str_ref(action),
                    RveStr::from_str_ref(slot),
                    index,
                    &mut value,
                )
            } {
                return if index == 0 { None } else { Some(values) };
            }
            // SAFETY: ABI v5 host returns callback-scoped UTF-8 strings.
            let name = unsafe { value.to_str().ok()? };
            if index == 0 && name.is_empty() {
                return Some(values);
            }
            if index == abi::RVE_INPUT_MAX_BINDINGS {
                return None;
            }
            values.push(name.to_owned());
        }
        unreachable!()
    }

    /// Returns physical inputs whose raw press edge occurred this frame.
    pub fn pressed_inputs(&self) -> Vec<String> {
        let mut pressed = Vec::new();
        for code in 0..65 {
            let Some(key) = Key::from_code(code) else {
                continue;
            };
            if self.key_state(key) & abi::RVE_INPUT_PRESSED != 0 {
                pressed.push(format!("{key:?}"));
            }
        }
        for code in 0..5 {
            let Some(button) = MouseButton::from_code(code) else {
                continue;
            };
            if self.mouse_button_state(button) & abi::RVE_INPUT_PRESSED != 0 {
                pressed.push(format!("Mouse.{button:?}"));
            }
        }
        for pad in 1..=abi::RVE_GAMEPAD_SLOTS as u8 {
            let state = self.gamepad(pad);
            for button in GamepadButton::ALL {
                if state.pressed(button) {
                    pressed.push(format!("Gamepad{pad}.{}", button.name()));
                }
            }
        }
        pressed
    }

    /// Returns the gamepad snapshot for slot `pad` (1..=4), or the aggregate of all slots for 0.
    /// Unknown slots and hosts without ABI v11 gamepad callbacks return a disconnected state.
    pub fn gamepad(&self, pad: u8) -> GamepadState {
        let Some(callback) = self.host.gamepad_state else {
            return GamepadState::default();
        };
        let mut state = abi::RveGamepadState::default();
        // SAFETY: the host pointer and output slot remain valid during this script callback.
        if unsafe { callback(self.host.call_ctx(), u32::from(pad), &mut state) } {
            GamepadState { state }
        } else {
            GamepadState::default()
        }
    }

    /// Queues a rumble request for slot `pad` (0 for every connected gamepad). Returns `false`
    /// when the host does not support rumble, the slot is not 0..=4, rumble is unavailable during
    /// script creation, or the frame already holds the maximum number of requests. A refusal is
    /// also logged as a script error, as for audio requests, even if the guest ignores the result.
    pub fn rumble(&self, pad: u8, strong: f32, weak: f32, seconds: f32) -> bool {
        let Some(callback) = self.host.gamepad_rumble else {
            return false;
        };
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe { callback(self.host.call_ctx(), u32::from(pad), strong, weak, seconds) }
    }

    /// Returns the kind, capabilities and touchpad of slot `pad` (1..=4). Empty slots, unknown
    /// slots and hosts without ABI v33 gamepad callbacks return [`GamepadKind::None`].
    pub fn gamepad_device(&self, pad: u8) -> GamepadDevice {
        let Some(callback) = self.host.gamepad_device else {
            return GamepadDevice::default();
        };
        let mut device = abi::RveGamepadDevice::default();
        // SAFETY: the host pointer and output slot remain valid during this script callback.
        if unsafe { callback(self.host.call_ctx(), u32::from(pad), &mut device) } {
            GamepadDevice { device }
        } else {
            GamepadDevice::default()
        }
    }

    /// Queues trigger motor rumble (Xbox impulse triggers) for slot `pad` (0 for every slot).
    /// Values are clamped like [`Input::rumble`]. Returns `false` when the host refuses it.
    pub fn rumble_triggers(&self, pad: u8, left: f32, right: f32, seconds: f32) -> bool {
        let Some(callback) = self.host.gamepad_rumble_triggers else {
            return false;
        };
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe { callback(self.host.call_ctx(), u32::from(pad), left, right, seconds) }
    }

    /// Queues a light colour (channels in [0, 1]) for slot `pad` (0 for every slot); `None`
    /// returns the slot to its default colour. Returns `false` when the host refuses it.
    pub fn set_gamepad_light(&self, pad: u8, color: Option<[f32; 3]>) -> bool {
        let Some(callback) = self.host.gamepad_set_light else {
            return false;
        };
        let [red, green, blue] = color.unwrap_or_default();
        let restore = u32::from(color.is_none());
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe {
            callback(
                self.host.call_ctx(),
                u32::from(pad),
                red,
                green,
                blue,
                restore,
            )
        }
    }

    /// Queues the player lights in `mask` (bits 0..=4, left to right) for slot `pad` (0 for every
    /// slot); `None` returns the slot to its default lights.
    pub fn set_gamepad_player_lights(&self, pad: u8, mask: Option<u8>) -> bool {
        let Some(callback) = self.host.gamepad_set_player_lights else {
            return false;
        };
        let restore = u32::from(mask.is_none());
        let mask = u32::from(mask.unwrap_or_default());
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe { callback(self.host.call_ctx(), u32::from(pad), mask, restore) }
    }

    /// Queues an adaptive trigger effect for slot `pad` (0 for every slot).
    pub fn set_gamepad_trigger_effect(
        &self,
        pad: u8,
        trigger: GamepadTrigger,
        effect: GamepadTriggerEffect,
    ) -> bool {
        let Some(callback) = self.host.gamepad_set_trigger_effect else {
            return false;
        };
        let effect = effect.to_abi();
        // SAFETY: the host pointer and effect remain valid during this script callback.
        unsafe {
            callback(
                self.host.call_ctx(),
                u32::from(pad),
                trigger.code(),
                &effect,
            )
        }
    }

    /// Queues the `.rvepadpreset` at project virtual path `path` for slot `pad` (0 for every
    /// slot). A missing or invalid preset is reported as a script error when it is loaded.
    pub fn play_gamepad_preset(&self, pad: u8, path: &str) -> bool {
        let Some(callback) = self.host.gamepad_play_preset else {
            return false;
        };
        // SAFETY: the host pointer and path remain valid during this script callback.
        unsafe {
            callback(
                self.host.call_ctx(),
                u32::from(pad),
                RveStr::from_str_ref(path),
            )
        }
    }

    /// Queues a stop of the preset playing on slot `pad` (0 for every slot).
    pub fn stop_gamepad_preset(&self, pad: u8) -> bool {
        let Some(callback) = self.host.gamepad_stop_preset else {
            return false;
        };
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe { callback(self.host.call_ctx(), u32::from(pad)) }
    }

    /// Returns whether a key is currently held.
    pub fn key_down(&self, key: Key) -> bool {
        self.key_state(key) & abi::RVE_INPUT_DOWN != 0
    }

    /// Returns whether a key became held in this frame.
    pub fn key_pressed(&self, key: Key) -> bool {
        self.key_state(key) & abi::RVE_INPUT_PRESSED != 0
    }

    /// Returns whether a key became released in this frame.
    pub fn key_released(&self, key: Key) -> bool {
        self.key_state(key) & abi::RVE_INPUT_RELEASED != 0
    }

    /// Returns whether a mouse button is currently held.
    pub fn mouse_down(&self, button: MouseButton) -> bool {
        self.mouse_button_state(button) & abi::RVE_INPUT_DOWN != 0
    }

    /// Returns whether a mouse button became held in this frame.
    pub fn mouse_pressed(&self, button: MouseButton) -> bool {
        self.mouse_button_state(button) & abi::RVE_INPUT_PRESSED != 0
    }

    /// Returns whether a mouse button became released in this frame.
    pub fn mouse_released(&self, button: MouseButton) -> bool {
        self.mouse_button_state(button) & abi::RVE_INPUT_RELEASED != 0
    }

    /// Returns whether the cursor is visible, or `None` when the host predates ABI v8.
    pub fn cursor_visible(&self) -> Option<bool> {
        self.cursor_state().map(|state| state.visible)
    }

    /// Returns whether the cursor is locked, or `None` when the host predates ABI v8.
    pub fn cursor_locked(&self) -> Option<bool> {
        self.cursor_state().map(|state| state.locked)
    }

    fn cursor_state(&self) -> Option<abi::RveCursorState> {
        let callback = self.host.cursor_state?;
        let mut state = abi::RveCursorState {
            visible: true,
            locked: false,
        };
        // SAFETY: the host pointer and output slot remain valid during this script callback.
        unsafe { callback(self.host.call_ctx(), &mut state) }.then_some(state)
    }

    /// Returns the cursor position in physical window pixels.
    pub fn cursor(&self) -> [f32; 2] {
        self.input_vector(self.host.cursor_position)
    }

    /// Returns accumulated raw mouse motion since the preceding script update.
    pub fn mouse_delta(&self) -> [f32; 2] {
        self.input_vector(self.host.mouse_delta)
    }

    /// Returns accumulated wheel motion in lines since the preceding script update.
    pub fn wheel(&self) -> [f32; 2] {
        self.input_vector(self.host.wheel_delta)
    }

    fn key_state(&self, key: Key) -> u32 {
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe { (self.host.key_state)(self.host.call_ctx(), key as u32) }
    }

    fn action_state(&self, name: &str) -> u32 {
        let Some(callback) = self.host.action_state else {
            return 0;
        };
        // SAFETY: the name is borrowed only for the host callback.
        unsafe {
            callback(
                self.host.call_ctx(),
                RveStr::from_str_ref(name),
                abi::RVE_ACTION_BUTTON,
            )
        }
    }

    fn action_value(&self, name: &str, kind: u32) -> Option<[f32; 2]> {
        let callback = self.host.action_value?;
        let mut value = [0.0; 2];
        // SAFETY: name and output storage remain valid for the host callback.
        unsafe {
            callback(
                self.host.call_ctx(),
                RveStr::from_str_ref(name),
                kind,
                &mut value,
            )
            .then_some(value)
        }
    }

    fn mouse_button_state(&self, button: MouseButton) -> u32 {
        // SAFETY: the host pointer remains valid during this script callback.
        unsafe { (self.host.mouse_button_state)(self.host.call_ctx(), button as u32) }
    }

    fn input_vector(&self, callback: abi::RveInputVectorFn) -> [f32; 2] {
        let mut value = [0.0; 2];
        // SAFETY: the host pointer and output slot remain valid during this script callback.
        let _ = unsafe { callback(self.host.call_ctx(), &mut value) };
        value
    }
}

impl Object {
    /// Returns this object's local transform, including earlier writes in the current callback.
    pub fn transform(&self, ctx: &mut Context<'_>) -> Option<Transform> {
        let mut transform = RveTransform::default();
        // SAFETY: the host pointer and output slot are valid during this guest callback.
        if !unsafe { (ctx.host.get_local)(ctx.host.call_ctx(), self.handle, &mut transform) } {
            return None;
        }
        Some(transform.into())
    }

    /// Stages this object's local transform.
    pub fn set_transform(&self, ctx: &mut Context<'_>, transform: Transform) -> bool {
        let transform: RveTransform = transform.into();
        // SAFETY: the host pointer and transform are valid during this guest callback.
        unsafe { (ctx.host.set_local)(ctx.host.call_ctx(), self.handle, &transform) }
    }

    /// Returns this object's camera settings, or `None` if it is not a camera or the host does
    /// not provide ABI v2 camera callbacks.
    pub fn camera_settings(&self, ctx: &Context<'_>) -> Option<CameraSettings> {
        let callback = ctx.host.get_camera_settings?;
        let mut settings = RveCameraSettings::default();
        // SAFETY: host callback and output storage are valid during this guest callback.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut settings) } {
            return None;
        }
        settings.try_into().ok()
    }

    /// Stages this object's camera settings. Returns false when the host lacks ABI v2 camera
    /// callbacks, the object is not a camera, or the settings are invalid or read-only.
    pub fn set_camera_settings(&self, ctx: &mut Context<'_>, settings: CameraSettings) -> bool {
        let Some(callback) = ctx.host.set_camera_settings else {
            return false;
        };
        let settings: RveCameraSettings = settings.into();
        // SAFETY: host callback and settings are valid during this guest callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &settings) }
    }

    /// Returns this camera's post-process settings in the flat ABI v12 layout. `None` when the
    /// object is not a camera or the host does not provide ABI v12 post-process callbacks.
    pub fn post_process(&self, ctx: &Context<'_>) -> Option<RvePostProcessSettings> {
        let callback = ctx.host.get_post_process?;
        let mut settings = RvePostProcessSettings::default();
        // SAFETY: host callback and output storage are valid during this guest callback.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &mut settings) } {
            Some(settings)
        } else {
            None
        }
    }

    /// Stages this camera's post-process settings. Returns false when the host lacks ABI v12
    /// callbacks, the object is not a camera, or the settings are out of range.
    pub fn set_post_process(
        &self,
        ctx: &mut Context<'_>,
        settings: &RvePostProcessSettings,
    ) -> bool {
        let Some(callback) = ctx.host.set_post_process else {
            return false;
        };
        // SAFETY: host callback and settings are valid during this guest callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, settings) }
    }

    /// Number of screen shader slots of this camera; `None` when the object is not a camera or the
    /// host does not provide ABI v14 callbacks.
    pub fn screen_shader_count(&self, ctx: &Context<'_>) -> Option<u32> {
        let callback = ctx.host.screen_shader_count?;
        let mut count = 0;
        // SAFETY: host callback and output storage are valid during this guest callback.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &mut count) } {
            Some(count)
        } else {
            None
        }
    }

    /// Returns one screen shader slot (zero-based). `None` when the slot does not exist.
    pub fn screen_shader(&self, ctx: &Context<'_>, slot: u32) -> Option<RveScreenShaderState> {
        let callback = ctx.host.get_screen_shader?;
        let mut state = RveScreenShaderState::default();
        // SAFETY: host callback and output storage are valid during this guest callback.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, slot, &mut state) } {
            Some(state)
        } else {
            None
        }
    }

    /// Stages enabled flag and parameters of one screen shader slot (zero-based). Returns false when
    /// the host lacks ABI v14 callbacks, the object is not a camera or the slot does not exist.
    pub fn set_screen_shader(
        &self,
        ctx: &mut Context<'_>,
        slot: u32,
        state: &RveScreenShaderState,
    ) -> bool {
        let Some(callback) = ctx.host.set_screen_shader else {
            return false;
        };
        // SAFETY: host callback and state are valid during this guest callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, slot, state) }
    }

    /// Stages this object as the active scene camera.
    pub fn activate_camera(&self, ctx: &mut Context<'_>) -> bool {
        let Some(callback) = ctx.host.set_active_camera else {
            return false;
        };
        // SAFETY: host callback is valid during this guest callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle) }
    }

    /// Returns this object's column-major world matrix snapshot.
    pub fn world_matrix(&self, ctx: &mut Context<'_>) -> Option<[f32; 16]> {
        let mut matrix = [0.0; 16];
        // SAFETY: the host pointer and output slot are valid during this guest callback.
        if !unsafe { (ctx.host.world_matrix)(ctx.host.call_ctx(), self.handle, &mut matrix) } {
            return None;
        }
        Some(matrix)
    }

    /// Reads a dynamic body's latest linear velocity.
    pub fn get_velocity(&self, ctx: &Context<'_>) -> Result<[f32; 3], PhysicsError> {
        let callback = ctx.host.get_velocity.ok_or(PhysicsError::Unavailable)?;
        let mut value = [0.0; 3];
        // SAFETY: callback and output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) } {
            return Err(PhysicsError::Rejected);
        }
        finite_vector(value)
            .then_some(value)
            .ok_or(PhysicsError::InvalidInput)
    }

    /// Stages a dynamic body's linear velocity.
    pub fn set_velocity(
        &self,
        ctx: &mut Context<'_>,
        velocity: [f32; 3],
    ) -> Result<(), PhysicsError> {
        let callback = ctx.host.set_velocity;
        self.physics_vector_command(ctx, velocity, callback)
    }

    /// Stages an impulse on a dynamic body.
    pub fn add_impulse(
        &self,
        ctx: &mut Context<'_>,
        impulse: [f32; 3],
    ) -> Result<(), PhysicsError> {
        let callback = ctx.host.add_impulse;
        self.physics_vector_command(ctx, impulse, callback)
    }

    /// Stages a force on a dynamic body for the next physics substeps.
    pub fn add_force(&self, ctx: &mut Context<'_>, force: [f32; 3]) -> Result<(), PhysicsError> {
        let callback = ctx.host.add_force;
        self.physics_vector_command(ctx, force, callback)
    }

    fn physics_vector_command(
        &self,
        ctx: &Context<'_>,
        value: [f32; 3],
        callback: Option<abi::RvePhysicsSetVectorFn>,
    ) -> Result<(), PhysicsError> {
        if !finite_vector(value) {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = callback.ok_or(PhysicsError::Unavailable)?;
        // SAFETY: callback and vector storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &value) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Moves a character-controller capsule and returns its blocked translation and ground state.
    pub fn move_character(
        &self,
        ctx: &mut Context<'_>,
        displacement: [f32; 3],
    ) -> Result<CharacterMove, PhysicsError> {
        if !finite_vector(displacement) {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = ctx.host.move_character.ok_or(PhysicsError::Unavailable)?;
        let mut result = RveCharacterMoveResult::default();
        // SAFETY: callback and input/output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &displacement, &mut result) } {
            return Err(PhysicsError::Rejected);
        }
        if !finite_vector(result.translation) {
            return Err(PhysicsError::InvalidInput);
        }
        Ok(result.into())
    }

    /// Reads whether this object's character controller is grounded.
    pub fn is_grounded(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError> {
        let callback = ctx.host.is_grounded.ok_or(PhysicsError::Unavailable)?;
        let mut grounded = false;
        // SAFETY: callback and output storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &mut grounded) } {
            Ok(grounded)
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Stages whether this object's collider participates in queries and contacts.
    pub fn set_collider_enabled(
        &self,
        ctx: &mut Context<'_>,
        enabled: bool,
    ) -> Result<(), PhysicsError> {
        let callback = ctx
            .host
            .set_collider_enabled
            .ok_or(PhysicsError::Unavailable)?;
        // SAFETY: callback is valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, enabled) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Reads the collider's latest enabled state, including writes earlier in this callback.
    pub fn is_collider_enabled(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError> {
        let callback = ctx
            .host
            .is_collider_enabled
            .ok_or(PhysicsError::Unavailable)?;
        let mut enabled = false;
        // SAFETY: callback and output storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &mut enabled) } {
            Ok(enabled)
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Returns this object's stable scene id.
    pub fn id(&self, ctx: &mut Context<'_>) -> Option<String> {
        Self::object_string(ctx, self.handle, ctx.host.object_id)
    }

    /// Returns this object's display name.
    pub fn name(&self, ctx: &mut Context<'_>) -> Option<String> {
        Self::object_string(ctx, self.handle, ctx.host.object_name)
    }

    fn object_string(
        ctx: &Context<'_>,
        handle: u64,
        callback: abi::RveObjectStringFn,
    ) -> Option<String> {
        let mut value = RveStr::empty();
        // SAFETY: the host pointer and output slot are valid during this guest callback.
        if !unsafe { callback(ctx.host.call_ctx(), handle, &mut value) } {
            return None;
        }
        // SAFETY: the host keeps returned strings alive through the current guest callback.
        unsafe { value.to_str().ok().map(str::to_owned) }
    }
}

impl Physics<'_> {
    /// Precise contact in metres, available only during collision enter.
    pub fn contact_point64(&self) -> Option<[f64; 3]> {
        let callback = self.host.contact_point64?;
        let mut point = [0.; 3];
        // SAFETY: the point and context live for this call.
        unsafe { callback(self.host.call_ctx(), &mut point) }.then_some(point)
    }

    /// Casts a ray without including triggers or ignoring an object.
    pub fn raycast(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max_distance: f32,
    ) -> Result<Option<PhysicsRaycastHit>, PhysicsError> {
        self.raycast_with_options(origin, direction, max_distance, false, None)
    }

    /// Casts a ray with trigger and self-exclusion options.
    pub fn raycast_with_options(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max_distance: f32,
        include_triggers: bool,
        ignore: Option<Object>,
    ) -> Result<Option<PhysicsRaycastHit>, PhysicsError> {
        if !finite_vector(origin)
            || !finite_vector(direction)
            || direction.iter().all(|component| *component == 0.0)
            || !max_distance.is_finite()
            || max_distance < 0.0
        {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = self.host.raycast.ok_or(PhysicsError::Unavailable)?;
        let mut result = RveRaycastHit::default();
        // SAFETY: callback and all vector/output storage remain valid through this script call.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                &origin,
                &direction,
                max_distance,
                include_triggers,
                ignore.map_or(0, |object| object.handle),
                &mut result,
            )
        } {
            return Err(PhysicsError::Rejected);
        }
        if result.object == 0 {
            return Ok(None);
        }
        if !finite_vector(result.point)
            || !finite_vector(result.normal)
            || !result.distance.is_finite()
        {
            return Err(PhysicsError::InvalidInput);
        }
        Ok(Some(PhysicsRaycastHit {
            object: Object {
                handle: result.object,
            },
            point: result.point,
            normal: result.normal,
            distance: result.distance,
        }))
    }
}

impl Object {
    /// Reads the collider component, including writes earlier in this callback.
    pub fn collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError> {
        let callback = ctx
            .host
            .physics_get_collider
            .ok_or(PhysicsError::Unavailable)?;
        let mut value = RveColliderValue::default();
        // SAFETY: callback and output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) } {
            return Err(PhysicsError::Rejected);
        }
        collider_from_abi(value)
    }

    /// Reads the collider component. This name mirrors Lua's `get_collider` method.
    pub fn get_collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError> {
        self.collider(ctx)
    }

    /// Stages a replacement collider component; applied when the callback commits.
    pub fn set_collider(
        &self,
        ctx: &mut Context<'_>,
        collider: Collider,
    ) -> Result<(), PhysicsError> {
        let callback = ctx
            .host
            .physics_set_collider
            .ok_or(PhysicsError::Unavailable)?;
        let value = collider_to_abi(collider);
        // SAFETY: callback and input storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &value) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Reads the rigid body component, including writes earlier in this callback.
    pub fn rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError> {
        let callback = ctx
            .host
            .physics_get_rigid_body
            .ok_or(PhysicsError::Unavailable)?;
        let mut value = RveRigidBodyValue::default();
        // SAFETY: callback and output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) } {
            return Err(PhysicsError::Rejected);
        }
        rigid_body_from_abi(value)
    }

    /// Reads the current CCD policy (ABI 38).
    pub fn get_ccd(&self, ctx: &Context<'_>) -> Result<CcdMode, PhysicsError> {
        let callback = ctx.host.physics_get_ccd.ok_or(PhysicsError::Unavailable)?;
        let mut code = 0;
        // SAFETY: output storage remains live throughout the call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut code) } {
            return Err(PhysicsError::Rejected);
        }
        match code {
            0 => Ok(CcdMode::Auto),
            1 => Ok(CcdMode::Off),
            2 => Ok(CcdMode::On),
            _ => Err(PhysicsError::InvalidInput),
        }
    }
    /// Stages a change to the CCD policy (ABI 38).
    pub fn set_ccd(&self, ctx: &mut Context<'_>, mode: CcdMode) -> Result<(), PhysicsError> {
        let callback = ctx.host.physics_set_ccd.ok_or(PhysicsError::Unavailable)?;
        // SAFETY: the context is valid during this callback.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, mode as u32) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }
    /// Reads the rigid body component. This name mirrors Lua's `get_rigid_body` method.
    pub fn get_rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError> {
        self.rigid_body(ctx)
    }

    /// Stages a replacement rigid body component.
    pub fn set_rigid_body(
        &self,
        ctx: &mut Context<'_>,
        body: RigidBody,
    ) -> Result<(), PhysicsError> {
        let callback = ctx
            .host
            .physics_set_rigid_body
            .ok_or(PhysicsError::Unavailable)?;
        let value = rigid_body_to_abi(body);
        // SAFETY: callback and input storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &value) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Reads the character controller component, including writes earlier in this callback.
    pub fn controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError> {
        let callback = ctx
            .host
            .physics_get_controller
            .ok_or(PhysicsError::Unavailable)?;
        let mut value = RveControllerValue::default();
        // SAFETY: callback and output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) } {
            return Err(PhysicsError::Rejected);
        }
        Ok(controller_from_abi(value))
    }

    /// Reads the character controller component. This name mirrors Lua's `get_controller` method.
    pub fn get_controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError> {
        self.controller(ctx)
    }

    /// Stages a replacement character controller component.
    pub fn set_controller(
        &self,
        ctx: &mut Context<'_>,
        controller: CharacterController,
    ) -> Result<(), PhysicsError> {
        let callback = ctx
            .host
            .physics_set_controller
            .ok_or(PhysicsError::Unavailable)?;
        let value = controller_to_abi(controller);
        // SAFETY: callback and input storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &value) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Moves a character horizontally by `velocity.x/z` per second plus gravity. `velocity.y` is
    /// ignored. Only valid during update.
    pub fn simple_move(
        &self,
        ctx: &mut Context<'_>,
        velocity: [f32; 3],
    ) -> Result<CharacterMove, PhysicsError> {
        if !finite_vector(velocity) {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = ctx
            .host
            .physics_simple_move
            .ok_or(PhysicsError::Unavailable)?;
        let mut result = RveCharacterMoveResult::default();
        // SAFETY: callback and input/output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &velocity, &mut result) } {
            return Err(PhysicsError::Rejected);
        }
        Ok(result.into())
    }

    /// Starts a jump when the character is grounded; `Ok(false)` if it is airborne.
    pub fn jump(&self, ctx: &mut Context<'_>) -> Result<bool, PhysicsError> {
        let callback = ctx.host.physics_jump.ok_or(PhysicsError::Unavailable)?;
        let mut jumped = false;
        // SAFETY: callback and output storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &mut jumped) } {
            Ok(jumped)
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Reads the character's vertical velocity, including writes earlier in this callback.
    pub fn vertical_velocity(&self, ctx: &Context<'_>) -> Result<f32, PhysicsError> {
        let callback = ctx
            .host
            .physics_vertical_velocity
            .ok_or(PhysicsError::Unavailable)?;
        let mut velocity = 0.0f32;
        // SAFETY: callback and output storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &mut velocity) } {
            Ok(velocity)
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Objects whose colliders overlap this object's body through an active trigger pair.
    pub fn overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError> {
        let callback = ctx.host.physics_overlaps.ok_or(PhysicsError::Unavailable)?;
        // SAFETY: the host writes at most `capacity` handles into the buffer for this call.
        Ok(host_handles(|out, capacity, count| unsafe {
            callback(ctx.host.call_ctx(), self.handle, out, capacity, count)
        }))
    }

    /// Lists the objects in active trigger pairs with this object. Mirrors Lua's `get_overlaps`.
    pub fn get_overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError> {
        self.overlaps(ctx)
    }
}

impl Physics<'_> {
    /// Objects whose colliders intersect a convex shape at `center`.
    pub fn overlap(
        &self,
        shape: QueryShape,
        center: [f32; 3],
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        if !finite_vector(center) {
            return Err(PhysicsError::InvalidInput);
        }
        let shape = query_shape_to_abi(shape)?;
        let callback = self.host.physics_overlap.ok_or(PhysicsError::Unavailable)?;
        let ignore = options
            .ignore
            .iter()
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let query = query_options_to_abi(options, &ignore);
        // SAFETY: shape, center, options and the ignore buffer remain valid through this call.
        Ok(host_handles(|out, capacity, count| unsafe {
            callback(
                self.host.call_ctx(),
                &shape,
                &center,
                &query,
                out,
                capacity,
                count,
            )
        }))
    }

    /// Objects intersecting a sphere centered at `center`.
    pub fn overlap_sphere(
        &self,
        center: [f32; 3],
        radius: f32,
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        self.overlap(QueryShape::Sphere { radius }, center, options)
    }

    /// Objects intersecting an axis-aligned box with full extents `size`.
    pub fn overlap_box(
        &self,
        center: [f32; 3],
        size: [f32; 3],
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        self.overlap(QueryShape::Box { size }, center, options)
    }

    /// Objects intersecting an upright capsule centered at `center`.
    pub fn overlap_capsule(
        &self,
        center: [f32; 3],
        radius: f32,
        height: f32,
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        self.overlap(QueryShape::Capsule { radius, height }, center, options)
    }

    /// Every ray hit, nearest first. Triggers and layers follow `options`.
    pub fn raycast_all(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max_distance: f32,
        options: QueryOptions<'_>,
    ) -> Result<Vec<PhysicsRaycastHit>, PhysicsError> {
        if !finite_vector(origin)
            || !finite_vector(direction)
            || direction.iter().all(|component| *component == 0.0)
            || !max_distance.is_finite()
            || max_distance < 0.0
        {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = self
            .host
            .physics_raycast_all
            .ok_or(PhysicsError::Unavailable)?;
        let ignore = options
            .ignore
            .iter()
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let query = query_options_to_abi(options, &ignore);
        let mut count = 0usize;
        // SAFETY: a null buffer with zero capacity asks only for the hit count.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                &origin,
                &direction,
                max_distance,
                &query,
                std::ptr::null_mut(),
                0,
                &mut count,
            )
        } {
            return Err(PhysicsError::Rejected);
        }
        let mut hits = vec![RveRaycastHit::default(); count];
        let mut written = 0usize;
        // SAFETY: `hits` has `count` writable entries; the host writes at most that many.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                &origin,
                &direction,
                max_distance,
                &query,
                hits.as_mut_ptr(),
                count,
                &mut written,
            )
        } {
            return Err(PhysicsError::Rejected);
        }
        hits.truncate(written.min(count));
        hits.into_iter()
            .filter(|hit| hit.object != 0)
            .map(hit_from_abi)
            .collect()
    }

    /// Sweeps a convex shape from `center` along `displacement` and returns the first hit.
    pub fn shape_cast(
        &self,
        shape: QueryShape,
        center: [f32; 3],
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit>, PhysicsError> {
        if !finite_vector(center) || !finite_vector(displacement) || !skin.is_finite() || skin < 0.0
        {
            return Err(PhysicsError::InvalidInput);
        }
        let shape = query_shape_to_abi(shape)?;
        let callback = self
            .host
            .physics_shape_cast
            .ok_or(PhysicsError::Unavailable)?;
        let ignore = options
            .ignore
            .iter()
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let query = query_options_to_abi(options, &ignore);
        let mut result = RveRaycastHit::default();
        // SAFETY: shape, vectors, options and the ignore buffer remain valid through this call.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                &shape,
                &center,
                &displacement,
                skin,
                &query,
                &mut result,
            )
        } {
            return Err(PhysicsError::Rejected);
        }
        if result.object == 0 {
            return Ok(None);
        }
        hit_from_abi(result).map(Some)
    }

    /// Sweeps a sphere from `center` along `displacement` and returns the first hit.
    pub fn sphere_cast(
        &self,
        center: [f32; 3],
        radius: f32,
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit>, PhysicsError> {
        self.shape_cast(
            QueryShape::Sphere { radius },
            center,
            displacement,
            skin,
            options,
        )
    }

    /// Sweeps an axis-aligned box with full extents `size` and returns the first hit.
    pub fn box_cast(
        &self,
        center: [f32; 3],
        size: [f32; 3],
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit>, PhysicsError> {
        self.shape_cast(
            QueryShape::Box { size },
            center,
            displacement,
            skin,
            options,
        )
    }

    /// Sweeps an upright capsule from `center` and returns the first hit.
    pub fn capsule_cast(
        &self,
        center: [f32; 3],
        radius: f32,
        height: f32,
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit>, PhysicsError> {
        self.shape_cast(
            QueryShape::Capsule { radius, height },
            center,
            displacement,
            skin,
            options,
        )
    }
}

/// Builds the ABI options over `ignore`, which must outlive the returned value's use.
fn query_options_to_abi(options: QueryOptions<'_>, ignore: &[u64]) -> RveQueryOptions {
    RveQueryOptions {
        layer_mask: options.layer_mask,
        include_triggers: options.include_triggers,
        ignore: if ignore.is_empty() {
            std::ptr::null()
        } else {
            ignore.as_ptr()
        },
        ignore_count: ignore.len(),
    }
}

fn hit_from_abi(result: RveRaycastHit) -> Result<PhysicsRaycastHit, PhysicsError> {
    if !finite_vector(result.point) || !finite_vector(result.normal) || !result.distance.is_finite()
    {
        return Err(PhysicsError::InvalidInput);
    }
    Ok(PhysicsRaycastHit {
        object: Object {
            handle: result.object,
        },
        point: result.point,
        normal: result.normal,
        distance: result.distance,
    })
}

impl From<RveCharacterMoveResult> for CharacterMove {
    fn from(value: RveCharacterMoveResult) -> Self {
        Self {
            translation: value.translation,
            grounded: value.grounded,
            collided: value.collided,
        }
    }
}

fn finite_vector(value: [f32; 3]) -> bool {
    value.into_iter().all(f32::is_finite)
}

struct BorrowedAbiValue<'a> {
    value: RveValue,
    _children: Vec<BorrowedAbiValue<'a>>,
    _array: Vec<RveValue>,
    _lifetime: PhantomData<&'a Value>,
}

impl<'a> BorrowedAbiValue<'a> {
    fn new(value: &'a Value) -> Self {
        match value {
            Value::Bool(value) => Self::leaf(RveValue {
                tag: RVE_VALUE_BOOL,
                data: RveValueData { boolean: *value },
            }),
            Value::Int(value) => Self::leaf(RveValue {
                tag: RVE_VALUE_INT,
                data: RveValueData { integer: *value },
            }),
            Value::Float(value) => Self::leaf(RveValue {
                tag: RVE_VALUE_FLOAT,
                data: RveValueData { float: *value },
            }),
            Value::String(value) => Self::leaf(RveValue {
                tag: RVE_VALUE_STR,
                data: RveValueData {
                    string: RveStr::from_str_ref(value),
                },
            }),
            Value::Asset(value) => Self::leaf(RveValue {
                tag: abi::RVE_VALUE_ASSET,
                data: RveValueData {
                    string: RveStr::from_str_ref(value),
                },
            }),
            Value::Object(value) => Self::leaf(RveValue::object(value.handle)),
            Value::Array(values) => {
                let children = values.iter().map(Self::new).collect::<Vec<_>>();
                let array = children.iter().map(|child| child.value).collect::<Vec<_>>();
                let value = RveValue {
                    tag: RVE_VALUE_ARRAY,
                    data: RveValueData {
                        array: RveArray {
                            ptr: array.as_ptr(),
                            len: array.len(),
                        },
                    },
                };
                Self {
                    value,
                    _children: children,
                    _array: array,
                    _lifetime: PhantomData,
                }
            }
        }
    }

    fn leaf(value: RveValue) -> Self {
        Self {
            value,
            _children: Vec::new(),
            _array: Vec::new(),
            _lifetime: PhantomData,
        }
    }
}

/// Network mode seen by a guest script.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetMode {
    /// No network: the local process is the only authority.
    Offline,
    /// Listen server: the local process is the server and also has a local player.
    Host,
    /// Dedicated server.
    Server,
    /// Client connected to a server.
    Client,
}

/// Destination of a network message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetTarget {
    /// The server.
    Server,
    /// Every connected peer.
    All,
    /// One peer by number.
    Peer(u32),
}

/// Failure of a network call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetError {
    /// The host does not provide network callbacks.
    Unavailable,
    /// The host refused the call in the current phase or state.
    Rejected,
    /// The name or value violates the message limits, or the target is not valid here.
    InvalidInput,
}

impl std::fmt::Display for NetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "network callback is unavailable in this host",
            Self::Rejected => "network operation was rejected by the host",
            Self::InvalidInput => "network input violates the message limits or target rules",
        })
    }
}

impl std::error::Error for NetError {}

fn net_status(status: u32) -> Result<(), NetError> {
    match status {
        RVE_NET_OK => Ok(()),
        RVE_NET_INVALID_INPUT => Err(NetError::InvalidInput),
        _ => Err(NetError::Rejected),
    }
}

fn net_target(target: NetTarget) -> (u32, u32) {
    match target {
        NetTarget::Server => (RVE_NET_TARGET_SERVER, 0),
        NetTarget::All => (RVE_NET_TARGET_ALL, 0),
        NetTarget::Peer(peer) => (RVE_NET_TARGET_PEER, peer),
    }
}

/// Call-scoped network access from [`Context::net`].
pub struct Net<'a> {
    host: &'a RveHost,
}

impl Net<'_> {
    /// Returns the network mode; without host callbacks it is [`NetMode::Offline`].
    pub fn mode(&self) -> Result<NetMode, NetError> {
        let callback = self.host.net_mode.ok_or(NetError::Unavailable)?;
        // SAFETY: the host context is valid for this callback.
        Ok(match unsafe { callback(self.host.call_ctx()) } {
            RVE_NET_MODE_HOST => NetMode::Host,
            RVE_NET_MODE_SERVER => NetMode::Server,
            RVE_NET_MODE_CLIENT => NetMode::Client,
            _ => NetMode::Offline,
        })
    }

    /// True for offline, listen-server and dedicated-server modes.
    pub fn is_server(&self) -> Result<bool, NetError> {
        Ok(matches!(
            self.mode()?,
            NetMode::Offline | NetMode::Host | NetMode::Server
        ))
    }

    /// True for listen-server and client modes.
    pub fn is_client(&self) -> Result<bool, NetError> {
        Ok(matches!(self.mode()?, NetMode::Host | NetMode::Client))
    }

    /// Returns the number of this process's peer.
    pub fn local_peer(&self) -> Result<u32, NetError> {
        let callback = self.host.net_local_peer.ok_or(NetError::Unavailable)?;
        // SAFETY: the host context is valid for this callback.
        Ok(unsafe { callback(self.host.call_ctx()) })
    }

    /// Returns the remote peers, without the local one.
    pub fn peers(&self) -> Result<Vec<u32>, NetError> {
        let callback = self.host.net_peers.ok_or(NetError::Unavailable)?;
        let mut count = 0_usize;
        // SAFETY: a zero-capacity call writes only the total count.
        if !unsafe { callback(self.host.call_ctx(), std::ptr::null_mut(), 0, &mut count) } {
            return Err(NetError::Rejected);
        }
        let mut peers = vec![0_u32; count];
        let mut total = 0_usize;
        // SAFETY: the buffer holds `count` entries; the host writes at most that many.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                peers.as_mut_ptr(),
                peers.len(),
                &mut total,
            )
        } {
            return Err(NetError::Rejected);
        }
        peers.truncate(total.min(count));
        Ok(peers)
    }

    /// Stages a message for `target`. `reliable` selects ordered delivery.
    pub fn send(
        &self,
        target: NetTarget,
        name: &str,
        value: &Value,
        reliable: bool,
    ) -> Result<(), NetError> {
        let callback = self.host.net_send.ok_or(NetError::Unavailable)?;
        let (kind, peer) = net_target(target);
        let value = BorrowedAbiValue::new(value);
        // SAFETY: strings and the recursive ABI value remain alive for the duration of this call.
        let status = unsafe {
            callback(
                self.host.call_ctx(),
                kind,
                peer,
                RveStr::from_str_ref(name),
                &value.value,
                reliable,
            )
        };
        net_status(status)
    }
}

impl Object {
    /// Network number of this object, or `None` without a network identity.
    pub fn net_id(&self, ctx: &Context<'_>) -> Result<Option<u32>, NetError> {
        let callback = ctx.host.net_object_id.ok_or(NetError::Unavailable)?;
        let mut id = 0_u32;
        // SAFETY: the host owns the output slot for this call.
        Ok(unsafe { callback(ctx.host.call_ctx(), self.handle, &mut id) }.then_some(id))
    }

    /// Owner peer of this object, or `None` when no owner is assigned.
    pub fn net_owner(&self, ctx: &Context<'_>) -> Result<Option<u32>, NetError> {
        let callback = ctx.host.net_object_owner.ok_or(NetError::Unavailable)?;
        let mut owner = 0_u32;
        // SAFETY: the host owns the output slot for this call.
        Ok(unsafe { callback(ctx.host.call_ctx(), self.handle, &mut owner) }.then_some(owner))
    }

    /// True when the local peer owns this object.
    pub fn is_owner(&self, ctx: &Context<'_>) -> Result<bool, NetError> {
        let callback = ctx.host.net_object_is_owner.ok_or(NetError::Unavailable)?;
        let mut owner = false;
        // SAFETY: the host owns the output slot for this call.
        Ok(unsafe { callback(ctx.host.call_ctx(), self.handle, &mut owner) } && owner)
    }

    /// True when this process may change the state of this object.
    pub fn has_authority(&self, ctx: &Context<'_>) -> Result<bool, NetError> {
        let callback = ctx
            .host
            .net_object_has_authority
            .ok_or(NetError::Unavailable)?;
        let mut authority = false;
        // SAFETY: the host owns the output slot for this call.
        Ok(unsafe { callback(ctx.host.call_ctx(), self.handle, &mut authority) } && authority)
    }

    /// Assigns the owner peer; only the server, a listen server or offline mode may do it.
    pub fn set_net_owner(&self, ctx: &mut Context<'_>, peer: u32) -> Result<(), NetError> {
        let callback = ctx.host.net_object_set_owner.ok_or(NetError::Unavailable)?;
        // SAFETY: the host context is valid for this callback.
        net_status(unsafe { callback(ctx.host.call_ctx(), self.handle, peer) })
    }

    /// Stages a message for the same object on `target`'s side.
    pub fn net_send(
        &self,
        ctx: &mut Context<'_>,
        name: &str,
        value: &Value,
        target: NetTarget,
        reliable: bool,
    ) -> Result<(), NetError> {
        let callback = ctx.host.net_object_send.ok_or(NetError::Unavailable)?;
        let (kind, peer) = net_target(target);
        let value = BorrowedAbiValue::new(value);
        // SAFETY: strings and the recursive ABI value remain alive for the duration of this call.
        let status = unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                kind,
                peer,
                RveStr::from_str_ref(name),
                &value.value,
                reliable,
            )
        };
        net_status(status)
    }
}

/// Reads a host handle list in two calls: the first learns the total count, the second fills a
/// buffer of that size. Returns an empty list if the host refuses either call.
fn host_handles(mut call: impl FnMut(*mut u64, usize, *mut usize) -> bool) -> Vec<Object> {
    let mut count = 0usize;
    if !call(std::ptr::null_mut(), 0, &mut count) {
        return Vec::new();
    }
    let mut handles = vec![0u64; count];
    let mut written = 0usize;
    if !call(handles.as_mut_ptr(), count, &mut written) {
        return Vec::new();
    }
    handles.truncate(written.min(count));
    handles
        .into_iter()
        .filter(|&handle| handle != 0)
        .map(|handle| Object { handle })
        .collect()
}

impl Object {
    /// Returns the parent object, or `None` for a root object or an unavailable one.
    pub fn parent(&self, ctx: &mut Context<'_>) -> Option<Object> {
        let callback = ctx.host.object_parent?;
        let mut parent = 0u64;
        // SAFETY: the host context and the output slot are valid for this callback.
        let ok = unsafe { callback(ctx.host.call_ctx(), self.handle, &mut parent) };
        (ok && parent != 0).then_some(Object { handle: parent })
    }

    /// Returns direct children in document and spawn order; empty for an unavailable object.
    pub fn children(&self, ctx: &mut Context<'_>) -> Vec<Object> {
        let Some(callback) = ctx.host.object_children else {
            return Vec::new();
        };
        let (host, handle) = (ctx.host.call_ctx(), self.handle);
        // SAFETY: the host context and output buffers are valid for each call.
        host_handles(|out, capacity, count| unsafe { callback(host, handle, out, capacity, count) })
    }

    /// Sets the parent (`None` makes a root). `keep_world` keeps the world pose.
    pub fn set_parent(
        &self,
        ctx: &mut Context<'_>,
        parent: Option<Object>,
        keep_world: bool,
    ) -> bool {
        let Some(callback) = ctx.host.object_set_parent else {
            return false;
        };
        let parent = parent.map_or(0, |parent| parent.handle);
        // SAFETY: the host context is valid for this callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, parent, keep_world) }
    }

    /// Returns this object's own active flag; `None` if the object is unavailable.
    pub fn is_active(&self, ctx: &mut Context<'_>) -> Option<bool> {
        bool_query(ctx.host.object_is_active, ctx, self.handle)
    }

    /// Returns whether this object and all its ancestors are active.
    pub fn active_in_hierarchy(&self, ctx: &mut Context<'_>) -> Option<bool> {
        bool_query(ctx.host.object_active_in_hierarchy, ctx, self.handle)
    }

    /// Sets this object's own active flag. Returns false if the write is refused.
    pub fn set_active(&self, ctx: &mut Context<'_>, active: bool) -> bool {
        let Some(callback) = ctx.host.object_set_active else {
            return false;
        };
        // SAFETY: the host context is valid for this callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, active) }
    }

    /// Returns whether this root object persists when a scene is loaded.
    pub fn keep_on_load(&self, ctx: &Context<'_>) -> Option<bool> {
        let callback = ctx.host.object_keep_on_load?;
        let mut keep = false;
        // SAFETY: the host callback and output slot are valid during this guest call.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut keep) }.then_some(keep)
    }

    /// Stages whether this root object persists when a scene is loaded.
    pub fn set_keep_on_load(&self, ctx: &mut Context<'_>, keep: bool) -> bool {
        let Some(callback) = ctx.host.object_set_keep_on_load else {
            return false;
        };
        // SAFETY: the host pointer remains valid during this guest callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, keep) }
    }

    /// Finds another script instance on this object: a lite script is found by its virtual path
    /// and a heavy script by its registered name. Returns `None` if no such instance exists.
    pub fn script(&self, ctx: &Context<'_>, key: &str) -> Option<ScriptRef> {
        let callback = ctx.host.object_script?;
        let mut handle = 0;
        // SAFETY: the key and output slot live through this synchronous host call.
        unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                RveStr::from_str_ref(key),
                &mut handle,
            )
        }
        .then_some(ScriptRef { handle })
    }

    /// Returns the precise local position in metres when available.
    pub fn local_position64(&self, ctx: &Context<'_>) -> Option<[f64; 3]> {
        let callback = ctx.host.object_local_position64?;
        let mut out = [0.; 3];
        // SAFETY: the result and context live for this call.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut out) }.then_some(out)
    }

    /// Replaces all three local axes in metres.
    pub fn set_local_position64(&self, ctx: &mut Context<'_>, position: [f64; 3]) -> bool {
        let Some(callback) = ctx.host.object_set_local_position64 else {
            return false;
        };
        // SAFETY: the vector and context live for this call.
        position.into_iter().all(f64::is_finite)
            && unsafe { callback(ctx.host.call_ctx(), self.handle, &position) }
    }

    /// Returns the precise world position in metres when available.
    pub fn world_position64(&self, ctx: &Context<'_>) -> Option<[f64; 3]> {
        let callback = ctx.host.object_world_position64?;
        let mut out = [0.; 3];
        // SAFETY: the result and context live for this call.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &mut out) }.then_some(out)
    }

    /// Replaces all three world axes in metres.
    pub fn set_world_position64(&self, ctx: &mut Context<'_>, position: [f64; 3]) -> bool {
        let Some(callback) = ctx.host.object_set_world_position64 else {
            return false;
        };
        // SAFETY: the vector and context live for this call.
        position.into_iter().all(f64::is_finite)
            && unsafe { callback(ctx.host.call_ctx(), self.handle, &position) }
    }

    /// Returns the world position.
    pub fn world_position(&self, ctx: &mut Context<'_>) -> Option<[f32; 3]> {
        vec3_query(ctx.host.object_world_position, ctx, self.handle)
    }

    /// Sets the world position, keeping the parent space in mind.
    pub fn set_world_position(&self, ctx: &mut Context<'_>, position: [f32; 3]) -> bool {
        let Some(callback) = ctx.host.object_set_world_position else {
            return false;
        };
        // SAFETY: the host context and the vector are valid for this callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &position) }
    }

    /// Returns the world rotation as Euler angles in degrees.
    pub fn world_rotation(&self, ctx: &mut Context<'_>) -> Option<[f32; 3]> {
        vec3_query(ctx.host.object_world_rotation, ctx, self.handle)
    }

    /// Sets the world rotation from Euler angles in degrees.
    pub fn set_world_rotation(&self, ctx: &mut Context<'_>, rotation_deg: [f32; 3]) -> bool {
        let Some(callback) = ctx.host.object_set_world_rotation else {
            return false;
        };
        // SAFETY: the host context and the vector are valid for this callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, &rotation_deg) }
    }

    /// Returns the tag; an empty string means no tag.
    pub fn tag(&self, ctx: &mut Context<'_>) -> Option<String> {
        let callback = ctx.host.object_tag?;
        let mut value = RveStr::from_static("");
        // SAFETY: the host context and the output slot are valid for this callback.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) } {
            return None;
        }
        // SAFETY: the host keeps the string valid for the duration of this callback.
        unsafe { value.to_str() }.ok().map(str::to_owned)
    }

    /// Sets the tag `[A-Za-z0-9_-]{1,64}`, or an empty string to clear it.
    pub fn set_tag(&self, ctx: &mut Context<'_>, tag: &str) -> bool {
        let Some(callback) = ctx.host.object_set_tag else {
            return false;
        };
        // SAFETY: the borrowed string is valid for this call.
        unsafe { callback(ctx.host.call_ctx(), self.handle, RveStr::from_str_ref(tag)) }
    }

    /// Returns the layer index `0..32`.
    pub fn layer(&self, ctx: &mut Context<'_>) -> Option<u32> {
        let callback = ctx.host.object_layer?;
        let mut layer = 0u32;
        // SAFETY: the host context and the output slot are valid for this callback.
        (unsafe { callback(ctx.host.call_ctx(), self.handle, &mut layer) }).then_some(layer)
    }

    /// Sets the layer index `0..32`.
    pub fn set_layer(&self, ctx: &mut Context<'_>, layer: u32) -> bool {
        let Some(callback) = ctx.host.object_set_layer else {
            return false;
        };
        // SAFETY: the host context is valid for this callback.
        unsafe { callback(ctx.host.call_ctx(), self.handle, layer) }
    }

    /// Returns whether the object has the named component (see [`crate::abi::RVE_COMPONENT_NAMES`]),
    /// or `script:<path>` for an attached Lua script.
    pub fn has_component(&self, ctx: &mut Context<'_>, name: &str) -> bool {
        let Some(callback) = ctx.host.object_has_component else {
            return false;
        };
        let mut present = false;
        // SAFETY: the borrowed name and the output slot are valid for this callback.
        let ok = unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                RveStr::from_str_ref(name),
                &mut present,
            )
        };
        ok && present
    }

    /// Returns the names of the built-in components this object has.
    pub fn components(&self, ctx: &mut Context<'_>) -> Vec<&'static str> {
        crate::abi::RVE_COMPONENT_NAMES
            .into_iter()
            .filter(|name| self.has_component(ctx, name))
            .collect()
    }
}

fn bool_query(
    callback: Option<abi::RveObjectBoolQueryFn>,
    ctx: &mut Context<'_>,
    handle: u64,
) -> Option<bool> {
    let callback = callback?;
    let mut value = false;
    // SAFETY: the host context and the output slot are valid for this callback.
    (unsafe { callback(ctx.host.call_ctx(), handle, &mut value) }).then_some(value)
}

fn vec3_query(
    callback: Option<abi::RveObjectVec3QueryFn>,
    ctx: &mut Context<'_>,
    handle: u64,
) -> Option<[f32; 3]> {
    let callback = callback?;
    let mut value = [0.0; 3];
    // SAFETY: the host context and the output slot are valid for this callback.
    (unsafe { callback(ctx.host.call_ctx(), handle, &mut value) }).then_some(value)
}

impl Context<'_> {
    /// Finds the first live object with this display name, including inactive ones.
    pub fn find_by_name(&self, name: &str) -> Option<Object> {
        self.find_list(self.host.find_objects_by_name, name)
            .into_iter()
            .next()
    }

    /// Finds every live object with this display name.
    pub fn find_all_by_name(&self, name: &str) -> Vec<Object> {
        self.find_list(self.host.find_objects_by_name, name)
    }

    /// Finds the first live object with this tag.
    pub fn find_with_tag(&self, tag: &str) -> Option<Object> {
        self.find_list(self.host.find_objects_by_tag, tag)
            .into_iter()
            .next()
    }

    /// Finds every live object with this tag.
    pub fn find_all_with_tag(&self, tag: &str) -> Vec<Object> {
        self.find_list(self.host.find_objects_by_tag, tag)
    }

    /// Sets this script instance's enabled flag. Applied after this callback commits.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        let Some(callback) = self.host.script_set_enabled else {
            return false;
        };
        // SAFETY: the host context is valid for this callback.
        unsafe { callback(self.host.call_ctx(), enabled) }
    }

    /// Returns this script instance's enabled flag; `false` if the host lacks the callback.
    pub fn enabled(&self) -> bool {
        let Some(callback) = self.host.script_enabled else {
            return false;
        };
        let mut enabled = false;
        // SAFETY: the host context and the output slot are valid for this callback.
        unsafe { callback(self.host.call_ctx(), &mut enabled) && enabled }
    }

    fn find_list(&self, callback: Option<abi::RveFindObjectsFn>, value: &str) -> Vec<Object> {
        let Some(callback) = callback else {
            return Vec::new();
        };
        let host = self.host.call_ctx();
        // SAFETY: the host context and the borrowed string are valid for each call.
        host_handles(|out, capacity, count| unsafe {
            callback(host, RveStr::from_str_ref(value), out, capacity, count)
        })
    }
}

/// Failure of a UI call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiError {
    /// The host does not provide UI callbacks.
    Unavailable,
    /// The host refused the call: a stale handle, an unsupported property, or a write outside
    /// lifecycle calls.
    Rejected,
    /// The value does not fit the property, for example a non-finite number or a bad index.
    InvalidInput,
}

impl std::fmt::Display for UiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "UI callback is unavailable in this host",
            Self::Rejected => "UI operation was rejected by the host",
            Self::InvalidInput => "UI value does not fit the property",
        })
    }
}

impl std::error::Error for UiError {}

fn ui_status(status: u32) -> Result<(), UiError> {
    match status {
        RVE_UI_OK => Ok(()),
        RVE_UI_INVALID_INPUT => Err(UiError::InvalidInput),
        _ => Err(UiError::Rejected),
    }
}

/// Handle of an open canvas. A closed canvas's handle is rejected, even if its slot is reused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Canvas {
    raw: u64,
}

/// Handle of one element of a canvas.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Element {
    canvas: Canvas,
    index: u32,
}

impl Element {
    /// The canvas that contains this element.
    pub fn canvas(self) -> Canvas {
        self.canvas
    }
}

/// Value of an element. A dropdown index counts from zero.
#[derive(Clone, Debug, PartialEq)]
pub enum UiValue {
    Number(f64),
    Bool(bool),
    Index(usize),
    Text(String),
    Color([u8; 4]),
}

/// Kind of a UI event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiEventKind {
    Click,
    ValueChanged,
    Submit,
    Cancel,
    Focus,
    Blur,
    HoverEnter,
    HoverExit,
}

/// UI event delivered to [`Script::on_ui_event`].
#[derive(Clone, Debug, PartialEq)]
pub struct UiEvent {
    pub kind: UiEventKind,
    pub canvas: Canvas,
    pub element: Element,
    /// Identifier of the element in its document.
    pub element_id: String,
    /// Value carried by the event, when the kind has one.
    pub value: Option<UiValue>,
}

/// Rectangle of an element in canvas units: anchors, pivot, and offsets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiRect {
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    pub offset_min: [f32; 2],
    pub offset_max: [f32; 2],
}

impl From<RveUiRect> for UiRect {
    fn from(rect: RveUiRect) -> Self {
        Self {
            anchor_min: rect.anchor_min,
            anchor_max: rect.anchor_max,
            pivot: rect.pivot,
            offset_min: rect.offset_min,
            offset_max: rect.offset_max,
        }
    }
}

impl From<UiRect> for RveUiRect {
    fn from(rect: UiRect) -> Self {
        Self {
            anchor_min: rect.anchor_min,
            anchor_max: rect.anchor_max,
            pivot: rect.pivot,
            offset_min: rect.offset_min,
            offset_max: rect.offset_max,
        }
    }
}

fn empty_ui_value() -> RveUiValue {
    RveUiValue {
        kind: RVE_UI_VALUE_NONE,
        flag: false,
        number: 0.0,
        integer: 0,
        text: RveStr::empty(),
        color: [0; 4],
    }
}

/// Converts a host value; `None` means the host reported no value.
///
/// # Safety
/// For a text value, `value.text` must refer to readable storage for this callback.
unsafe fn ui_value_from_abi(value: RveUiValue) -> Result<Option<UiValue>, UiError> {
    Ok(match value.kind {
        RVE_UI_VALUE_NONE => None,
        RVE_UI_VALUE_NUMBER => Some(UiValue::Number(value.number)),
        RVE_UI_VALUE_BOOL => Some(UiValue::Bool(value.flag)),
        RVE_UI_VALUE_INDEX => Some(UiValue::Index(
            usize::try_from(value.integer).map_err(|_| UiError::Rejected)?,
        )),
        RVE_UI_VALUE_TEXT => {
            // SAFETY: the caller guarantees the host keeps the text readable for this callback.
            let text = unsafe { value.text.to_str() }.map_err(|_| UiError::Rejected)?;
            Some(UiValue::Text(text.to_owned()))
        }
        RVE_UI_VALUE_COLOR => Some(UiValue::Color(value.color)),
        _ => return Err(UiError::Rejected),
    })
}

/// Borrowed host value for `value`; the caller keeps `value` alive for the call.
fn ui_value_to_abi(value: &UiValue) -> Result<RveUiValue, UiError> {
    let mut abi = empty_ui_value();
    match value {
        UiValue::Number(number) => {
            abi.kind = RVE_UI_VALUE_NUMBER;
            abi.number = *number;
        }
        UiValue::Bool(flag) => {
            abi.kind = RVE_UI_VALUE_BOOL;
            abi.flag = *flag;
        }
        UiValue::Index(index) => {
            abi.kind = RVE_UI_VALUE_INDEX;
            abi.integer = i64::try_from(*index).map_err(|_| UiError::InvalidInput)?;
        }
        UiValue::Text(text) => {
            abi.kind = RVE_UI_VALUE_TEXT;
            abi.text = RveStr::from_str_ref(text);
        }
        UiValue::Color(color) => {
            abi.kind = RVE_UI_VALUE_COLOR;
            abi.color = *color;
        }
    }
    Ok(abi)
}

fn ui_event_kind(kind: u32) -> Option<UiEventKind> {
    Some(match kind {
        RVE_UI_EVENT_CLICK => UiEventKind::Click,
        RVE_UI_EVENT_VALUE_CHANGED => UiEventKind::ValueChanged,
        RVE_UI_EVENT_SUBMIT => UiEventKind::Submit,
        RVE_UI_EVENT_CANCEL => UiEventKind::Cancel,
        RVE_UI_EVENT_FOCUS => UiEventKind::Focus,
        RVE_UI_EVENT_BLUR => UiEventKind::Blur,
        RVE_UI_EVENT_HOVER_ENTER => UiEventKind::HoverEnter,
        RVE_UI_EVENT_HOVER_EXIT => UiEventKind::HoverExit,
        _ => return None,
    })
}

/// Call-scoped UI access from [`Context::ui`]. Every method returns [`UiError::Unavailable`]
/// when the host has no UI callbacks.
pub struct Ui<'a> {
    host: &'a RveHost,
}

impl Ui<'_> {
    /// Opens a preloaded `.rveui` document as a canvas owned by this object.
    pub fn open(&self, path: &str) -> Result<Canvas, UiError> {
        let callback = self.host.ui_open.ok_or(UiError::Unavailable)?;
        let mut raw = 0_u64;
        // SAFETY: the host and the output slot are valid for this callback.
        let status =
            unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(path), &mut raw) };
        ui_status(status)?;
        Ok(Canvas { raw })
    }

    /// Closes a canvas at the end of this call; later calls in the same callback see it closed.
    pub fn close(&self, canvas: Canvas) -> Result<(), UiError> {
        let callback = self.host.ui_close.ok_or(UiError::Unavailable)?;
        // SAFETY: the host is valid for this callback and checks the handle itself.
        ui_status(unsafe { callback(self.host.call_ctx(), canvas.raw) })
    }

    /// The canvas of an object's `ui_canvas` component, if it is open.
    pub fn canvas_of(&self, object: Object) -> Option<Canvas> {
        let callback = self.host.ui_object_canvas?;
        let mut raw = 0_u64;
        // SAFETY: the host and the output slot are valid for this callback.
        unsafe { callback(self.host.call_ctx(), object.handle, &mut raw) }.then_some(Canvas { raw })
    }

    /// The element that has focus, if any.
    pub fn focused(&self) -> Option<Element> {
        let callback = self.host.ui_focused?;
        let mut canvas = 0_u64;
        let mut index = 0_u32;
        // SAFETY: the host and both output slots are valid for this callback.
        unsafe { callback(self.host.call_ctx(), &mut canvas, &mut index) }.then_some(Element {
            canvas: Canvas { raw: canvas },
            index,
        })
    }

    /// Whether the pointer was over interactive UI on the last update.
    pub fn pointer_over(&self) -> bool {
        self.host
            .ui_pointer_over
            // SAFETY: the host is valid for this callback.
            .is_some_and(|callback| unsafe { callback(self.host.call_ctx()) })
    }

    /// The element with this identifier, or `None` when the canvas has no such element.
    pub fn find(&self, canvas: Canvas, id: &str) -> Result<Option<Element>, UiError> {
        let callback = self.host.ui_find.ok_or(UiError::Unavailable)?;
        let mut index = 0_u32;
        // SAFETY: the host and the output slot are valid for this callback.
        let found = unsafe {
            callback(
                self.host.call_ctx(),
                canvas.raw,
                RveStr::from_str_ref(id),
                &mut index,
            )
        };
        Ok(found.then_some(Element { canvas, index }))
    }

    fn get(&self, canvas: u64, element: u32, property: u32) -> Result<RveUiValue, UiError> {
        let callback = self.host.ui_get.ok_or(UiError::Unavailable)?;
        let mut out = empty_ui_value();
        // SAFETY: the host and the output slot are valid for this callback.
        ui_status(unsafe { callback(self.host.call_ctx(), canvas, element, property, &mut out) })?;
        Ok(out)
    }

    fn set(
        &self,
        canvas: u64,
        element: u32,
        property: u32,
        value: &UiValue,
    ) -> Result<(), UiError> {
        let callback = self.host.ui_set.ok_or(UiError::Unavailable)?;
        let value = ui_value_to_abi(value)?;
        // SAFETY: the host reads the borrowed value only during this callback; `value` lives on.
        ui_status(unsafe { callback(self.host.call_ctx(), canvas, element, property, &value) })
    }

    fn get_bool(&self, canvas: u64, element: u32, property: u32) -> Result<bool, UiError> {
        match self.get(canvas, element, property)? {
            RveUiValue {
                kind: RVE_UI_VALUE_BOOL,
                flag,
                ..
            } => Ok(flag),
            _ => Err(UiError::Rejected),
        }
    }

    /// Whether the canvas is visible.
    pub fn canvas_visible(&self, canvas: Canvas) -> Result<bool, UiError> {
        self.get_bool(canvas.raw, 0, RVE_UI_PROP_CANVAS_VISIBLE)
    }

    pub fn set_canvas_visible(&self, canvas: Canvas, visible: bool) -> Result<(), UiError> {
        self.set(
            canvas.raw,
            0,
            RVE_UI_PROP_CANVAS_VISIBLE,
            &UiValue::Bool(visible),
        )
    }

    /// Drawing layer of the canvas; higher layers draw above lower ones.
    pub fn canvas_layer(&self, canvas: Canvas) -> Result<i32, UiError> {
        match self.get(canvas.raw, 0, RVE_UI_PROP_CANVAS_LAYER)? {
            RveUiValue {
                kind: RVE_UI_VALUE_INTEGER,
                integer,
                ..
            } => i32::try_from(integer).map_err(|_| UiError::Rejected),
            _ => Err(UiError::Rejected),
        }
    }

    pub fn set_canvas_layer(&self, canvas: Canvas, layer: i32) -> Result<(), UiError> {
        let callback = self.host.ui_set.ok_or(UiError::Unavailable)?;
        let value = RveUiValue {
            kind: RVE_UI_VALUE_INTEGER,
            integer: i64::from(layer),
            ..empty_ui_value()
        };
        // SAFETY: the host reads the value only during this callback.
        ui_status(unsafe {
            callback(
                self.host.call_ctx(),
                canvas.raw,
                0,
                RVE_UI_PROP_CANVAS_LAYER,
                &value,
            )
        })
    }

    /// Text of a `Text` or `InputField` element.
    pub fn text(&self, element: Element) -> Result<String, UiError> {
        match self.get_value_abi(element, RVE_UI_PROP_TEXT)? {
            Some(UiValue::Text(text)) => Ok(text),
            _ => Err(UiError::Rejected),
        }
    }

    pub fn set_text(&self, element: Element, text: &str) -> Result<(), UiError> {
        self.set(
            element.canvas.raw,
            element.index,
            RVE_UI_PROP_TEXT,
            &UiValue::Text(text.to_owned()),
        )
    }

    /// Value of a slider, progress bar, toggle, dropdown, or input field. `None` for a dropdown
    /// without a selection.
    pub fn value(&self, element: Element) -> Result<Option<UiValue>, UiError> {
        self.get_value_abi(element, RVE_UI_PROP_VALUE)
    }

    pub fn set_value(&self, element: Element, value: UiValue) -> Result<(), UiError> {
        self.set(element.canvas.raw, element.index, RVE_UI_PROP_VALUE, &value)
    }

    fn get_value_abi(&self, element: Element, property: u32) -> Result<Option<UiValue>, UiError> {
        let value = self.get(element.canvas.raw, element.index, property)?;
        // SAFETY: the host keeps the text of the value readable for this callback.
        unsafe { ui_value_from_abi(value) }
    }

    pub fn element_visible(&self, element: Element) -> Result<bool, UiError> {
        self.get_bool(element.canvas.raw, element.index, RVE_UI_PROP_VISIBLE)
    }

    pub fn set_element_visible(&self, element: Element, visible: bool) -> Result<(), UiError> {
        self.set(
            element.canvas.raw,
            element.index,
            RVE_UI_PROP_VISIBLE,
            &UiValue::Bool(visible),
        )
    }

    pub fn interactable(&self, element: Element) -> Result<bool, UiError> {
        self.get_bool(element.canvas.raw, element.index, RVE_UI_PROP_INTERACTABLE)
    }

    pub fn set_interactable(&self, element: Element, interactable: bool) -> Result<(), UiError> {
        self.set(
            element.canvas.raw,
            element.index,
            RVE_UI_PROP_INTERACTABLE,
            &UiValue::Bool(interactable),
        )
    }

    /// Tint color of the element as sRGB bytes.
    pub fn color(&self, element: Element) -> Result<[u8; 4], UiError> {
        match self.get(element.canvas.raw, element.index, RVE_UI_PROP_COLOR)? {
            RveUiValue {
                kind: RVE_UI_VALUE_COLOR,
                color,
                ..
            } => Ok(color),
            _ => Err(UiError::Rejected),
        }
    }

    pub fn set_color(&self, element: Element, color: [u8; 4]) -> Result<(), UiError> {
        self.set(
            element.canvas.raw,
            element.index,
            RVE_UI_PROP_COLOR,
            &UiValue::Color(color),
        )
    }

    /// Replaces the image of an `Image` or `Button` element with a declared `.png` path.
    pub fn set_image(&self, element: Element, path: &str) -> Result<(), UiError> {
        let callback = self.host.ui_set_image.ok_or(UiError::Unavailable)?;
        // SAFETY: the host copies the borrowed path during this callback.
        ui_status(unsafe {
            callback(
                self.host.call_ctx(),
                element.canvas.raw,
                element.index,
                RveStr::from_str_ref(path),
            )
        })
    }

    pub fn rect(&self, element: Element) -> Result<UiRect, UiError> {
        let callback = self.host.ui_get_rect.ok_or(UiError::Unavailable)?;
        let mut out = RveUiRect {
            anchor_min: [0.0; 2],
            anchor_max: [0.0; 2],
            pivot: [0.0; 2],
            offset_min: [0.0; 2],
            offset_max: [0.0; 2],
        };
        // SAFETY: the host and the output slot are valid for this callback.
        ui_status(unsafe {
            callback(
                self.host.call_ctx(),
                element.canvas.raw,
                element.index,
                &mut out,
            )
        })?;
        Ok(out.into())
    }

    pub fn set_rect(&self, element: Element, rect: UiRect) -> Result<(), UiError> {
        let callback = self.host.ui_set_rect.ok_or(UiError::Unavailable)?;
        let rect = RveUiRect::from(rect);
        // SAFETY: the host reads the rectangle only during this callback.
        ui_status(unsafe {
            callback(
                self.host.call_ctx(),
                element.canvas.raw,
                element.index,
                &rect,
            )
        })
    }

    /// Replaces the options of a dropdown; the selection is kept only while its index remains.
    pub fn set_options(&self, element: Element, options: &[&str]) -> Result<(), UiError> {
        let callback = self.host.ui_set_options.ok_or(UiError::Unavailable)?;
        let borrowed: Vec<RveStr> = options
            .iter()
            .map(|option| RveStr::from_str_ref(option))
            .collect();
        // SAFETY: `borrowed` and the strings it points to outlive this callback.
        ui_status(unsafe {
            callback(
                self.host.call_ctx(),
                element.canvas.raw,
                element.index,
                borrowed.as_ptr(),
                borrowed.len(),
            )
        })
    }

    /// Moves focus to a focusable element.
    pub fn focus(&self, element: Element) -> Result<(), UiError> {
        let callback = self.host.ui_focus.ok_or(UiError::Unavailable)?;
        // SAFETY: the host is valid for this callback and checks the handle itself.
        ui_status(unsafe { callback(self.host.call_ctx(), element.canvas.raw, element.index) })
    }

    /// Current UI language code; `None` without project string tables or on hosts before ABI v27.
    pub fn language(&self) -> Option<String> {
        let callback = self.host.ui_language?;
        let mut value = RveValue::integer(0);
        // SAFETY: the host keeps the string alive until this guest callback ends.
        if !unsafe { callback(self.host.call_ctx(), &mut value) } {
            return None;
        }
        // SAFETY: the host keeps all nested buffers alive until the current guest callback ends.
        match unsafe { value.into_owned() } {
            Ok(Value::String(language)) => Some(language),
            _ => None,
        }
    }

    /// Switches the UI language of every canvas; keys missing in it fall back to the default
    /// language, then to the key itself. Unknown languages are rejected.
    pub fn set_language(&self, language: &str) -> Result<(), UiError> {
        let callback = self.host.ui_set_language.ok_or(UiError::Unavailable)?;
        // SAFETY: the host copies the borrowed code during this callback.
        ui_status(unsafe { callback(self.host.call_ctx(), RveStr::from_str_ref(language)) })
    }
}

#[doc(hidden)]
pub mod __private {
    use super::{
        AnimationMarker, Canvas, CollisionContact, Context, Element, JointBreak, Object, Params,
        Script, UiEvent, ValueError, ui_event_kind, ui_value_from_abi,
    };
    use crate::abi::{
        RVE_COLLISION_ENTER, RVE_COLLISION_EXIT, RVE_NET_EVENT_MESSAGE,
        RVE_NET_EVENT_PEER_CONNECTED, RVE_NET_EVENT_PEER_DISCONNECTED, RVE_PARAM_HAS_MAX,
        RVE_PARAM_HAS_MIN, RVE_TRIGGER_ENTER, RVE_TRIGGER_EXIT, RVE_TRIGGER_STAY,
        RveAnimationMarker, RveAnimationMarkerFn, RveCollisionEvent, RveCollisionFn, RveCommandFn,
        RveCreateFn, RveDropFn, RveHost, RveJointBreakEvent, RveJointBreakFn, RveMessageFn,
        RveNetEvent, RveNetEventFn, RveParamDesc, RveParams, RveSetPropertyFn, RveStartFn,
        RveStatus, RveStr, RveTimerFn, RveUiEvent, RveUiEventFn, RveUpdateFn, RveValue,
    };
    use std::any::Any;
    use std::ffi::c_void;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    /// Guest state of one script instance. `properties` holds its declared values: creation values,
    /// then writes the host delivers through [`Script::set_property`].
    struct GuestInstance {
        script: Box<dyn Script>,
        properties: Params,
        declared_properties: Vec<String>,
    }

    // Mirrors the fields of `RveScriptDesc`, which the macro fills in one call.
    #[allow(clippy::too_many_arguments)]
    pub const fn descriptor(
        name: &'static str,
        create: RveCreateFn,
        start: RveStartFn,
        update: RveUpdateFn,
        fixed_update: RveUpdateFn,
        late_update: RveUpdateFn,
        timer: RveTimerFn,
        message: RveMessageFn,
        destroy: RveStartFn,
        drop: RveDropFn,
        command: RveCommandFn,
        collision: RveCollisionFn,
        net_event: RveNetEventFn,
        ui_event: RveUiEventFn,
        enable: RveStartFn,
        disable: RveStartFn,
        set_property: RveSetPropertyFn,
        animation_marker: RveAnimationMarkerFn,
        joint_break: RveJointBreakFn,
        params: &'static [RveParamDesc],
    ) -> crate::abi::RveScriptDesc {
        crate::abi::RveScriptDesc {
            name: RveStr::from_static(name),
            create,
            start,
            update,
            message,
            destroy,
            drop,
            params: params.as_ptr(),
            param_count: params.len(),
            command: Some(command),
            collision: Some(collision),
            net_event: Some(net_event),
            ui_event: Some(ui_event),
            on_enable: Some(enable),
            on_disable: Some(disable),
            on_fixed_update: Some(fixed_update),
            on_late_update: Some(late_update),
            on_timer: Some(timer),
            set_property: Some(set_property),
            animation_marker: Some(animation_marker),
            joint_break: Some(joint_break),
        }
    }

    /// One parameter descriptor for [`crate::script_module!`] tables.
    pub const fn param(
        name: &'static str,
        kind: u32,
        default: RveValue,
        min: Option<f64>,
        max: Option<f64>,
        label: Option<&'static str>,
    ) -> RveParamDesc {
        let mut flags = 0;
        let min = match min {
            Some(min) => {
                flags |= RVE_PARAM_HAS_MIN;
                min
            }
            None => 0.0,
        };
        let max = match max {
            Some(max) => {
                flags |= RVE_PARAM_HAS_MAX;
                max
            }
            None => 0.0,
        };
        RveParamDesc {
            name: RveStr::from_static(name),
            kind,
            default,
            min,
            max,
            flags,
            label: match label {
                Some(label) => RveStr::from_static(label),
                None => RveStr::empty(),
            },
            argument: RveStr::empty(),
        }
    }

    pub const fn param_argument(
        name: &'static str,
        kind: u32,
        default: RveValue,
        argument: &'static str,
        label: Option<&'static str>,
    ) -> RveParamDesc {
        let mut descriptor = param(name, kind, default, None, None, label);
        descriptor.argument = RveStr::from_static(argument);
        descriptor
    }

    pub unsafe fn create(
        host: *const RveHost,
        params: *const RveParams,
        out: *mut *mut c_void,
        factory: fn(&Params) -> Result<Box<dyn Script>, String>,
    ) -> RveStatus {
        // SAFETY: the caller provides valid callback pointers as required by this function.
        unsafe { create_with_param_descs(host, params, out, &[], factory) }
    }

    pub unsafe fn create_with_param_descs(
        host: *const RveHost,
        params: *const RveParams,
        out: *mut *mut c_void,
        param_descs: &'static [RveParamDesc],
        factory: fn(&Params) -> Result<Box<dyn Script>, String>,
    ) -> RveStatus {
        if out.is_null() {
            return report(host, "null create output pointer", RveStatus::Error);
        }
        // SAFETY: `out` is a callback output pointer provided by the ABI caller.
        unsafe { *out = std::ptr::null_mut() };
        let result = catch_unwind(AssertUnwindSafe(|| {
            if params.is_null() {
                return Err("null create parameter pointer".to_owned());
            }
            // SAFETY: params is valid for the callback per the ABI contract.
            let params = unsafe { (*params).into_owned() }.map_err(|error| error.to_string())?;
            let script = factory(&params)?;
            let declared_properties = param_descs
                .iter()
                .map(|param| {
                    // SAFETY: SDK descriptor names come from process-lifetime static strings.
                    unsafe { param.name.to_str() }
                        .map(str::to_owned)
                        .map_err(|error| error.to_string())
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((script, params, declared_properties))
        }));
        match result {
            Ok(Ok((script, properties, declared_properties))) => {
                let instance = Box::new(GuestInstance {
                    script,
                    properties,
                    declared_properties,
                });
                // SAFETY: out was checked above and stores the unique guest allocation.
                unsafe { *out = Box::into_raw(instance).cast() };
                RveStatus::Ok
            }
            Ok(Err(message)) => report(host, &message, RveStatus::Error),
            Err(payload) => report(host, &panic_message(payload), RveStatus::Panicked),
        }
    }

    pub unsafe fn start(instance: *mut c_void, host: *const RveHost) -> RveStatus {
        unsafe { with_context(instance, host, |script, ctx| script.on_start(ctx)) }
    }

    pub unsafe fn update(instance: *mut c_void, host: *const RveHost, dt: f32) -> RveStatus {
        unsafe { with_context(instance, host, |script, ctx| script.on_update(ctx, dt)) }
    }

    pub unsafe fn fixed_update(instance: *mut c_void, host: *const RveHost, dt: f32) -> RveStatus {
        unsafe {
            with_context(instance, host, |script, ctx| {
                script.on_fixed_update(ctx, dt)
            })
        }
    }

    pub unsafe fn late_update(instance: *mut c_void, host: *const RveHost, dt: f32) -> RveStatus {
        unsafe { with_context(instance, host, |script, ctx| script.on_late_update(ctx, dt)) }
    }

    /// Delivers a declared property write to the instance (ABI v22). The default [`Script`] hook
    /// stores the value in the instance's params; an override is responsible for its own backing
    /// state and must keep `get_property` consistent with it.
    pub unsafe fn set_property(
        instance: *mut c_void,
        host: *const RveHost,
        name: RveStr,
        value: *const crate::abi::RveValue,
        phase: u32,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() || value.is_null() {
            return report(host, "null property callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: pointers are valid for this ABI callback.
            let name = unsafe { name.to_str() }.map_err(|error| error.to_string())?;
            // SAFETY: pointers are valid for this ABI callback.
            let value =
                unsafe { (*value).into_owned() }.map_err(|error: ValueError| error.to_string())?;
            // SAFETY: instance and host are valid for this callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut properties = instance.properties.clone();
            properties.insert(name.to_owned(), value.clone());
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut properties,
                &instance.declared_properties,
            )?;
            match phase {
                crate::abi::RVE_PROPERTY_PHASE_VALIDATE => {
                    instance.script.validate_property(&context, name, &value)?;
                    context.sync_script_properties_except(instance.script.as_ref(), Some(name))?;
                }
                crate::abi::RVE_PROPERTY_PHASE_COMMIT => {
                    instance.script.set_property(&mut context, name, value);
                    instance.properties = properties;
                }
                _ => return Err("unknown property callback phase".to_owned()),
            }
            Ok(())
        }));
        status_from_result(host, result)
    }

    pub unsafe fn animation_marker(
        instance: *mut c_void,
        host: *const RveHost,
        event: *const RveAnimationMarker,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() || event.is_null() {
            return report(
                host,
                "null animation-marker callback argument",
                RveStatus::Error,
            );
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: event strings and the event pointer are valid for this ABI callback.
            let event = unsafe { &*event };
            let marker = unsafe { event.marker.to_str() }
                .map_err(|error| error.to_string())?
                .to_owned();
            let motion = unsafe { event.motion.to_str() }
                .map_err(|error| error.to_string())?
                .to_owned();
            let clip = unsafe { event.clip.to_str() }
                .map_err(|error| error.to_string())?
                .to_owned();
            let event = AnimationMarker {
                marker,
                motion,
                clip,
            };
            // SAFETY: instance and host are valid for this synchronous ABI callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            instance.script.on_animation_marker(&mut context, &event);
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn joint_break(
        instance: *mut c_void,
        host: *const RveHost,
        event: *const RveJointBreakEvent,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() || event.is_null() {
            return report(host, "null joint-break callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the event pointer is valid for this ABI callback.
            let event = JointBreak::from_abi(unsafe { *event });
            // SAFETY: instance and host are valid for this synchronous ABI callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            instance.script.on_joint_break(&mut context, event);
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn timer(instance: *mut c_void, host: *const RveHost, tag: RveStr) -> RveStatus {
        if instance.is_null() || host.is_null() {
            return report(host, "null timer callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the tag is borrowed for the duration of this ABI callback.
            let tag = unsafe { tag.to_str() }.map_err(|error| error.to_string())?;
            // SAFETY: pointers are valid for this callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            instance.script.on_timer(&mut context, tag);
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn message(
        instance: *mut c_void,
        host: *const RveHost,
        sender: RveStr,
        name: RveStr,
        value: *const crate::abi::RveValue,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() || value.is_null() {
            return report(host, "null message callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: pointers are valid for this ABI callback.
            let sender = unsafe { sender.to_str() }.map_err(|error| error.to_string())?;
            // SAFETY: pointers are valid for this ABI callback.
            let name = unsafe { name.to_str() }.map_err(|error| error.to_string())?;
            // SAFETY: pointers are valid for this ABI callback.
            let value =
                unsafe { (*value).into_owned() }.map_err(|error: ValueError| error.to_string())?;
            // SAFETY: instance and host are valid for this callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            instance
                .script
                .on_message(&mut context, sender, name, &value);
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn collision(
        instance: *mut c_void,
        host: *const RveHost,
        event: RveCollisionEvent,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() || event.other == 0 {
            return report(
                host,
                "null or invalid collision callback argument",
                RveStatus::Error,
            );
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: instance and host are valid for this synchronous ABI callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            let other = Object {
                handle: event.other,
            };
            match event.kind {
                RVE_COLLISION_ENTER => instance.script.on_collision_enter(
                    &mut context,
                    other,
                    CollisionContact {
                        point: event.point,
                        normal: event.normal,
                    },
                ),
                RVE_COLLISION_EXIT => instance.script.on_collision_exit(&mut context, other),
                RVE_TRIGGER_ENTER => instance.script.on_trigger_enter(&mut context, other),
                RVE_TRIGGER_EXIT => instance.script.on_trigger_exit(&mut context, other),
                RVE_TRIGGER_STAY => instance.script.on_trigger_stay(&mut context, other),
                _ => return Err("unknown collision event kind".to_owned()),
            }
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn command(
        instance: *mut c_void,
        host: *const RveHost,
        name: RveStr,
        args: *const RveStr,
        arg_count: usize,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() || (arg_count > 0 && args.is_null()) {
            return report(host, "null command callback argument", RveStatus::Error);
        }
        if arg_count > isize::MAX as usize / std::mem::size_of::<RveStr>() {
            return report(host, "command argument count overflow", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: name and args are borrowed for this callback by the ABI host.
            let name = unsafe { name.to_str() }.map_err(|error| error.to_string())?;
            let args = if arg_count == 0 {
                &[]
            } else {
                // SAFETY: the ABI host provides `arg_count` valid borrowed strings.
                unsafe { std::slice::from_raw_parts(args, arg_count) }
            };
            let args = args
                .iter()
                .map(|arg| unsafe { arg.to_str() }.map_err(|error| error.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            // SAFETY: instance and host are valid for the duration of this callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            instance.script.on_command(&mut context, name, &args);
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn net_event(
        instance: *mut c_void,
        host: *const RveHost,
        event: RveNetEvent,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() {
            return report(host, "null net event callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: instance and host are valid for this synchronous ABI callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            match event.kind {
                RVE_NET_EVENT_MESSAGE => {
                    if event.value.is_null() {
                        return Err("null net message value".to_owned());
                    }
                    // SAFETY: the host keeps the name and value readable for this callback.
                    let name = unsafe { event.name.to_str() }.map_err(|error| error.to_string())?;
                    // SAFETY: the host keeps the value readable for this callback.
                    let value = unsafe { (*event.value).into_owned() }
                        .map_err(|error: ValueError| error.to_string())?;
                    instance
                        .script
                        .on_net_message(&mut context, event.peer, name, &value);
                }
                RVE_NET_EVENT_PEER_CONNECTED => {
                    instance.script.on_peer_connected(&mut context, event.peer);
                }
                RVE_NET_EVENT_PEER_DISCONNECTED => {
                    // SAFETY: the host keeps the reason readable for this callback.
                    let reason =
                        unsafe { event.reason.to_str() }.map_err(|error| error.to_string())?;
                    instance
                        .script
                        .on_peer_disconnected(&mut context, event.peer, reason);
                }
                _ => return Err("unknown net event kind".to_owned()),
            }
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn ui_event(
        instance: *mut c_void,
        host: *const RveHost,
        event: RveUiEvent,
    ) -> RveStatus {
        if instance.is_null() || host.is_null() {
            return report(host, "null ui event callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: instance and host are valid for this synchronous ABI callback.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            let kind =
                ui_event_kind(event.kind).ok_or_else(|| "unknown ui event kind".to_owned())?;
            // SAFETY: the host keeps the identifier and value readable for this callback.
            let element_id =
                unsafe { event.element_id.to_str() }.map_err(|error| error.to_string())?;
            let value =
                unsafe { ui_value_from_abi(event.value) }.map_err(|error| error.to_string())?;
            instance.script.on_ui_event(
                &mut context,
                UiEvent {
                    kind,
                    canvas: Canvas { raw: event.canvas },
                    element: Element {
                        canvas: Canvas { raw: event.canvas },
                        index: event.element,
                    },
                    element_id: element_id.to_owned(),
                    value,
                },
            );
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    pub unsafe fn destroy(instance: *mut c_void, host: *const RveHost) -> RveStatus {
        unsafe { with_context(instance, host, |script, ctx| script.on_destroy(ctx)) }
    }

    pub unsafe fn enable(instance: *mut c_void, host: *const RveHost) -> RveStatus {
        unsafe { with_context(instance, host, |script, ctx| script.on_enable(ctx)) }
    }

    pub unsafe fn disable(instance: *mut c_void, host: *const RveHost) -> RveStatus {
        unsafe { with_context(instance, host, |script, ctx| script.on_disable(ctx)) }
    }

    pub unsafe fn drop_instance(instance: *mut c_void) -> RveStatus {
        if instance.is_null() {
            return RveStatus::Error;
        }
        // SAFETY: the host calls drop exactly once for each successful create.
        match catch_unwind(AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(instance.cast::<GuestInstance>()))
        })) {
            Ok(()) => RveStatus::Ok,
            Err(_) => RveStatus::Panicked,
        }
    }

    unsafe fn with_context(
        instance: *mut c_void,
        host: *const RveHost,
        callback: impl FnOnce(&mut dyn Script, &mut Context<'_>),
    ) -> RveStatus {
        if instance.is_null() || host.is_null() {
            return report(host, "null lifecycle callback argument", RveStatus::Error);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the host supplies valid call-scoped pointers.
            let instance = unsafe { &mut *instance.cast::<GuestInstance>() };
            let mut context = Context::new_with_declared_properties(
                unsafe { &*host },
                &mut instance.properties,
                &instance.declared_properties,
            )?;
            callback(instance.script.as_mut(), &mut context);
            context.sync_script_properties(instance.script.as_ref())?;
            context.commit()
        }));
        status_from_result(host, result)
    }

    fn status_from_result(
        host: *const RveHost,
        result: Result<Result<(), String>, Box<dyn Any + Send>>,
    ) -> RveStatus {
        match result {
            Ok(Ok(())) => RveStatus::Ok,
            Ok(Err(message)) => report(host, &message, RveStatus::Error),
            Err(payload) => report(host, &panic_message(payload), RveStatus::Panicked),
        }
    }

    fn report(host: *const RveHost, message: &str, status: RveStatus) -> RveStatus {
        if !host.is_null() {
            // SAFETY: host is valid while the guest callback is active.
            let host = unsafe { &*host };
            // SAFETY: host callback copies the message during this call.
            unsafe { (host.set_error)(host.ctx, RveStr::from_str_ref(message)) };
        }
        status
    }

    fn panic_message(payload: Box<dyn Any + Send>) -> String {
        if let Some(message) = payload.downcast_ref::<String>() {
            message.clone()
        } else if let Some(message) = payload.downcast_ref::<&str>() {
            (*message).to_owned()
        } else {
            "non-string panic payload".to_owned()
        }
    }
}

/// Builds a process-lifetime module table without exporting a global symbol.
///
/// Each script may declare its parameters in an optional block, see [`export_scripts!`].
#[macro_export]
macro_rules! script_module {
    ($($name:literal => $factory:path $({ $($params:tt)* })?),+ $(,)?) => {{
        const SCRIPT_COUNT: usize = <[()]>::len(&[$($crate::script_module!(@unit $name)),+]);
        static SCRIPTS: [$crate::abi::RveScriptDesc; SCRIPT_COUNT] = [
            $($crate::__rve_script_descriptor!($name, $factory, [$($($params)*)?])),+
        ];
        static MODULE: $crate::abi::RveModule = $crate::abi::RveModule::new(&SCRIPTS);
        &MODULE
    }};
    (@unit $name:literal) => { () };
}

/// Defines the required `rve_script_module` C ABI export for a game library.
///
/// A script may declare typed parameters. The host fills missing ones with their defaults and
/// rejects wrong types, out-of-range numbers and undeclared keys before calling the factory:
///
/// ```ignore
/// rve_sdk::export_scripts! {
///     "Bobber" => create_bobber {
///         amplitude: f32 = 0.15,
///         speed: f32 = 1.4 (0.0..=10.0) "Speed",
///         axis: [f32; 3] = [0.0, 1.0, 0.0],
///     }
/// }
/// ```
///
/// Supported types are `bool`, `i64`, `f32`/`f64` (float), `&str`, `[f32; 3]`, `Option<Object>`,
/// `component(name)`, `Asset`, `enum(...)`, `Color` and `Vec<T>`. Object and component defaults are
/// `None`; asset defaults are path literals, enum uses its first value, and `Vec<T>` defaults to
/// empty. Numeric types accept an inclusive `(min..=max)` range, and every parameter accepts a
/// trailing label literal for editors. A script without a block declares no schema and receives
/// scene parameters unchecked.
#[macro_export]
macro_rules! export_scripts {
    ($($name:literal => $factory:path $({ $($params:tt)* })?),+ $(,)?) => {
        #[unsafe(no_mangle)]
        #[doc = "Returns this game's static RVE script module table."]
        pub extern "C" fn rve_script_module() -> *const $crate::abi::RveModule {
            $crate::script_module!($($name => $factory $({ $($params)* })?),+)
        }
    };
}

/// Defines the optional `rve_save_migrate` C ABI export of a game library.
///
/// The host calls the function once per step, from the file's save version to the
/// `[save] version` of `project.rveproject`, before any script starts. It receives the values of
/// version `from_version` and returns the complete set for `from_version + 1`:
///
/// ```ignore
/// fn migrate(from_version: u32, mut values: rve_sdk::Params) -> Result<rve_sdk::Params, String> {
///     if from_version == 0 && let Some(score) = values.remove("points") {
///         values.insert("score".to_owned(), score);
///     }
///     Ok(values)
/// }
/// rve_sdk::export_save_migration!(migrate);
/// ```
///
/// Object values may be copied but not used with a context during migration.
#[macro_export]
macro_rules! export_save_migration {
    ($migrate:path) => {
        #[unsafe(no_mangle)]
        #[doc = "Migrates this game's save values by one schema version."]
        pub unsafe extern "C" fn rve_save_migrate(
            migration: *const $crate::abi::RveSaveMigration,
        ) -> u32 {
            // SAFETY: the host passes a migration valid for this synchronous call.
            unsafe { $crate::run_save_migration(migration, $migrate) }
        }
    };
}

/// Runs one save migration step for [`export_save_migration!`] and returns an `RveStatus`.
///
/// # Safety
/// `migration` must be null or point to a valid [`abi::RveSaveMigration`] whose buffers and
/// callbacks stay valid during this call.
#[doc(hidden)]
pub unsafe fn run_save_migration(
    migration: *const abi::RveSaveMigration,
    migrate: impl FnOnce(u32, Params) -> Result<Params, String>,
) -> u32 {
    use abi::RveStatus;
    if migration.is_null() {
        return RveStatus::Error as u32;
    }
    // SAFETY: non-null and valid per this function's contract. Only the leading version field is
    // read before the layout is known.
    let abi_version = unsafe { std::ptr::addr_of!((*migration).abi_version).read() };
    if abi_version != abi::RVE_SAVE_MIGRATION_ABI_VERSION {
        return RveStatus::Error as u32;
    }
    // SAFETY: the version matches this layout.
    let migration = unsafe { *migration };
    let report = |message: &str| {
        // SAFETY: the host callback borrows the message for this synchronous call.
        unsafe { (migration.error)(migration.ctx, RveStr::from_str_ref(message)) };
    };
    // SAFETY: the host keeps every input buffer alive during this call.
    let values = match unsafe { migration.values.into_owned() } {
        Ok(values) => values,
        Err(error) => {
            report(&format!("invalid save values: {error}"));
            return RveStatus::Error as u32;
        }
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        migrate(migration.from_version, values)
    }));
    let migrated = match result {
        Ok(Ok(migrated)) => migrated,
        Ok(Err(message)) => {
            report(&message);
            return RveStatus::Error as u32;
        }
        Err(_) => {
            report("save migration panicked");
            return RveStatus::Panicked as u32;
        }
    };
    for (key, value) in &migrated {
        let value = BorrowedAbiValue::new(value);
        // SAFETY: key and value buffers live through this synchronous host callback.
        if !unsafe { (migration.set)(migration.ctx, RveStr::from_str_ref(key), &value.value) } {
            return RveStatus::Error as u32;
        }
    }
    RveStatus::Ok as u32
}

/// Parses a parameter block into a process-lifetime `&[RveParamDesc]`.
#[doc(hidden)]
#[macro_export]
macro_rules! __rve_params {
    (@munch [$($acc:expr,)*]) => {{
        static PARAMS: &[$crate::abi::RveParamDesc] = &[$($acc),*];
        PARAMS
    }};
    (@munch [$($acc:expr,)*] $param:ident : bool = $default:literal
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param(
            stringify!($param),
            $crate::abi::RVE_PARAM_BOOL,
            $crate::abi::RveValue::boolean($default),
            None,
            None,
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : i64 = $default:literal
        $(($min:literal ..= $max:literal))? $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param(
            stringify!($param),
            $crate::abi::RVE_PARAM_INT,
            $crate::abi::RveValue::integer($default),
            $crate::__rve_bound!($($min)?),
            $crate::__rve_bound!($($max)?),
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : f32 $($tail:tt)*) => {
        $crate::__rve_params!(@munch [$($acc,)*] $param : f64 $($tail)*)
    };
    (@munch [$($acc:expr,)*] $param:ident : f64 = $default:literal
        $(($min:literal ..= $max:literal))? $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param(
            stringify!($param),
            $crate::abi::RVE_PARAM_FLOAT,
            $crate::abi::RveValue::float($default as f64),
            $crate::__rve_bound!($($min)?),
            $crate::__rve_bound!($($max)?),
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : &str = $default:literal
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param(
            stringify!($param),
            $crate::abi::RVE_PARAM_STRING,
            $crate::abi::RveValue::static_string($default),
            None,
            None,
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : [f32; 3] = [$x:literal, $y:literal, $z:literal]
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param(
            stringify!($param),
            $crate::abi::RVE_PARAM_VEC3,
            {
                static VALUES: [$crate::abi::RveValue; 3] = [
                    $crate::abi::RveValue::float($x as f64),
                    $crate::abi::RveValue::float($y as f64),
                    $crate::abi::RveValue::float($z as f64),
                ];
                $crate::abi::RveValue::array(&VALUES)
            },
            None,
            None,
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : Option<Object> = None
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param_argument(
            stringify!($param),
            $crate::abi::RVE_PARAM_OBJECT,
            $crate::abi::RveValue::object(0),
            "",
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : component($component:ident) = None
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param_argument(
            stringify!($param),
            $crate::abi::RVE_PARAM_COMPONENT,
            $crate::abi::RveValue::object(0),
            stringify!($component),
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : Asset = $default:literal
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param_argument(
            stringify!($param),
            $crate::abi::RVE_PARAM_ASSET,
            $crate::abi::RveValue::static_asset($default),
            "",
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : enum($first:literal $(, $other:literal)*)
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param_argument(
            stringify!($param),
            $crate::abi::RVE_PARAM_ENUM,
            $crate::abi::RveValue::static_string($first),
            concat!($first, "\0" $(, $other, "\0")*),
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : Color = [$r:literal, $g:literal, $b:literal]
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param_argument(
            stringify!($param),
            $crate::abi::RVE_PARAM_COLOR,
            {
                static VALUES: [$crate::abi::RveValue; 3] = [
                    $crate::abi::RveValue::float($r as f64),
                    $crate::abi::RveValue::float($g as f64),
                    $crate::abi::RveValue::float($b as f64),
                ];
                $crate::abi::RveValue::array(&VALUES)
            },
            "",
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
    (@munch [$($acc:expr,)*] $param:ident : Vec<$element:ident> = []
        $($label:literal)? $(, $($rest:tt)*)?) => {
        $crate::__rve_params!(@munch [$($acc,)* $crate::__private::param_argument(
            stringify!($param),
            $crate::abi::RVE_PARAM_ARRAY,
            $crate::abi::RveValue::array(&[]),
            $crate::__rve_element_kind!($element),
            $crate::__rve_label!($($label)?),
        ),] $($($rest)*)?)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __rve_element_kind {
    (bool) => {
        "bool"
    };
    (i64) => {
        "int"
    };
    (f32) => {
        "float"
    };
    (f64) => {
        "float"
    };
    (String) => {
        "string"
    };
    (&str) => {
        "string"
    };
    (Object) => {
        "object"
    };
    (Asset) => {
        "asset"
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __rve_bound {
    () => {
        None
    };
    ($value:literal) => {
        Some($value as f64)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __rve_label {
    () => {
        None
    };
    ($label:literal) => {
        Some($label)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __rve_script_descriptor {
    ($name:literal, $factory:path, [$($params:tt)*]) => {{
        static __RVE_PARAMS: &[$crate::abi::RveParamDesc] =
            $crate::__rve_params!(@munch [] $($params)*);
        unsafe extern "C" fn __rve_create(
            host: *const $crate::abi::RveHost,
            params: *const $crate::abi::RveParams,
            out: *mut *mut ::std::ffi::c_void,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI supplies all callback pointers for the duration of this call.
            unsafe {
                $crate::__private::create_with_param_descs(
                    host,
                    params,
                    out,
                    __RVE_PARAMS,
                    $factory,
                )
            }
        }
        unsafe extern "C" fn __rve_start(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::start(instance, host) }
        }
        unsafe extern "C" fn __rve_update(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            dt: f32,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::update(instance, host, dt) }
        }
        unsafe extern "C" fn __rve_fixed_update(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            dt: f32,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::fixed_update(instance, host, dt) }
        }
        unsafe extern "C" fn __rve_late_update(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            dt: f32,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::late_update(instance, host, dt) }
        }
        unsafe extern "C" fn __rve_timer(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            tag: $crate::abi::RveStr,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped timer tag.
            unsafe { $crate::__private::timer(instance, host, tag) }
        }
        unsafe extern "C" fn __rve_message(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            sender: $crate::abi::RveStr,
            name: $crate::abi::RveStr,
            value: *const $crate::abi::RveValue,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped message pointers.
            unsafe { $crate::__private::message(instance, host, sender, name, value) }
        }
        unsafe extern "C" fn __rve_command(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            name: $crate::abi::RveStr,
            args: *const $crate::abi::RveStr,
            arg_count: usize,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped command argument pointers.
            unsafe { $crate::__private::command(instance, host, name, args, arg_count) }
        }
        unsafe extern "C" fn __rve_collision(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            event: $crate::abi::RveCollisionEvent,
        ) -> $crate::abi::RveStatus {
            // SAFETY: the host owns the instance and event for this callback.
            unsafe { $crate::__private::collision(instance, host, event) }
        }
        unsafe extern "C" fn __rve_net_event(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            event: $crate::abi::RveNetEvent,
        ) -> $crate::abi::RveStatus {
            // SAFETY: the host owns the instance and event for this callback.
            unsafe { $crate::__private::net_event(instance, host, event) }
        }
        unsafe extern "C" fn __rve_ui_event(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            event: $crate::abi::RveUiEvent,
        ) -> $crate::abi::RveStatus {
            // SAFETY: the host owns the instance and event for this callback.
            unsafe { $crate::__private::ui_event(instance, host, event) }
        }
        unsafe extern "C" fn __rve_destroy(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::destroy(instance, host) }
        }
        unsafe extern "C" fn __rve_enable(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::enable(instance, host) }
        }
        unsafe extern "C" fn __rve_disable(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped host pointer.
            unsafe { $crate::__private::disable(instance, host) }
        }
        unsafe extern "C" fn __rve_set_property(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            name: $crate::abi::RveStr,
            value: *const $crate::abi::RveValue,
            phase: u32,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped name and value pointers.
            unsafe { $crate::__private::set_property(instance, host, name, value, phase) }
        }
        unsafe extern "C" fn __rve_animation_marker(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            event: *const $crate::abi::RveAnimationMarker,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped event pointer.
            unsafe { $crate::__private::animation_marker(instance, host, event) }
        }
        unsafe extern "C" fn __rve_joint_break(
            instance: *mut ::std::ffi::c_void,
            host: *const $crate::abi::RveHost,
            event: *const $crate::abi::RveJointBreakEvent,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host ABI owns the instance and call-scoped event pointer.
            unsafe { $crate::__private::joint_break(instance, host, event) }
        }
        unsafe extern "C" fn __rve_drop_instance(
            instance: *mut ::std::ffi::c_void,
        ) -> $crate::abi::RveStatus {
            // SAFETY: host calls exactly once for a successfully created instance.
            unsafe { $crate::__private::drop_instance(instance) }
        }
        $crate::__private::descriptor(
            $name,
            __rve_create,
            __rve_start,
            __rve_update,
            __rve_fixed_update,
            __rve_late_update,
            __rve_timer,
            __rve_message,
            __rve_destroy,
            __rve_drop_instance,
            __rve_command,
            __rve_collision,
            __rve_net_event,
            __rve_ui_event,
            __rve_enable,
            __rve_disable,
            __rve_set_property,
            __rve_animation_marker,
            __rve_joint_break,
            __RVE_PARAMS,
        )
    }};
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod save_migration_tests;
