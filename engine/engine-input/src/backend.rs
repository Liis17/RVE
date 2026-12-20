//! SDL3 adapter: non-blocking event polling, the open pad table, rumble, and the pad outputs
//! (light, player lights and trigger effects) with their per-slot cache.

use crate::effects::{
    DUALSENSE_EFFECT_SIZE, default_slot_lights, dualsense_player_lights_packet,
    dualsense_trigger_packet,
};
use crate::mapper::{GamepadMapper, GamepadSnapshot, GamepadTuning, SLOT_COUNT};
use crate::preset::{PadPreset, PlayState, PresetFrame, play_state};
use crate::translate::{MapperEvent, axis_event, button_event, touch_event};
use rve_sdk::abi::{
    RVE_PAD_CAP_ADAPTIVE_TRIGGERS, RVE_PAD_CAP_LIGHT, RVE_PAD_CAP_PLAYER_LIGHTS,
    RVE_PAD_CAP_RUMBLE, RVE_PAD_CAP_TOUCHPAD, RVE_PAD_CAP_TRIGGER_RUMBLE,
};
use rve_sdk::{GamepadKind, GamepadTrigger, GamepadTriggerEffect};
use sdl3_sys::events::*;
use sdl3_sys::gamepad::*;
use sdl3_sys::hints::{
    SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, SDL_HINT_NO_SIGNAL_HANDLERS, SDL_SetHint,
};
use sdl3_sys::init::{SDL_INIT_GAMEPAD, SDL_InitSubSystem, SDL_QuitSubSystem};
use sdl3_sys::joystick::SDL_JoystickID;
use sdl3_sys::properties::SDL_GetBooleanProperty;
use std::ffi::{CStr, CString};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long one preset motor write lasts. Writes repeat every [`PRESET_MOTOR_REFRESH`], so the
/// motors stop by themselves soon after polling stops.
const PRESET_MOTOR_MS: u32 = 250;
const PRESET_MOTOR_REFRESH: Duration = Duration::from_millis(100);

/// Owns the SDL gamepad subsystem. Create it on the thread that polls it: the runtime and the
/// editor each keep one instance and call [`GamepadBackend::poll`] once per update.
pub struct GamepadBackend {
    steam: Option<crate::steam::Steam>,
    capture: Option<crate::capture::Capture>,
    sdl: Option<SdlPads>,
    mapper: GamepadMapper,
    /// Outputs scripts set, by slot. They outlive focus loss and reach a pad that connects later.
    outputs: [PadOutput; SLOT_COUNT],
    /// Whether outputs reach the pads; `false` while the window has no focus.
    output_active: bool,
    /// Preset played on each slot. Its frame overlays the script outputs while it plays.
    plays: [Option<PresetPlay>; SLOT_COUNT],
    /// Only the currently registered mapping for each joystick GUID.
    mappings: Vec<String>,
    /// Output last written to each slot's pad; `None` forces a full write. Only changed fields
    /// are sent again: a repeated DualSense effect packet can restart a trigger effect.
    written: [Option<PadOutput>; SLOT_COUNT],
}

/// One play of a pad preset on one slot.
struct PresetPlay {
    preset: Arc<PadPreset>,
    started: Instant,
    delay: f32,
    repeats: u32,
    /// Frame written last, to skip unchanged writes; `None` before the first frame.
    frame: Option<PresetFrame>,
    /// When motor values were written last.
    motors_sent: Option<Instant>,
}

/// Kind and capability bits of the pad in one slot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PadInfo {
    /// Never [`GamepadKind::None`] for an open pad.
    pub kind: GamepadKind,
    /// `RVE_PAD_CAP_*` bits.
    pub caps: u32,
}

/// Outputs of one slot. `None` keeps SDL's default for the slot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PadOutput {
    light: Option<[u8; 3]>,
    player_lights: Option<u8>,
    /// Left and right trigger effects.
    triggers: [GamepadTriggerEffect; 2],
    last_zones: [Option<u8>; 2],
}

/// A device change or an input event read from SDL.
enum PadEvent {
    Added(usize),
    Removed(usize),
    Input(usize, MapperEvent),
}

/// The initialized SDL gamepad subsystem and the pads it opened, in connection order.
struct SdlPads {
    pads: Vec<OpenPad>,
}

