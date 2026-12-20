//! SDL3 adapter: non-blocking event polling, the open pad table, and rumble.

use crate::mapper::{GamepadMapper, GamepadSnapshot, GamepadTuning, SLOT_COUNT};
use crate::translate::{MapperEvent, axis_event, button_event};
use sdl3_sys::events::*;
use sdl3_sys::gamepad::*;
use sdl3_sys::hints::{
    SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, SDL_HINT_NO_SIGNAL_HANDLERS, SDL_SetHint,
};
use sdl3_sys::init::{SDL_INIT_GAMEPAD, SDL_InitSubSystem, SDL_QuitSubSystem};
use sdl3_sys::joystick::SDL_JoystickID;
use sdl3_sys::properties::SDL_GetBooleanProperty;
use std::ffi::CStr;
use std::ptr::NonNull;

/// Owns the SDL gamepad subsystem. Create it on the thread that polls it: the runtime and the
/// editor each keep one instance and call [`GamepadBackend::poll`] once per update.
pub struct GamepadBackend {
    sdl: Option<SdlPads>,
    mapper: GamepadMapper,
}

/// A device change or an input event read from SDL.
enum PadEvent {
    Added(usize),
    Removed(usize),
    Input(usize, MapperEvent),
}

/// The initialized SDL gamepad subsystem and the pads it opened, in connection order.
struct SdlPads {
    pads: Vec<(usize, NonNull<SDL_Gamepad>)>,
}

impl GamepadBackend {
    /// Starts the SDL gamepad subsystem. If that fails, logs a warning and runs with no gamepads:
    /// snapshots stay empty and rumble does nothing.
    pub fn new(tuning: GamepadTuning) -> Self {
        let mut backend = Self::without_devices(tuning);
        match SdlPads::init() {
            Ok(sdl) => backend.sdl = Some(sdl),
            Err(error) => log::warn!("gamepad input is unavailable: {error}"),
        }
        backend
    }

    /// Creates a backend without SDL, for tests and hosts that must not touch devices. Its
    /// snapshots stay empty and rumble does nothing.
    pub fn without_devices(tuning: GamepadTuning) -> Self {
        Self {
            sdl: None,
            mapper: GamepadMapper::new(tuning),
        }
    }

    /// Prepares the backend for a new Play session: discards queued input and pad state, applies
    /// `tuning`, and registers the pads that are already connected.
    pub fn begin_session(&mut self, tuning: GamepadTuning) {
        self.stop_rumble();
        self.discard_events();
        self.mapper = GamepadMapper::new(tuning);
        if let Some(sdl) = self.sdl.as_ref() {
            for (id, _) in &sdl.pads {
                self.mapper.handle(*id, MapperEvent::Connected);
            }
        }
    }

    /// Drops queued input without applying it. The editor calls it outside Play so the SDL queue
    /// does not grow; device changes still update the open pad table, so the next session
    /// registers the pads that are connected then.
    pub fn discard_events(&mut self) {
        if let Some(sdl) = self.sdl.as_mut() {
            while sdl.next_event().is_some() {}
        }
    }

    /// Ends a Play session: stops rumble and releases every pad. SDL stays initialized.
    pub fn end_session(&mut self) {
        self.stop_rumble();
        self.mapper.reset();
    }

    /// Drains pending SDL events without blocking.
    pub fn poll(&mut self) {
        let Some(sdl) = self.sdl.as_mut() else {
            return;
        };
        while let Some(event) = sdl.next_event() {
            match event {
                PadEvent::Added(id) => self.mapper.handle(id, MapperEvent::Connected),
                PadEvent::Removed(id) => self.mapper.handle(id, MapperEvent::Disconnected),
                PadEvent::Input(id, event) => self.mapper.handle(id, event),
            };
        }
    }

    /// Returns the processed state of every slot and clears the button latches.
    pub fn snapshot(&mut self) -> GamepadSnapshot {
        self.mapper.snapshot()
    }

    /// Plays rumble on slot `pad` (1..=4), or on every slot for `pad` 0. Values must already be
    /// normalized: intensities in [0, 1] and seconds in [0, 5]. Pads without rumble are skipped
    /// and logged at debug level. A new request replaces the previous one on the same slot, and
    /// a zero request stops it.
    pub fn rumble(&mut self, pad: u8, strong: f32, weak: f32, seconds: f32) {
        let duration_ms = (seconds * 1000.0).round() as u32;
        let (strong, weak) = if duration_ms == 0 {
            (0, 0)
        } else {
            (magnitude(strong), magnitude(weak))
        };
        let slots = if pad == 0 {
            0..SLOT_COUNT
        } else {
            let slot = usize::from(pad) - 1;
            slot..slot + 1
        };
        for slot in slots {
            let Some(gamepad) = self.gamepad_in_slot(slot) else {
                continue;
            };
            // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet.
            unsafe {
                if !has_capability(gamepad, SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN) {
                    log::debug!("gamepad in slot {} has no rumble", slot + 1);
                    continue;
                }
                if !SDL_RumbleGamepad(gamepad.as_ptr(), strong, weak, duration_ms) {
                    log::debug!("gamepad rumble failed: {}", sdl_error());
                }
            }
        }
    }

