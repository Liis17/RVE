//! Optional Steamworks flat API (steamworks-sys 0.13.0, ISteamInput006).
//! Resolve all symbols before initialization. No import library is required at process startup.
use crate::PadInfo;
use libloading::Library;
use rve_sdk::{GamepadKind, GamepadTriggerEffect as Effect, abi::*};
use std::{
    ffi::c_void,
    time::{Duration, Instant},
};

type Interface = *mut c_void;
type Handle = u64;

pub(crate) struct Steam {
    input: Interface,
    callbacks: unsafe extern "C" fn(),
    shutdown: unsafe extern "C" fn(),
    end_input: unsafe extern "C" fn(Interface) -> bool,
    kind: unsafe extern "C" fn(Interface, Handle) -> i32,
    vibrate: unsafe extern "C" fn(Interface, Handle, u16, u16, u16, u16),
    led: unsafe extern "C" fn(Interface, Handle, u8, u8, u8, u32),
    effect: unsafe extern "C" fn(Interface, Handle, *const TriggerReport),
    motors: [Motors; crate::SLOT_COUNT],
    _library: Library,
}

#[derive(Default)]
struct Motors {
    handle: Handle,
    pairs: [Option<([u16; 2], Instant)>; 2],
}
impl Motors {
    fn expire(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for pair in &mut self.pairs {
            if pair.is_some_and(|(_, end)| now >= end) {
                *pair = None;
                changed = true
            }
        }
        changed
    }
    fn speeds(&self) -> [[u16; 2]; 2] {
        self.pairs.map(|p| p.map_or([0; 2], |p| p.0))
    }
}

impl Steam {
    pub fn open(expected: u32) -> Result<Self, String> {
        let mut path = std::env::current_exe().map_err(|e| e.to_string())?;
        path.set_file_name(if cfg!(windows) {
            "steam_api64.dll"
        } else {
            "libsteam_api.dylib"
        });
        // SAFETY: load only the installed sibling library, with signatures from steam_api_flat.h.
        // All pointers are private, stay on this thread and are dropped before the library.
        unsafe {
            let lib = Library::new(path).map_err(|e| e.to_string())?;
            macro_rules! api {
                ($name:literal) => {
                    *lib.get(concat!("SteamAPI_", $name, "\0").as_bytes())
                        .map_err(|e| e.to_string())?
                };
            }
            let init: unsafe extern "C" fn(*mut i8) -> i32 = api!("InitFlat");
            let shutdown: unsafe extern "C" fn() = api!("Shutdown");
            let utils: unsafe extern "C" fn() -> Interface = api!("SteamUtils_v010");
            let app: unsafe extern "C" fn(Interface) -> u32 = api!("ISteamUtils_GetAppID");
            let input: unsafe extern "C" fn() -> Interface = api!("SteamInput_v006");
            let begin: unsafe extern "C" fn(Interface, bool) -> bool = api!("ISteamInput_Init");
            let callbacks = api!("RunCallbacks");
            let end_input = api!("ISteamInput_Shutdown");
            let kind = api!("ISteamInput_GetInputTypeForHandle");
            let vibrate = api!("ISteamInput_TriggerVibrationExtended");
            let led = api!("ISteamInput_SetLEDColor");
            let effect = api!("ISteamInput_SetDualSenseTriggerEffect");
            let mut error = [0i8; 1024];
            if init(error.as_mut_ptr()) != 0 {
                return Err(
                    "Steam API unavailable. Launch through Steam with the configured App ID".into(),
                );
            }
            let utils = utils();
            if utils.is_null() || app(utils) != expected {
                shutdown();
                return Err(format!("Steam App ID mismatch, expected {expected}"));
            }
            let input = input();
            // Automatic frame updates via RunCallbacks.
            if input.is_null() || !begin(input, false) {
                shutdown();
                return Err("Steam Input unavailable".into());
            }
            Ok(Self {
                input,
                callbacks,
                shutdown,
                end_input,
                kind,
                vibrate,
                led,
                effect,
                motors: Default::default(),
                _library: lib,
            })
        }
    }
    pub fn info(&self, handle: Handle) -> PadInfo {
        // SAFETY: handle is supplied by SDL and input is initialized.
        info(unsafe { (self.kind)(self.input, handle) })
    }
    pub fn poll(&mut self, now: Instant) {
        // SAFETY: called on the initializing thread during the session.
        unsafe { (self.callbacks)() };
        for slot in 0..self.motors.len() {
            if self.motors[slot].expire(now) {
                self.send(slot)
            }
        }
    }
    pub fn rumble(&mut self, slot: usize, handle: Handle, trigger: bool, pair: [u16; 2], ms: u32) {
        let motor = &mut self.motors[slot];
        debug_assert_eq!(motor.handle, handle);
        motor.pairs[usize::from(trigger)] = (ms != 0 && pair != [0; 2])
            .then(|| (pair, Instant::now() + Duration::from_millis(ms.into())));
        self.send(slot);
    }
    fn send(&self, slot: usize) {
        let motor = &self.motors[slot];
        let [[l, r], [lt, rt]] = motor.speeds();
        // SAFETY: this slot has an active Steam handle.
        unsafe { (self.vibrate)(self.input, motor.handle, l, r, lt, rt) }
    }
    pub fn stop(&mut self) {
        for slot in 0..self.motors.len() {
            if self.motors[slot].handle != 0 {
                self.motors[slot].pairs = [None; 2];
                self.send(slot);
            }
        }
    }
    pub fn handle(&self, slot: usize) -> Handle {
        self.motors[slot].handle
    }
    pub fn bind(&mut self, slot: usize, handle: Handle) {
        let old = self.handle(slot);
        if old != 0 {
            self.motors[slot].pairs = [None; 2];
            self.send(slot);
            if self.info(old).kind == GamepadKind::DualSense {
                self.light(old, None);
                self.triggers(old, [Effect::Off; 2], [None; 2], [true; 2]);
            }
        }
        self.motors[slot] = Motors {
            handle,
            ..Default::default()
        };
    }
    pub fn light(&self, handle: Handle, color: Option<[u8; 3]>) {
        let [r, g, b] = color.unwrap_or_default();
        // SAFETY: valid interface, RGB bytes and Steam Input LED restore flag.
        unsafe { (self.led)(self.input, handle, r, g, b, u32::from(color.is_none())) }
    }
    pub fn triggers(
        &self,
        handle: Handle,
        effects: [Effect; 2],
        ends: [Option<u8>; 2],
        changed: [bool; 2],
    ) {
        let report = report(effects, ends, changed);
        // SAFETY: the 120-byte report lives through the synchronous call.
        unsafe { (self.effect)(self.input, handle, &report) }
    }
}
impl Drop for Steam {
    fn drop(&mut self) {
        for slot in 0..self.motors.len() {
            self.bind(slot, 0)
        }
        // SAFETY: every constructed session initialized both interfaces exactly once.
        unsafe {
            (self.end_input)(self.input);
            (self.shutdown)();
        }
    }
}