struct OpenPad {
    id: usize,
    gamepad: NonNull<SDL_Gamepad>,
    info: PadInfo,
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
            steam: None,
            capture: None,
            sdl: None,
            mapper: GamepadMapper::new(tuning),
            outputs: [PadOutput::default(); SLOT_COUNT],
            output_active: true,
            plays: [const { None }; SLOT_COUNT],
            mappings: Vec::new(),
            written: [None; SLOT_COUNT],
        }
    }

    /// Opt in for this session. SDL remains available if Steam is absent.
    pub fn start_steam(&mut self, app_id: Option<u32>) {
        self.steam = None;
        if let Some(id) = app_id
            && self.sdl.is_some()
        {
            match crate::steam::Steam::open(id) {
                Ok(steam) => self.steam = Some(steam),
                Err(e) => log::warn!("Steam Input disabled: {e}"),
            }
        }
    }

    fn refresh_steam(&mut self, slot: usize) -> bool {
        let Some(steam) = &self.steam else {
            return false;
        };
        let handle = self.pad_in_slot(slot).map_or(0, |p| {
            // SAFETY: SDL owns this open gamepad until removal.
            unsafe { SDL_GetGamepadSteamHandle(p.gamepad.as_ptr()) }
        });
        if steam.handle(slot) == handle {
            return false;
        }
        self.steam.as_mut().unwrap().bind(slot, handle);
        self.written[slot] = None;
        true
    }

    pub fn joysticks(&self) -> Vec<crate::JoystickInfo> {
        if self.sdl.is_some() {
            crate::capture::devices()
        } else {
            vec![]
        }
    }

    pub fn listen_for_control(&mut self, id: u32) -> Result<(), String> {
        self.capture = self
            .sdl
            .as_ref()
            .and_then(|_| crate::capture::Capture::open(id));
        self.capture
            .as_ref()
            .map(|_| ())
            .ok_or_else(|| "Cannot open joystick".into())
    }

    pub fn captured_control(&mut self, target: &str) -> Result<Option<String>, String> {
        let Some(capture) = self.capture.as_mut() else {
            return Ok(None);
        };
        let result = capture.read(
            matches!(
                target,
                "leftx" | "lefty" | "rightx" | "righty" | "lefttrigger" | "righttrigger"
            ),
            target.ends_with("trigger"),
        );
        if !matches!(result, Ok(None)) {
            self.capture = None;
        }
        result
    }
    pub fn cancel_capture(&mut self) {
        self.capture = None;
    }

    /// Prepares the backend for a new Play session: discards queued input and pad state, applies
    /// `tuning`, and registers the pads that are already connected.
    pub fn begin_session(&mut self, tuning: GamepadTuning) {
        self.cancel_capture();
        self.stop_rumble();
        self.steam = None;
        self.discard_events();
        self.mapper = GamepadMapper::new(tuning);
        self.outputs = [PadOutput::default(); SLOT_COUNT];
        self.plays = [const { None }; SLOT_COUNT];
        self.written = [None; SLOT_COUNT];
        self.output_active = true;
        let ids: Vec<usize> = self
            .sdl
            .as_ref()
            .map(|sdl| sdl.pads.iter().map(|pad| pad.id).collect())
            .unwrap_or_default();
        for id in ids {
            if let Some(slot) = self.mapper.handle(id, MapperEvent::Connected) {
                self.attach(slot);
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
        self.cancel_capture();
        self.stop_rumble();
        self.steam = None;
        self.outputs = [PadOutput::default(); SLOT_COUNT];
        self.plays = [const { None }; SLOT_COUNT];
        for slot in 0..SLOT_COUNT {
            self.write_outputs(slot);
        }
        self.mapper.reset();
        self.written = [None; SLOT_COUNT];
    }

    /// Drains pending SDL events without blocking and advances preset plays.
    pub fn poll(&mut self) {
        if let Some(steam) = &mut self.steam {
            steam.poll(Instant::now());
        }
        let Some(sdl) = self.sdl.as_mut() else {
            self.advance_presets(Instant::now());
            return;
        };
        let mut attached = Vec::new();
        while let Some(event) = sdl.next_event() {
            match event {
                PadEvent::Added(id) => {
                    attached.extend(self.mapper.handle(id, MapperEvent::Connected));
                }
                PadEvent::Removed(id) => {
                    self.mapper.handle(id, MapperEvent::Disconnected);
                }
                PadEvent::Input(id, event) => {
                    self.mapper.handle(id, event);
                }
            }
        }
        // A swap must release both old handles before either slot sends its new outputs.
        let changed: [bool; SLOT_COUNT] = std::array::from_fn(|slot| self.refresh_steam(slot));
        for (slot, rebound) in changed.into_iter().enumerate() {
            if attached.contains(&slot) || rebound {
                self.attach(slot);
            }
        }
        self.advance_presets(Instant::now());
    }

    /// Returns the kind and capabilities of the pad in slot `pad` (1..=4), or `None` when the
    /// slot is empty.
    pub fn pad_info(&self, pad: u8) -> Option<PadInfo> {
        let slot = usize::from(pad).checked_sub(1)?;
        if slot >= SLOT_COUNT {
            return None;
        }
        if let Some(steam) = &self.steam
            && steam.handle(slot) != 0
        {
            return Some(steam.info(steam.handle(slot)));
        }
        self.pad_in_slot(slot).map(|pad| pad.info)
    }

    /// Sets the light colour of slot `pad` (0 for every slot); `None` restores the slot default.
    pub fn set_light(&mut self, pad: u8, color: Option<[u8; 3]>) {
        self.update_outputs(pad, |output| output.light = color);
    }

    /// Lights the player lights in `mask` (bits 0..=4, left to right) on slot `pad` (0 for every
    /// slot); `None` restores the slot default.
    pub fn set_player_lights(&mut self, pad: u8, mask: Option<u8>) {
        self.update_outputs(pad, |output| output.player_lights = mask);
    }

    /// Sets an adaptive trigger effect on slot `pad` (0 for every slot).
    pub fn set_trigger_effect(
        &mut self,
        pad: u8,
        trigger: GamepadTrigger,
        effect: GamepadTriggerEffect,
    ) {
        let index = trigger_index(trigger);
        self.update_outputs(pad, |output| output.triggers[index] = effect);
    }

    /// Plays trigger motors on slot `pad` (0 for every slot) with normalized intensities and
    /// seconds, like [`GamepadBackend::rumble`]. Pads without trigger motors are skipped.
    pub fn rumble_triggers(&mut self, pad: u8, left: f32, right: f32, seconds: f32) {
        if !self.output_active {
            return;
        }
        let (left, right, duration_ms) = rumble_values(left, right, seconds);
        for slot in slots(pad) {
            if let Some(steam) = &mut self.steam
                && steam.handle(slot) != 0
            {
                steam.rumble(slot, steam.handle(slot), true, [left, right], duration_ms);
                continue;
            }
            let Some(pad) = self.pad_in_slot(slot) else {
                continue;
            };
            if pad.info.caps & RVE_PAD_CAP_TRIGGER_RUMBLE == 0 {
                log::debug!("gamepad in slot {} has no trigger motors", slot + 1);
                continue;
            }
            // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet.
            if !unsafe { SDL_RumbleGamepadTriggers(pad.gamepad.as_ptr(), left, right, duration_ms) }
            {
                log::debug!("gamepad trigger rumble failed: {}", sdl_error());
            }
        }
    }

    /// Replace the steady lights and adaptive triggers without restarting effects or motors.
    pub fn preview_outputs(&mut self, pad: u8, frame: PresetFrame) {
        self.update_outputs(pad, |output| {
            *output = PadOutput {
                light: frame.light,
                player_lights: frame.player_lights,
                triggers: frame.triggers.map(Option::unwrap_or_default),
                last_zones: frame.last_zones,
            }
        });
    }

    /// Starts `preset` on slot `pad` (0 for every slot) after `delay` seconds, `repeats` times in
    /// a row (at least once). It replaces a preset already playing there. While it plays, every
    /// output the preset has a track for overrides the script output; after any final-frame hold, the motors
    /// stop and the script outputs come back. A custom device's mapping is given to SDL first.
    pub fn play_preset(&mut self, pad: u8, preset: Arc<PadPreset>, delay: f32, repeats: u32) {
        self.prepare_preset_mapping(&preset);
        self.play_preset_at(pad, preset, delay, repeats, Instant::now());
    }

    /// Register a custom mapping once, including before a live preview without playback.
    pub fn prepare_preset_mapping(&mut self, preset: &PadPreset) {
        if let Some(custom) = &preset.custom
            && !self.mappings.contains(&custom.mapping)
            && let Err(error) = self.add_mapping(&custom.mapping)
        {
            log::warn!("mapping of gamepad {:?} was rejected: {error}", custom.name);
        }
    }

    /// Stops the preset playing on slot `pad` (0 for every slot), like a play that ended.
    pub fn stop_preset(&mut self, pad: u8) {
        for slot in slots(pad) {
            self.finish_preset(slot);
        }
    }

    /// Whether a preset is playing or waiting for its start on slot `pad` (1..=4).
    pub fn preset_playing(&self, pad: u8) -> bool {
        usize::from(pad)
            .checked_sub(1)
            .and_then(|slot| self.plays.get(slot))
            .is_some_and(Option::is_some)
    }

    /// Adds or replaces an SDL gamepad mapping (`GUID,name,bindings`), for example the mapping
    /// of a custom device from a pad preset. Pads that are already open use it after they
    /// reconnect.
    pub fn add_mapping(&mut self, mapping: &str) -> Result<(), String> {
        if self.sdl.is_some() {
            let text = CString::new(mapping).map_err(|_| "mapping contains a NUL byte")?;
            // SAFETY: the subsystem is running and text is a valid C string SDL copies.
            if unsafe { SDL_AddGamepadMapping(text.as_ptr()) } < 0 {
                return Err(sdl_error());
            }
        }
        let guid = mapping.split(',').next().unwrap_or_default();
        self.mappings.retain(|old| {
            !old.split(',')
                .next()
                .unwrap_or_default()
                .eq_ignore_ascii_case(guid)
        });
        self.mappings.push(mapping.to_owned());
        Ok(())
    }

    fn play_preset_at(
        &mut self,
        pad: u8,
        preset: Arc<PadPreset>,
        delay: f32,
        repeats: u32,
        now: Instant,
    ) {
        for slot in slots(pad) {
            self.finish_preset(slot);
            self.plays[slot] = Some(PresetPlay {
                preset: Arc::clone(&preset),
                started: now,
                delay: delay.max(0.0),
                repeats: repeats.max(1),
                frame: None,
                motors_sent: None,
            });
        }
        self.advance_presets(now);
    }

    /// Writes the current frame of every playing preset and ends the plays that are over.
    fn advance_presets(&mut self, now: Instant) {
        for slot in 0..SLOT_COUNT {
            let Some(play) = self.plays[slot].as_mut() else {
                continue;
            };
            let elapsed = now.saturating_duration_since(play.started).as_secs_f32();
            let time = match play_state(elapsed, play.delay, play.preset.length, play.repeats) {
                PlayState::Waiting => continue,
                PlayState::Finished if play.preset.keep_active => play.preset.length,
                PlayState::Finished => {
                    self.finish_preset(slot);
                    continue;
                }
                PlayState::Playing(time) => time,
            };
            let frame = play.preset.sample(time);
            let changed = play.frame != Some(frame);
            let motors_due = play
                .motors_sent
                .is_none_or(|sent| now.saturating_duration_since(sent) >= PRESET_MOTOR_REFRESH);
            let motors_changed = play.frame.is_none_or(|old| {
                old.motors != frame.motors || old.trigger_motors != frame.trigger_motors
            });
            let send_motors = (motors_changed || motors_due)
                && (frame.motors.is_some() || frame.trigger_motors.is_some());
            play.frame = Some(frame);
            if send_motors {
                play.motors_sent = Some(now);
            }
            if !self.output_active {
                continue;
            }
            if changed {
                self.write_outputs(slot);
            }
            if send_motors {
                self.write_preset_motors(slot, frame);
            }
        }
    }

    /// Ends the play on `slot`: stops the motors it drove and writes the script outputs back.
    fn finish_preset(&mut self, slot: usize) {
        let Some(play) = self.plays[slot].take() else {
            return;
        };
        if !self.output_active {
            return;
        }
        if let Some(frame) = play.frame {
            let stop = PresetFrame {
                motors: frame.motors.map(|_| (0.0, 0.0)),
                trigger_motors: frame.trigger_motors.map(|_| (0.0, 0.0)),
                ..PresetFrame::default()
            };
            self.write_preset_motors(slot, stop);
        }
        self.write_outputs(slot);
    }

    fn write_preset_motors(&mut self, slot: usize, frame: PresetFrame) {
        let pad = slot as u8 + 1;
        let seconds = PRESET_MOTOR_MS as f32 / 1000.0;
        if let Some((strong, weak)) = frame.motors {
            let seconds = if strong > 0.0 || weak > 0.0 {
                seconds
            } else {
                0.0
            };
            self.rumble(pad, strong, weak, seconds);
        }
        if let Some((left, right)) = frame.trigger_motors {
            let seconds = if left > 0.0 || right > 0.0 {
                seconds
            } else {
                0.0
            };
            self.rumble_triggers(pad, left, right, seconds);
        }
    }

    /// Script outputs of `slot` with the frame of its playing preset on top.
    fn effective_output(&self, slot: usize) -> PadOutput {
        let mut output = self.outputs[slot];
        if let Some(frame) = self.plays[slot].as_ref().and_then(|play| play.frame) {
            if frame.light.is_some() {
                output.light = frame.light;
            }
            if frame.player_lights.is_some() {
                output.player_lights = frame.player_lights;
            }
            for (index, preset) in frame.triggers.into_iter().enumerate() {
                if let Some(effect) = preset {
                    output.triggers[index] = effect;
                    output.last_zones[index] = frame.last_zones[index];
                }
            }
        }
        output
    }

    /// Lets outputs reach the pads or holds them back, for example while the window has no
    /// focus. Holding back stops rumble and restores the slot defaults on the pads; letting them
    /// through again writes the cached outputs back. Repeating the current state does nothing.
    pub fn set_output_active(&mut self, active: bool) {
        if self.output_active == active {
            return;
        }
        if !active {
            self.stop_rumble();
        }
        self.output_active = active;
        for slot in 0..SLOT_COUNT {
            if active {
                self.write_outputs(slot);
            } else {
                self.write_defaults(slot);
            }
        }
    }

    /// Returns the processed state of every slot, with each pad's kind and capabilities, and
    /// clears the button latches.
    pub fn snapshot(&mut self) -> GamepadSnapshot {
        let mut snapshot = self.mapper.snapshot();
        for (slot, pad) in snapshot.iter_mut().enumerate() {
            if let Some(info) = self.pad_info(slot as u8 + 1) {
                pad.kind = info.kind;
                pad.caps = info.caps;
            }
        }
        snapshot
    }

    /// Plays rumble on slot `pad` (1..=4), or on every slot for `pad` 0. Values must already be
    /// normalized: intensities in [0, 1] and seconds in [0, 5]. Pads without rumble are skipped
    /// and logged at debug level; nothing plays while outputs are held back. A new request
    /// replaces the previous one on the same slot, and a zero request stops it.
    pub fn rumble(&mut self, pad: u8, strong: f32, weak: f32, seconds: f32) {
        if !self.output_active {
            return;
        }
        let (strong, weak, duration_ms) = rumble_values(strong, weak, seconds);
        for slot in slots(pad) {
            if let Some(steam) = &mut self.steam
                && steam.handle(slot) != 0
            {
                steam.rumble(slot, steam.handle(slot), false, [strong, weak], duration_ms);
                continue;
            }
            let Some(pad) = self.pad_in_slot(slot) else {
                continue;
            };
            if pad.info.caps & RVE_PAD_CAP_RUMBLE == 0 {
                log::debug!("gamepad in slot {} has no rumble", slot + 1);
                continue;
            }
            // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet.
            if !unsafe { SDL_RumbleGamepad(pad.gamepad.as_ptr(), strong, weak, duration_ms) } {
                log::debug!("gamepad rumble failed: {}", sdl_error());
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
        if let Some(steam) = &mut self.steam {
            steam.stop();
        }
        let Some(sdl) = self.sdl.as_ref() else {
            return;
        };
        for pad in &sdl.pads {
            // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet.
            unsafe {
                SDL_RumbleGamepad(pad.gamepad.as_ptr(), 0, 0, 0);
                if pad.info.caps & RVE_PAD_CAP_TRIGGER_RUMBLE != 0 {
                    SDL_RumbleGamepadTriggers(pad.gamepad.as_ptr(), 0, 0, 0);
                }
            }
        }
    }

    fn pad_in_slot(&self, slot: usize) -> Option<&OpenPad> {
        let id = self.mapper.id_for_slot(slot)?;
        self.sdl.as_ref()?.pads.iter().find(|pad| pad.id == id)
    }

    /// Prepares a pad that just took `slot`: SDL shows the slot number on its lights, then the
    /// cached outputs of the slot are written.
    fn attach(&mut self, slot: usize) {
        self.written[slot] = None;
        if let Some(pad) = self.pad_in_slot(slot) {
            // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet.
            unsafe { SDL_SetGamepadPlayerIndex(pad.gamepad.as_ptr(), slot as i32) };
        }
        if self.output_active {
            self.write_outputs(slot);
        } else {
            self.write_defaults(slot);
        }
    }

    fn update_outputs(&mut self, pad: u8, change: impl Fn(&mut PadOutput)) {
        for slot in slots(pad) {
            let before = self.effective_output(slot);
            change(&mut self.outputs[slot]);
            if self.output_active && self.effective_output(slot) != before {
                self.write_outputs(slot);
            }
        }
    }

    fn write_outputs(&mut self, slot: usize) {
        self.write(slot, self.effective_output(slot));
    }

    fn write_defaults(&mut self, slot: usize) {
        self.write(slot, PadOutput::default());
    }

    /// Writes the fields of `output` that differ from the last write to the pad in `slot`,
    /// skipping what the pad cannot do.
    fn write(&mut self, slot: usize, output: PadOutput) {
        let Some(pad) = self.pad_in_slot(slot) else {
            return;
        };
        let changes = OutputChanges::between(self.written[slot], output);
        if let Some(steam) = &self.steam
            && steam.handle(slot) != 0
        {
            let handle = steam.handle(slot);
            if steam.info(handle).kind == GamepadKind::DualSense {
                if changes.light {
                    steam.light(handle, output.light);
                }
                if changes.triggers.contains(&true) {
                    steam.triggers(handle, output.triggers, output.last_zones, changes.triggers);
                }
            }
            self.written[slot] = Some(output);
            return;
        }
        let (default_color, default_lights) = default_slot_lights(slot);
        let gamepad = pad.gamepad.as_ptr();
        let (kind, caps) = (pad.info.kind, pad.info.caps);
        // SAFETY: the pointer belongs to a pad that SDL opened and has not closed yet; effect
        // packets are plain byte arrays of the size SDL's PS5 driver expects.
        unsafe {
            if changes.light && caps & RVE_PAD_CAP_LIGHT != 0 {
                let [red, green, blue] = output.light.unwrap_or(default_color);
                SDL_SetGamepadLED(gamepad, red, green, blue);
            }
            if kind == GamepadKind::DualSense {
                let send = |packet: [u8; DUALSENSE_EFFECT_SIZE]| {
                    if !SDL_SendGamepadEffect(gamepad, packet.as_ptr().cast(), packet.len() as i32)
                    {
                        log::debug!("gamepad effect failed: {}", sdl_error());
                    }
                };
                if changes.player_lights && caps & RVE_PAD_CAP_PLAYER_LIGHTS != 0 {
                    let mask = output.player_lights.unwrap_or(default_lights);
                    send(dualsense_player_lights_packet(mask));
                }
                if caps & RVE_PAD_CAP_ADAPTIVE_TRIGGERS != 0 {
                    for (index, trigger) in [GamepadTrigger::Left, GamepadTrigger::Right]
                        .into_iter()
                        .enumerate()
                    {
                        if changes.triggers[index] {
                            send(dualsense_trigger_packet(
                                trigger,
                                output.triggers[index],
                                output.last_zones[index],
                            ));
                        }
                    }
                }
            }
        }
        self.written[slot] = Some(output);
    }
}

/// Fields of a slot output that must be sent again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct OutputChanges {
    light: bool,
    player_lights: bool,
    triggers: [bool; 2],
}

impl OutputChanges {
    /// Everything changes after `None` (nothing written yet).
    fn between(previous: Option<PadOutput>, next: PadOutput) -> Self {
        match previous {
            None => Self {
                light: true,
                player_lights: true,
                triggers: [true; 2],
            },
            Some(previous) => Self {
                light: previous.light != next.light,
                player_lights: previous.player_lights != next.player_lights,
                triggers: [
                    previous.triggers[0] != next.triggers[0]
                        || previous.last_zones[0] != next.last_zones[0],
                    previous.triggers[1] != next.triggers[1]
                        || previous.last_zones[1] != next.last_zones[1],
                ],
            },
        }
    }
}

fn trigger_index(trigger: GamepadTrigger) -> usize {
    match trigger {
        GamepadTrigger::Left => 0,
        GamepadTrigger::Right => 1,
    }
}

/// Slots addressed by `pad`: every slot for 0, one slot for 1..=4, none otherwise.
fn slots(pad: u8) -> std::ops::Range<usize> {
    match usize::from(pad) {
        0 => 0..SLOT_COUNT,
        pad @ 1..=SLOT_COUNT => pad - 1..pad,
        _ => 0..0,
    }
}

/// Converts normalized intensities and seconds to SDL magnitudes and milliseconds. A zero
/// duration stops the motors.
fn rumble_values(first: f32, second: f32, seconds: f32) -> (u16, u16, u32) {
    let duration_ms = (seconds.max(0.0) * 1000.0).round() as u32;
    if duration_ms == 0 {
        return (0, 0, 0);
    }
    (magnitude(first), magnitude(second), duration_ms)
}

/// Pad family from SDL's real pad type and USB ids.
fn pad_kind(real_type: SDL_GamepadType, vendor: u16, product: u16) -> GamepadKind {
    const VALVE: u16 = 0x28DE;
    const STEAM_DECK: u16 = 0x1205;
    match real_type {
        SDL_GAMEPAD_TYPE_PS5 => GamepadKind::DualSense,
        SDL_GAMEPAD_TYPE_XBOXONE | SDL_GAMEPAD_TYPE_XBOX360 => GamepadKind::Xbox,
        _ if vendor == VALVE && product == STEAM_DECK => GamepadKind::SteamDeck,
        _ => GamepadKind::Generic,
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
                } else if kind == SDL_EVENT_GAMEPAD_TOUCHPAD_DOWN.0
                    || kind == SDL_EVENT_GAMEPAD_TOUCHPAD_MOTION.0
                    || kind == SDL_EVENT_GAMEPAD_TOUCHPAD_UP.0
                {
                    let touch = event.gtouchpad;
                    let down = kind != SDL_EVENT_GAMEPAD_TOUCHPAD_UP.0;
                    if let Some(input) =
                        touch_event(touch.touchpad, touch.finger, down, touch.x, touch.y)
                    {
                        return Some(PadEvent::Input(touch.which.0 as usize, input));
                    }
                }
            }
        }
        None
    }

    /// Opens a newly added pad. A repeated add for an open pad keeps the existing handle.
    unsafe fn open(&mut self, which: SDL_JoystickID) -> Option<usize> {
        let id = which.0 as usize;
        if self.pads.iter().any(|pad| pad.id == id) {
            return Some(id);
        }
        // SAFETY: `which` comes from an SDL add event; a failed open returns null.
        match NonNull::new(unsafe { SDL_OpenGamepad(which) }) {
            Some(gamepad) => {
                // SAFETY: the pad was just opened.
                let info = unsafe { pad_info(gamepad) };
                self.pads.push(OpenPad { id, gamepad, info });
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
        let index = self.pads.iter().position(|pad| pad.id == id)?;
        let pad = self.pads.remove(index);
        // SAFETY: the handle was opened by `open` and is closed exactly once here.
        unsafe { SDL_CloseGamepad(pad.gamepad.as_ptr()) };
        Some(id)
    }
}

impl Drop for SdlPads {
    fn drop(&mut self) {
        // SAFETY: every handle was opened by `open`; the subsystem was started by `init`.
        unsafe {
            for pad in self.pads.drain(..) {
                SDL_RumbleGamepad(pad.gamepad.as_ptr(), 0, 0, 0);
                SDL_CloseGamepad(pad.gamepad.as_ptr());
            }
            SDL_QuitSubSystem(SDL_INIT_GAMEPAD);
        }
    }
}

/// Reads the kind and capabilities of an open pad.
unsafe fn pad_info(gamepad: NonNull<SDL_Gamepad>) -> PadInfo {
    let gamepad = gamepad.as_ptr();
    // SAFETY: the caller passes an open pad; property names are SDL's static strings.
    unsafe {
        let kind = pad_kind(
            SDL_GetRealGamepadType(gamepad),
            SDL_GetGamepadVendor(gamepad),
            SDL_GetGamepadProduct(gamepad),
        );
        let properties = SDL_GetGamepadProperties(gamepad);
        let flag = |name, bit| {
            if SDL_GetBooleanProperty(properties, name, false) {
                bit
            } else {
                0
            }
        };
        let mut bits = flag(SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN, RVE_PAD_CAP_RUMBLE)
            | flag(
                SDL_PROP_GAMEPAD_CAP_TRIGGER_RUMBLE_BOOLEAN,
                RVE_PAD_CAP_TRIGGER_RUMBLE,
            )
            | flag(SDL_PROP_GAMEPAD_CAP_RGB_LED_BOOLEAN, RVE_PAD_CAP_LIGHT)
            | flag(
                SDL_PROP_GAMEPAD_CAP_PLAYER_LED_BOOLEAN,
                RVE_PAD_CAP_PLAYER_LIGHTS,
            );
        // SDL drives DualSense effects only in its enhanced mode, the same mode its light and
        // player light capabilities report.
        if kind == GamepadKind::DualSense
            && bits & (RVE_PAD_CAP_LIGHT | RVE_PAD_CAP_PLAYER_LIGHTS) != 0
        {
            bits |= RVE_PAD_CAP_ADAPTIVE_TRIGGERS;
        }
        if SDL_GetNumGamepadTouchpads(gamepad) > 0 {
            bits |= RVE_PAD_CAP_TOUCHPAD;
        }
        PadInfo { kind, caps: bits }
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
    fn pad_kind_comes_from_the_real_type_and_the_steam_deck_ids() {
        assert_eq!(
            pad_kind(SDL_GAMEPAD_TYPE_PS5, 0x054C, 0x0CE6),
            GamepadKind::DualSense
        );
        assert_eq!(
            pad_kind(SDL_GAMEPAD_TYPE_XBOXONE, 0x045E, 0x0B12),
            GamepadKind::Xbox
        );
        assert_eq!(
            pad_kind(SDL_GAMEPAD_TYPE_STANDARD, 0x28DE, 0x1205),
            GamepadKind::SteamDeck
        );
        assert_eq!(
            pad_kind(SDL_GAMEPAD_TYPE_STANDARD, 0x28DE, 0x1102),
            GamepadKind::Generic
        );
    }

    #[test]
    fn slot_ranges_cover_every_slot_one_slot_or_none() {
        assert_eq!(slots(0), 0..SLOT_COUNT);
        assert_eq!(slots(3), 2..3);
        assert_eq!(slots(5), 0..0);
    }

    #[test]
    fn zero_duration_stops_the_motors_whatever_the_intensities() {
        assert_eq!(rumble_values(1.0, 1.0, 0.0), (0, 0, 0));
        assert_eq!(rumble_values(1.0, 0.0, 0.25), (u16::MAX, 0, 250));
    }

    #[test]
    fn outputs_are_cached_per_slot_and_reset_by_a_new_session() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        backend.set_light(2, Some([1, 2, 3]));
        backend.set_trigger_effect(0, GamepadTrigger::Right, GamepadTriggerEffect::Off);
        backend.set_player_lights(0, Some(0b10101));
        assert_eq!(backend.outputs[1].light, Some([1, 2, 3]));
        assert_eq!(backend.outputs[0].light, None);
        assert!(
            backend
                .outputs
                .iter()
                .all(|out| out.player_lights == Some(0b10101))
        );

        backend.set_output_active(false);
        backend.set_light(1, Some([9, 9, 9]));
        assert_eq!(backend.outputs[0].light, Some([9, 9, 9]));
        assert_eq!(backend.pad_info(1), None);

        backend.begin_session(GamepadTuning::default());
        assert_eq!(backend.outputs, [PadOutput::default(); SLOT_COUNT]);
        assert!(backend.output_active);
    }

    fn light_preset(length: f32) -> Arc<PadPreset> {
        use crate::preset::{CurveKey, Interpolation, PresetChannel, PresetTrack};
        let mut preset = PadPreset::new(
            "0123456789abcdef0123456789abcdef".to_owned(),
            "Pulse".to_owned(),
            GamepadKind::DualSense,
        );
        preset.length = length;
        preset.tracks.push(PresetTrack {
            channel: PresetChannel::LightRed,
            keys: vec![CurveKey {
                time: 0.0,
                value: 1.0,
                curve: Interpolation::Linear,
            }],
        });
        Arc::new(preset)
    }

    #[test]
    fn held_frame_uses_exact_end_until_stop_and_restores_script_light() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        backend.set_light(1, Some([0, 0, 42]));
        let mut preset = light_preset(1.0);
        let p = Arc::make_mut(&mut preset);
        p.keep_active = true;
        p.tracks[0].keys[0].value = 0.0;
        p.tracks[0].keys.push(crate::CurveKey {
            time: 1.0,
            value: 1.0,
            curve: crate::Interpolation::Linear,
        });
        let start = Instant::now();
        backend.play_preset_at(1, preset, 0.5, 2, start);
        backend.advance_presets(start + Duration::from_millis(1500));
        assert_eq!(backend.effective_output(0).light, Some([0, 0, 0]));
        backend.advance_presets(start + Duration::from_secs(30));
        assert!(backend.preset_playing(1));
        assert_eq!(backend.effective_output(0).light, Some([255, 0, 0]));
        backend.stop_preset(1);
        assert_eq!(backend.effective_output(0).light, Some([0, 0, 42]));
        assert!(!backend.preset_playing(1));
    }

    #[test]
    fn preview_updates_only_changed_ranges_and_can_clear_all_outputs() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        let mut frame = PresetFrame {
            light: Some([123, 0, 0]),
            triggers: [
                Some(GamepadTriggerEffect::Feedback {
                    start: 2,
                    strength: 4,
                }),
                None,
            ],
            last_zones: [Some(5), None],
            ..Default::default()
        };
        backend.preview_outputs(2, frame);
        let before = backend.effective_output(1);
        assert_eq!(before.light, frame.light);
        assert_eq!(backend.effective_output(0), PadOutput::default());
        frame.last_zones[0] = Some(6);
        backend.preview_outputs(2, frame);
        let changes = OutputChanges::between(Some(before), backend.effective_output(1));
        assert_eq!(changes.triggers, [true, false]);
        assert!(!changes.light);
        backend.preview_outputs(2, PresetFrame::default());
        assert_eq!(backend.effective_output(1), PadOutput::default());
    }

    #[test]
    fn preset_frame_overlays_script_outputs_only_while_it_plays() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        backend.set_light(1, Some([0, 0, 9]));
        backend.set_player_lights(1, Some(0b00100));
        let start = Instant::now();
        backend.play_preset_at(1, light_preset(1.0), 0.5, 2, start);

        // Still in the start delay: script outputs only.
        assert!(backend.preset_playing(1));
        assert_eq!(backend.effective_output(0).light, Some([0, 0, 9]));

        backend.advance_presets(start + Duration::from_millis(600));
        let output = backend.effective_output(0);
        assert_eq!(output.light, Some([255, 0, 0]));
        assert_eq!(output.player_lights, Some(0b00100));
        assert!(!backend.preset_playing(2));

        // Second repeat still plays; after delay + 2 lengths the play ends.
        backend.advance_presets(start + Duration::from_millis(2400));
        assert!(backend.preset_playing(1));
        backend.advance_presets(start + Duration::from_millis(2600));
        assert!(!backend.preset_playing(1));
        assert_eq!(backend.effective_output(0).light, Some([0, 0, 9]));
    }

    #[test]
    fn stopping_or_a_new_session_ends_preset_plays() {
        let mut backend = GamepadBackend::without_devices(GamepadTuning::default());
        backend.play_preset(0, light_preset(5.0), 0.0, 1);
        assert!((1..=4).all(|pad| backend.preset_playing(pad)));
        backend.stop_preset(2);
        assert!(!backend.preset_playing(2));
        assert!(backend.preset_playing(1));
        backend.begin_session(GamepadTuning::default());
        assert!(!backend.preset_playing(1));
    }

    #[test]
    fn only_changed_output_fields_are_sent_again() {
        let light = PadOutput {
            light: Some([1, 2, 3]),
            ..PadOutput::default()
        };
        let all = OutputChanges::between(None, light);
        assert!(all.light && all.player_lights && all.triggers == [true; 2]);
        assert_eq!(
            OutputChanges::between(Some(light), light),
            OutputChanges {
                light: false,
                player_lights: false,
                triggers: [false; 2],
            }
        );
        let mut trigger = light;
        trigger.triggers[1] = GamepadTriggerEffect::Feedback {
            start: 2,
            strength: 8,
        };
        assert_eq!(
            OutputChanges::between(Some(light), trigger),
            OutputChanges {
                light: false,
                player_lights: false,
                triggers: [false, true],
            }
        );
    }

    #[test]
    fn rumble_magnitudes_clamp_to_the_u16_range() {
        assert_eq!(magnitude(-1.0), 0);
        assert_eq!(magnitude(0.5), 32768);
        assert_eq!(magnitude(2.0), u16::MAX);
    }

    #[test]
    fn wizard_replacement_does_not_hide_the_original_preset_mapping() {
        let mut pads = GamepadBackend::without_devices(GamepadTuning::default());
        let mut preset = light_preset(1.0);
        let original = format!("{},Custom,a:b1,", preset.guid);
        Arc::make_mut(&mut preset).custom = Some(crate::CustomDevice {
            mapping: original.clone(),
            ..Default::default()
        });
        pads.prepare_preset_mapping(&preset);
        pads.add_mapping(&format!("{},Custom,a:b2,", preset.guid.to_uppercase()))
            .unwrap();
        assert!(!pads.mappings.contains(&original));
        pads.prepare_preset_mapping(&preset);
        assert_eq!(pads.mappings, [original]);
    }

    #[test]
    fn no_devices_cannot_start_capture_or_steam_and_still_advances_presets() {
        let mut pads = GamepadBackend::without_devices(GamepadTuning::default());
        pads.start_steam(Some(480));
        assert!(pads.steam.is_none());
        assert!(pads.joysticks().is_empty());
        assert!(pads.listen_for_control(123).is_err());
        assert_eq!(pads.captured_control("a").unwrap(), None);
        pads.play_preset_at(
            1,
            light_preset(0.1),
            0.0,
            1,
            Instant::now() - Duration::from_secs(1),
        );
        pads.poll();
        assert!(!pads.preset_playing(1));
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