    /// Delivers one frame's rumble requests as `(pad, strong, weak, seconds)` in script order.
    /// Only the last request for each slot is played; pad 0 covers every slot.
    pub fn rumble_frame(&mut self, requests: impl IntoIterator<Item = (u8, f32, f32, f32)>) {
        for (index, request) in latest_per_slot(requests).into_iter().enumerate() {
            if let Some((strong, weak, seconds)) = request {
                self.rumble(index as u8 + 1, strong, weak, seconds);
            }
        }
    }

    /// Stops rumble on every open pad, for example on focus loss or when Play stops.
    pub fn stop_rumble(&mut self) {
        let Some(sdl) = self.sdl.as_ref() else {
            return;
        };
        for (_, gamepad) in &sdl.pads {
            // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet.
            unsafe { SDL_RumbleGamepad(gamepad.as_ptr(), 0, 0, 0) };
        }
    }

    fn gamepad_in_slot(&self, slot: usize) -> Option<NonNull<SDL_Gamepad>> {
        let id = self.mapper.id_for_slot(slot)?;
        let sdl = self.sdl.as_ref()?;
        sdl.pads
            .iter()
            .find_map(|(pad, gamepad)| (*pad == id).then_some(*gamepad))
    }
}

impl SdlPads {
    fn init() -> Result<Self, String> {
        // SAFETY: hints are plain C strings set before the subsystem starts; SDL copies them.
        unsafe {
            // SDL would otherwise turn Ctrl+C into its own quit event, which nobody reads here.
            SDL_SetHint(SDL_HINT_NO_SIGNAL_HANDLERS, c"1".as_ptr());
            // SDL has no window of its own here; focus gating is done by `PadGate`.
            SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
            if !SDL_InitSubSystem(SDL_INIT_GAMEPAD) {
                return Err(sdl_error());
            }
        }
        Ok(Self { pads: Vec::new() })
    }

    /// Reads SDL events until one concerns gamepads. Device events also update the pad table.
    fn next_event(&mut self) -> Option<PadEvent> {
        // SAFETY: `SDL_Event` is a plain C union; SDL fills it when it returns true, and each
        // branch reads the member that matches the event type.
        unsafe {
            let mut event: SDL_Event = std::mem::zeroed();
            while SDL_PollEvent(&mut event) {
                let kind = event.r#type;
                if kind == SDL_EVENT_GAMEPAD_ADDED.0 {
                    if let Some(id) = self.open(event.gdevice.which) {
                        return Some(PadEvent::Added(id));
                    }
                } else if kind == SDL_EVENT_GAMEPAD_REMOVED.0 {
                    if let Some(id) = self.close(event.gdevice.which) {
                        return Some(PadEvent::Removed(id));
                    }
                } else if kind == SDL_EVENT_GAMEPAD_BUTTON_DOWN.0
                    || kind == SDL_EVENT_GAMEPAD_BUTTON_UP.0
                {
                    let button = event.gbutton;
                    if let Some(input) = button_event(button.button, button.down) {
                        return Some(PadEvent::Input(button.which.0 as usize, input));
                    }
                } else if kind == SDL_EVENT_GAMEPAD_AXIS_MOTION.0 {
                    let axis = event.gaxis;
                    if let Some(input) = axis_event(axis.axis, axis.value) {
                        return Some(PadEvent::Input(axis.which.0 as usize, input));
                    }
                }
            }
        }
        None
    }

    /// Opens a newly added pad. A repeated add for an open pad keeps the existing handle.
    unsafe fn open(&mut self, which: SDL_JoystickID) -> Option<usize> {
        let id = which.0 as usize;
        if self.pads.iter().any(|(pad, _)| *pad == id) {
            return Some(id);
        }
        // SAFETY: `which` comes from an SDL add event; a failed open returns null.
        match NonNull::new(unsafe { SDL_OpenGamepad(which) }) {
            Some(gamepad) => {
                self.pads.push((id, gamepad));
                Some(id)
            }
            None => {
                log::warn!("gamepad {id} could not be opened: {}", sdl_error());
                None
            }
        }
    }

    unsafe fn close(&mut self, which: SDL_JoystickID) -> Option<usize> {
        let id = which.0 as usize;
        let index = self.pads.iter().position(|(pad, _)| *pad == id)?;
        let (_, gamepad) = self.pads.remove(index);
        // SAFETY: the handle was opened by `open` and is closed exactly once here.
        unsafe { SDL_CloseGamepad(gamepad.as_ptr()) };
        Some(id)
    }
}