fn info(kind: i32) -> PadInfo {
    let (kind, extra) = match kind {
        2 => (GamepadKind::Xbox, 0),
        3 => (GamepadKind::Xbox, RVE_PAD_CAP_TRIGGER_RUMBLE),
        13 => (
            GamepadKind::DualSense,
            RVE_PAD_CAP_LIGHT | RVE_PAD_CAP_ADAPTIVE_TRIGGERS,
        ),
        14 => (GamepadKind::SteamDeck, 0),
        _ => (GamepadKind::Generic, 0),
    };
    PadInfo {
        kind,
        caps: RVE_PAD_CAP_RUMBLE | extra,
    }
}

// isteamdualsense.h: 8-byte header followed by L2 and R2 commands.
#[repr(C)]
struct TriggerReport {
    mask: u8,
    padding: [u8; 7],
    commands: [Command; 2],
}
#[repr(C)]
struct Command {
    mode: i32,
    padding: [u8; 4],
    data: [u8; 48],
}
const _: () = assert!(std::mem::size_of::<TriggerReport>() == 120);

fn report(effects: [Effect; 2], ends: [Option<u8>; 2], changed: [bool; 2]) -> TriggerReport {
    let mut out = TriggerReport {
        mask: 0,
        padding: [0; 7],
        commands: std::array::from_fn(|_| Command {
            mode: 0,
            padding: [0; 4],
            data: [0; 48],
        }),
    };
    for (i, cmd) in out.commands.iter_mut().enumerate() {
        if !changed[i] {
            continue;
        }
        out.mask |= 1 << i;
        match effects[i] {
            Effect::Off => {}
            Effect::Weapon {
                start,
                end,
                strength,
            } => {
                let start = start.clamp(2, 7);
                cmd.mode = 2;
                cmd.data[..3].copy_from_slice(&[
                    start,
                    end.clamp(start + 1, 8),
                    strength.clamp(1, 8),
                ]);
            }
            Effect::Zones { zones } => {
                cmd.mode = 4;
                cmd.data[..10].copy_from_slice(&zones.map(|z| z.min(8)));
            }
            Effect::Feedback { start, strength }
            | Effect::Vibration {
                start, strength, ..
            } => {
                let offset = if let Effect::Vibration { frequency, .. } = effects[i] {
                    cmd.mode = 6;
                    cmd.data[0] = frequency.max(1);
                    1
                } else {
                    cmd.mode = 4;
                    0
                };
                let first = start.min(9);
                let last = ends[i].unwrap_or(9).clamp(first, 9);
                cmd.data[offset + first as usize..=offset + last as usize]
                    .fill(strength.clamp(1, 8));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_masks_unchanged_trigger_and_limits_vibration() {
        let r = report(
            [
                Effect::Off,
                Effect::Vibration {
                    start: 3,
                    strength: 6,
                    frequency: 50,
                },
            ],
            [None, Some(5)],
            [false, true],
        );
        assert_eq!(r.mask, 2);
        assert_eq!(r.commands[1].mode, 6);
        assert_eq!(
            &r.commands[1].data[..11],
            &[50, 0, 0, 0, 6, 6, 6, 0, 0, 0, 0]
        );
        assert_eq!(info(14).kind, GamepadKind::SteamDeck);
        assert_eq!(info(13).caps & RVE_PAD_CAP_PLAYER_LIGHTS, 0);
    }
    #[test]
    fn motor_pairs_expire_independently() {
        let now = Instant::now();
        let mut m = Motors {
            handle: 2,
            pairs: [
                Some(([1, 2], now)),
                Some(([3, 4], now + Duration::from_secs(1))),
            ],
        };
        assert!(m.expire(now));
        assert_eq!(m.speeds(), [[0, 0], [3, 4]]);
        assert!(!m.expire(now));
        assert!(m.expire(now + Duration::from_secs(2)));
        assert_eq!(m.speeds(), [[0; 2]; 2]);
    }
}