impl Drop for SdlPads {
    fn drop(&mut self) {
        // SAFETY: every handle was opened by `open`; the subsystem was started by `init`.
        unsafe {
            for (_, gamepad) in self.pads.drain(..) {
                SDL_RumbleGamepad(gamepad.as_ptr(), 0, 0, 0);
                SDL_CloseGamepad(gamepad.as_ptr());
            }
            SDL_QuitSubSystem(SDL_INIT_GAMEPAD);
        }
    }
}

/// Reads one boolean capability property of an open pad.
unsafe fn has_capability(gamepad: NonNull<SDL_Gamepad>, name: *const std::ffi::c_char) -> bool {
    // SAFETY: the caller passes an open pad; property names are SDL's static strings.
    unsafe {
        let properties = SDL_GetGamepadProperties(gamepad.as_ptr());
        SDL_GetBooleanProperty(properties, name, false)
    }
}

fn sdl_error() -> String {
    // SAFETY: SDL_GetError always returns a valid, possibly empty, C string.
    unsafe { CStr::from_ptr(sdl3_sys::error::SDL_GetError()) }
        .to_string_lossy()
        .into_owned()
}

fn magnitude(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16
}

/// Keeps the last request for each slot, in order. Pad 0 sets every slot; a pad outside 0..=4 is
/// ignored. A zero request is kept, so its slot still stops the previous effect.
fn latest_per_slot(
    requests: impl IntoIterator<Item = (u8, f32, f32, f32)>,
) -> [Option<(f32, f32, f32)>; SLOT_COUNT] {
    let mut latest = [None; SLOT_COUNT];
    for (pad, strong, weak, seconds) in requests {
        let request = Some((strong, weak, seconds));
        match usize::from(pad) {
            0 => latest = [request; SLOT_COUNT],
            slot @ 1..=SLOT_COUNT => latest[slot - 1] = request,
            _ => {}
        }
    }
    latest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::PadSnapshot;
    use rve_sdk::GamepadButton;

    const SOUTH: u32 = 1 << GamepadButton::South as u32;

    #[test]
    fn later_pad_zero_request_replaces_every_earlier_slot_request() {
        let latest = latest_per_slot([(2, 1.0, 1.0, 1.0), (0, 0.5, 0.25, 0.5)]);
        assert_eq!(latest, [Some((0.5, 0.25, 0.5)); SLOT_COUNT]);
    }

    #[test]
    fn slot_request_after_pad_zero_overrides_only_its_slot() {
        let latest = latest_per_slot([(0, 0.5, 0.5, 1.0), (3, 1.0, 0.0, 2.0)]);
        assert_eq!(
            latest,
            [
                Some((0.5, 0.5, 1.0)),
                Some((0.5, 0.5, 1.0)),
                Some((1.0, 0.0, 2.0)),
                Some((0.5, 0.5, 1.0)),
            ]
        );
    }

    #[test]
    fn zero_request_is_kept_so_its_slot_stops_the_previous_effect() {
        let latest = latest_per_slot([(1, 1.0, 1.0, 1.0), (1, 0.0, 0.0, 0.0)]);
        assert_eq!(latest[0], Some((0.0, 0.0, 0.0)));
    }

    #[test]
    fn pads_outside_the_slot_range_are_ignored() {
        assert_eq!(latest_per_slot([(5, 1.0, 1.0, 1.0)]), [None; SLOT_COUNT]);
    }

    #[test]
    fn rumble_magnitudes_clamp_to_the_u16_range() {
        assert_eq!(magnitude(-1.0), 0);
        assert_eq!(magnitude(0.5), 32768);
        assert_eq!(magnitude(2.0), u16::MAX);
    }

    #[test]
    fn discarding_idle_events_without_devices_leaves_the_next_session_clean() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        backend.discard_events();
        backend.begin_session(GamepadTuning::default());
        assert_eq!(backend.snapshot(), [PadSnapshot::default(); SLOT_COUNT]);
    }

    #[test]
    fn ending_a_session_releases_pads_and_a_new_session_starts_clean() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        backend.mapper.handle(7, MapperEvent::Connected);
        backend.mapper.handle(
            7,
            MapperEvent::Button {
                button: GamepadButton::South,
                pressed: true,
            },
        );
        assert_eq!(backend.snapshot()[0].buttons, SOUTH);

        backend.end_session();
        assert_eq!(backend.snapshot(), [PadSnapshot::default(); SLOT_COUNT]);

        backend.mapper.handle(7, MapperEvent::Connected);
        backend.begin_session(GamepadTuning::default());
        assert!(backend.snapshot().iter().all(|pad| !pad.connected));
    }
}
