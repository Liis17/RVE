//! Pad presets (`.rvepadpreset`): a timed pattern of motor and light curves, player lights and
//! trigger effects for one device. Parsing, validation and sampling are pure, so tests need no
//! device; [`crate::GamepadBackend`] plays a preset on a slot.

use rve_sdk::abi::{RVE_PAD_CAP_NAMES, RVE_PLAYER_LIGHTS_MASK, RVE_TRIGGER_ZONES};
use rve_sdk::{GamepadKind, GamepadTrigger, GamepadTriggerEffect};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

pub use rve_sdk::abi::PAD_PRESET_EXTENSION;
/// Longest preset, in seconds.
pub const MAX_PRESET_SECONDS: f32 = 60.0;
/// Devices the engine drives without a custom description.
pub const BUILT_IN_DEVICES: [GamepadKind; 3] = [
    GamepadKind::DualSense,
    GamepadKind::Xbox,
    GamepadKind::SteamDeck,
];

/// Capability bits of a built-in device; 0 for other kinds.
pub fn device_capabilities(kind: GamepadKind) -> u32 {
    use rve_sdk::abi::{
        RVE_PAD_CAP_ADAPTIVE_TRIGGERS, RVE_PAD_CAP_LIGHT, RVE_PAD_CAP_PLAYER_LIGHTS,
        RVE_PAD_CAP_RUMBLE, RVE_PAD_CAP_TOUCHPAD, RVE_PAD_CAP_TRIGGER_RUMBLE,
    };
    match kind {
        GamepadKind::DualSense => {
            RVE_PAD_CAP_RUMBLE
                | RVE_PAD_CAP_LIGHT
                | RVE_PAD_CAP_PLAYER_LIGHTS
                | RVE_PAD_CAP_ADAPTIVE_TRIGGERS
                | RVE_PAD_CAP_TOUCHPAD
        }
        GamepadKind::Xbox => RVE_PAD_CAP_RUMBLE | RVE_PAD_CAP_TRIGGER_RUMBLE,
        GamepadKind::SteamDeck => RVE_PAD_CAP_RUMBLE,
        _ => 0,
    }
}

/// One pad preset as stored in a `.rvepadpreset` file.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PadPreset {
    /// 32 lowercase hex digits; identifies the preset across copies of the file.
    pub guid: String,
    pub name: String,
    /// A built-in device name (`DualSense`, `Xbox`, `SteamDeck`) or the name of a custom device
    /// described in [`PadPreset::custom`].
    pub device: String,
    /// Length of one play, in seconds.
    pub length: f32,
    /// Hold the final frame until explicitly stopped or replaced.
    #[serde(default)]
    pub keep_active: bool,
    /// Required for a custom device and absent for a built-in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomDevice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<PresetTrack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub player_lights: Vec<PlayerLightsKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trigger_effects: Vec<TriggerEffectKey>,
}

/// Description of a pad the engine does not know.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomDevice {
    /// Display name, the same as [`PadPreset::device`].
    pub name: String,
    /// Project virtual path of a PNG icon.
    pub icon: String,
    /// Capability names from `RVE_PAD_CAP_NAMES`.
    pub capabilities: Vec<String>,
    /// SDL gamepad mapping string (`GUID,name,a:b0,...`).
    pub mapping: String,
}

/// Curve-driven output of a preset.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum PresetChannel {
    /// Low-frequency body motor.
    StrongMotor,
    /// High-frequency body motor.
    WeakMotor,
    LeftTriggerMotor,
    RightTriggerMotor,
    LightRed,
    LightGreen,
    LightBlue,
}

impl PresetChannel {
    pub const ALL: [Self; 7] = [
        Self::StrongMotor,
        Self::WeakMotor,
        Self::LeftTriggerMotor,
        Self::RightTriggerMotor,
        Self::LightRed,
        Self::LightGreen,
        Self::LightBlue,
    ];

    /// Capability bit a pad needs for this channel.
    pub fn capability(self) -> u32 {
        use rve_sdk::abi::{RVE_PAD_CAP_LIGHT, RVE_PAD_CAP_RUMBLE, RVE_PAD_CAP_TRIGGER_RUMBLE};
        match self {
            Self::StrongMotor | Self::WeakMotor => RVE_PAD_CAP_RUMBLE,
            Self::LeftTriggerMotor | Self::RightTriggerMotor => RVE_PAD_CAP_TRIGGER_RUMBLE,
            Self::LightRed | Self::LightGreen | Self::LightBlue => RVE_PAD_CAP_LIGHT,
        }
    }
}

/// Interpolation from a key to the next one.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Interpolation {
    #[default]
    Linear,
    /// Holds the key value until the next key.
    Step,
    /// Smoothstep ease in and out.
    Smooth,
}

/// One curve key: `value` in [0, 1] at `time` seconds.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CurveKey {
    pub time: f32,
    pub value: f32,
    #[serde(default)]
    pub curve: Interpolation,
}

/// Curve of one channel. Keys are sorted by time.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresetTrack {
    pub channel: PresetChannel,
    pub keys: Vec<CurveKey>,
}

/// Player lights from `time` until the next key.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerLightsKey {
    pub time: f32,
    /// Lights in bits 0..=4, left to right.
    pub mask: u8,
}

/// Trigger effect from `time` until the next key of the same trigger.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerEffectKey {
    pub time: f32,
    pub trigger: PresetTrigger,
    pub mode: TriggerMode,
    #[serde(default)]
    pub start: u8,
    #[serde(default)]
    pub end: u8,
    /// Inclusive upper bound for Feedback and Vibration. Legacy keys used end only for Weapon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_zone: Option<u8>,
    #[serde(default)]
    pub strength: u8,
    #[serde(default)]
    pub frequency: u8,
    #[serde(default)]
    pub zones: [u8; RVE_TRIGGER_ZONES],
}

/// Trigger named in a preset file.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum PresetTrigger {
    Left,
    Right,
}

impl From<PresetTrigger> for GamepadTrigger {
    fn from(trigger: PresetTrigger) -> Self {
        match trigger {
            PresetTrigger::Left => Self::Left,
            PresetTrigger::Right => Self::Right,
        }
    }
}

/// Trigger effect mode named in a preset file.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum TriggerMode {
    #[default]
    Off,
    Feedback,
    Weapon,
    Vibration,
    Zones,
}

impl TriggerEffectKey {
    /// Effect described by this key.
    pub fn effect(&self) -> GamepadTriggerEffect {
        match self.mode {
            TriggerMode::Off => GamepadTriggerEffect::Off,
            TriggerMode::Feedback => GamepadTriggerEffect::Feedback {
                start: self.start,
                strength: self.strength,
            },
            TriggerMode::Weapon => GamepadTriggerEffect::Weapon {
                start: self.start,
                end: self.end,
                strength: self.strength,
            },
            TriggerMode::Vibration => GamepadTriggerEffect::Vibration {
                start: self.start,
                strength: self.strength,
                frequency: self.frequency,
            },
            TriggerMode::Zones => GamepadTriggerEffect::Zones { zones: self.zones },
        }
    }
}

/// Outputs of a preset at one moment. `None` leaves the output to scripts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PresetFrame {
    /// Body motors `(strong, weak)`, when the preset has a motor track.
    pub motors: Option<(f32, f32)>,
    /// Trigger motors `(left, right)`, when the preset has a trigger motor track.
    pub trigger_motors: Option<(f32, f32)>,
    /// Light colour, when the preset has a light track.
    pub light: Option<[u8; 3]>,
    pub player_lights: Option<u8>,
    /// Left and right trigger effects.
    pub triggers: [Option<GamepadTriggerEffect>; 2],
    pub last_zones: [Option<u8>; 2],
}

impl PadPreset {
    /// Creates an empty preset for a built-in device.
    pub fn new(guid: String, name: String, device: GamepadKind) -> Self {
        Self {
            guid,
            name,
            device: device.name().to_owned(),
            length: 1.0,
            keep_active: false,
            custom: None,
            tracks: Vec::new(),
            player_lights: Vec::new(),
            trigger_effects: Vec::new(),
        }
    }

    /// Parses and validates a preset file.
    pub fn parse(source: &str) -> Result<Self, String> {
        let preset: Self = toml::from_str(source).map_err(|error| error.to_string())?;
        preset.validate()?;
        Ok(preset)
    }

    /// Serializes a valid preset as TOML.
    pub fn to_toml(&self) -> Result<String, String> {
        self.validate()?;
        toml::to_string_pretty(self).map_err(|error| error.to_string())
    }

    /// Built-in device kind, or `None` for a custom device.
    pub fn built_in_device(&self) -> Option<GamepadKind> {
        GamepadKind::from_name(&self.device).filter(|kind| BUILT_IN_DEVICES.contains(kind))
    }

    /// Checks every field. Errors name the first problem found.
    pub fn validate(&self) -> Result<(), String> {
        if !is_guid(&self.guid) {
            return Err(format!(
                "guid must be 32 lowercase hex digits, got {:?}",
                self.guid
            ));
        }
        if self.name.trim().is_empty() {
            return Err("name must not be empty".to_owned());
        }
        if !(self.length > 0.0 && self.length <= MAX_PRESET_SECONDS) {
            return Err(format!(
                "length must be in (0, {MAX_PRESET_SECONDS}] seconds, got {}",
                self.length
            ));
        }
        self.validate_device()?;
        let mut channels = Vec::new();
        for track in &self.tracks {
            if channels.contains(&track.channel) {
                return Err(format!(
                    "channel {:?} has more than one track",
                    track.channel
                ));
            }
            channels.push(track.channel);
            if track.keys.is_empty() {
                return Err(format!("track {:?} has no keys", track.channel));
            }
            self.check_times(track.keys.iter().map(|key| key.time), "track keys")?;
            if let Some(key) = track
                .keys
                .iter()
                .find(|key| !(0.0..=1.0).contains(&key.value))
            {
                return Err(format!(
                    "track {:?} value {} is outside [0, 1]",
                    track.channel, key.value
                ));
            }
        }
        self.check_times(
            self.player_lights.iter().map(|key| key.time),
            "player lights",
        )?;
        if let Some(key) = self
            .player_lights
            .iter()
            .find(|key| u32::from(key.mask) > RVE_PLAYER_LIGHTS_MASK)
        {
            return Err(format!(
                "player lights mask {} uses more than five lights",
                key.mask
            ));
        }
        for key in &self.trigger_effects {
            if let Some(end) = key.last_zone
                && (!matches!(key.mode, TriggerMode::Feedback | TriggerMode::Vibration)
                    || !(key.start..=9).contains(&end))
            {
                return Err("invalid trigger zone range".into());
            }
        }
        for trigger in [PresetTrigger::Left, PresetTrigger::Right] {
            self.check_times(
                self.trigger_effects
                    .iter()
                    .filter(|key| key.trigger == trigger)
                    .map(|key| key.time),
                "trigger effects",
            )?;
        }
        Ok(())
    }

    fn validate_device(&self) -> Result<(), String> {
        if self.device.trim().is_empty() {
            return Err("device must not be empty".to_owned());
        }
        if self.built_in_device().is_some() {
            if self.custom.is_some() {
                return Err(format!(
                    "custom device fields must be empty for the built-in device {}",
                    self.device
                ));
            }
            return Ok(());
        }
        let custom = self.custom.as_ref().ok_or_else(|| {
            format!(
                "device {:?} is not built in, so its custom fields (name, icon, capabilities, mapping) are required",
                self.device
            )
        })?;
        if custom.name != self.device {
            return Err(format!(
                "custom device name {:?} must match device {:?}",
                custom.name, self.device
            ));
        }
        if custom.icon.trim().is_empty() {
            return Err("custom device icon must not be empty".to_owned());
        }
        if custom.capabilities.is_empty() {
            return Err("custom device must list its capabilities".to_owned());
        }
        if let Some(unknown) = custom
            .capabilities
            .iter()
            .find(|name| !RVE_PAD_CAP_NAMES.iter().any(|(cap, _)| cap == name))
        {
            return Err(format!("unknown custom device capability {unknown:?}"));
        }
        if custom
            .mapping
            .split(',')
            .filter(|part| !part.is_empty())
            .count()
            < 3
        {
            return Err(
                "custom device mapping must be an SDL mapping: GUID,name,bindings".to_owned(),
            );
        }
        Ok(())
    }

    fn check_times(&self, times: impl Iterator<Item = f32>, what: &str) -> Result<(), String> {
        let mut previous = 0.0;
        for time in times {
            if !(0.0..=self.length).contains(&time) {
                return Err(format!(
                    "{what} time {time} is outside the preset length {}",
                    self.length
                ));
            }
            if time < previous {
                return Err(format!("{what} must be sorted by time"));
            }
            previous = time;
        }
        Ok(())
    }

    /// Capability bits of the target device: the known set of a built-in device or the listed
    /// capabilities of a custom one.
    pub fn capabilities(&self) -> u32 {
        self.built_in_device()
            .map_or_else(|| self.custom_capabilities(), device_capabilities)
    }

    /// Capability bits of a custom device; 0 for a built-in device.
    pub fn custom_capabilities(&self) -> u32 {
        self.custom.as_ref().map_or(0, |custom| {
            custom
                .capabilities
                .iter()
                .filter_map(|name| {
                    RVE_PAD_CAP_NAMES
                        .iter()
                        .find_map(|(cap, bit)| (cap == name).then_some(*bit))
                })
                .fold(0, |bits, bit| bits | bit)
        })
    }

    /// Samples every output at `time` seconds from the start of one play.
    pub fn sample(&self, time: f32) -> PresetFrame {
        let value = |channel| {
            self.tracks
                .iter()
                .find(|track| track.channel == channel)
                .map(|track| sample_curve(&track.keys, time))
        };
        let pair = |first, second| {
            let (a, b) = (value(first), value(second));
            (a.is_some() || b.is_some()).then(|| (a.unwrap_or(0.0), b.unwrap_or(0.0)))
        };
        let light = [
            PresetChannel::LightRed,
            PresetChannel::LightGreen,
            PresetChannel::LightBlue,
        ]
        .map(value);
        let keys = [PresetTrigger::Left, PresetTrigger::Right].map(|trigger| {
            self.trigger_effects
                .iter()
                .rev()
                .find(|key| key.trigger == trigger && key.time <= time)
        });
        PresetFrame {
            motors: pair(PresetChannel::StrongMotor, PresetChannel::WeakMotor),
            trigger_motors: pair(
                PresetChannel::LeftTriggerMotor,
                PresetChannel::RightTriggerMotor,
            ),
            light: light.iter().any(Option::is_some).then(|| {
                light.map(|channel| (channel.unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8)
            }),
            player_lights: self
                .player_lights
                .iter()
                .rev()
                .find(|key| key.time <= time)
                .map(|key| key.mask),
            triggers: keys.map(|key| key.map(TriggerEffectKey::effect)),
            last_zones: keys.map(|key| key.and_then(|key| key.last_zone)),
        }
    }
}

/// Value of a sorted key list at `time`. Before the first key it holds the first value, after the
/// last key the last value.
pub fn sample_curve(keys: &[CurveKey], time: f32) -> f32 {
    let Some(first) = keys.first() else {
        return 0.0;
    };
    if time <= first.time {
        return first.value;
    }
    for pair in keys.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        if time < to.time {
            let span = to.time - from.time;
            let t = if span > 0.0 {
                (time - from.time) / span
            } else {
                1.0
            };
            let t = match from.curve {
                Interpolation::Linear => t,
                Interpolation::Step => 0.0,
                Interpolation::Smooth => t * t * (3.0 - 2.0 * t),
            };
            return from.value + (to.value - from.value) * t;
        }
    }
    keys.last().map_or(0.0, |key| key.value)
}

/// Where a preset play is at some moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayState {
    /// Still in the start delay.
    Waiting,
    /// Playing at this time within the current repeat.
    Playing(f32),
    Finished,
}

/// Position of a play of `length` seconds after `elapsed` seconds, with a start `delay` and
/// `repeats` plays in a row (at least one).
pub fn play_state(elapsed: f32, delay: f32, length: f32, repeats: u32) -> PlayState {
    if elapsed < delay {
        return PlayState::Waiting;
    }
    let time = elapsed - delay;
    let repeat = (time / length).floor();
    if repeat >= repeats.max(1) as f32 {
        return PlayState::Finished;
    }
    PlayState::Playing(time - repeat * length)
}

/// Presets loaded by path for one session. Each path is read once: a failed load is logged
/// once and stays failed until [`PresetCache::clear`].
#[derive(Debug, Default)]
pub struct PresetCache {
    entries: HashMap<String, Option<Arc<PadPreset>>>,
}

impl PresetCache {
    /// Returns the preset at `path`, reading it with `read` on first use.
    pub fn load(
        &mut self,
        path: &str,
        read: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Option<Arc<PadPreset>> {
        self.entries
            .entry(path.to_owned())
            .or_insert_with(|| {
                let loaded = read().and_then(|bytes| {
                    let source = String::from_utf8(bytes)
                        .map_err(|_| "pad preset must be UTF-8".to_owned())?;
                    PadPreset::parse(&source)
                });
                loaded
                    .map(Arc::new)
                    .inspect_err(|error| log::warn!("pad preset {path}: {error}"))
                    .ok()
            })
            .clone()
    }

    /// Forgets every loaded preset, so changed files are read again.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn is_guid(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Makes a new random preset GUID.
pub fn new_guid() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // A clock-derived id still differs between presets made by one user.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        bytes = nanos.to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_come_from_the_built_in_device_or_the_custom_list() {
        use rve_sdk::abi::{RVE_PAD_CAP_ADAPTIVE_TRIGGERS, RVE_PAD_CAP_LIGHT, RVE_PAD_CAP_RUMBLE};
        let guid = "0123456789abcdef0123456789abcdef".to_owned();
        let dualsense = PadPreset::new(guid.clone(), "P".to_owned(), GamepadKind::DualSense);
        assert_ne!(dualsense.capabilities() & RVE_PAD_CAP_ADAPTIVE_TRIGGERS, 0);
        let xbox = PadPreset::new(guid.clone(), "P".to_owned(), GamepadKind::Xbox);
        assert_eq!(xbox.capabilities() & RVE_PAD_CAP_LIGHT, 0);
        let mut custom = PadPreset::new(guid, "P".to_owned(), GamepadKind::Xbox);
        custom.device = "Pad".to_owned();
        custom.custom = Some(CustomDevice {
            name: "Pad".to_owned(),
            capabilities: vec!["Rumble".to_owned(), "Light".to_owned()],
            ..CustomDevice::default()
        });
        assert_eq!(
            custom.capabilities(),
            RVE_PAD_CAP_RUMBLE | RVE_PAD_CAP_LIGHT
        );
    }

    #[test]
    fn preset_cache_reads_each_path_once_and_remembers_failures() {
        let source = PadPreset::new(
            "0123456789abcdef0123456789abcdef".to_owned(),
            "Pulse".to_owned(),
            GamepadKind::Xbox,
        )
        .to_toml()
        .unwrap();
        let mut cache = PresetCache::default();
        let mut reads = 0;
        for _ in 0..2 {
            let preset = cache.load("Assets/pulse.rvepadpreset", || {
                reads += 1;
                Ok(source.clone().into_bytes())
            });
            assert_eq!(preset.unwrap().name, "Pulse");
        }
        assert_eq!(reads, 1);

        assert!(
            cache
                .load("Assets/bad.rvepadpreset", || Ok(b"name = 1".to_vec()))
                .is_none()
        );
        assert!(
            cache
                .load("Assets/bad.rvepadpreset", || Ok(source
                    .clone()
                    .into_bytes()))
                .is_none()
        );
        cache.clear();
        assert!(
            cache
                .load("Assets/bad.rvepadpreset", || Ok(source.into_bytes()))
                .is_some()
        );
    }

    const GUID: &str = "0123456789abcdef0123456789abcdef";

    fn key(time: f32, value: f32, curve: Interpolation) -> CurveKey {
        CurveKey { time, value, curve }
    }

    fn preset() -> PadPreset {
        let mut preset = PadPreset::new(GUID.to_owned(), "Hit".to_owned(), GamepadKind::DualSense);
        preset.length = 2.0;
        preset
    }

    #[test]
    fn legacy_keys_ignore_weapon_end_and_new_ranges_round_trip() {
        let legacy = r#"guid="0123456789abcdef0123456789abcdef"
name="Red"
length=1.0
device="DualSense"
[[trigger_effects]]
time=0.0
trigger="Left"
mode="Vibration"
start=3
end=6
strength=5
frequency=50"#;
        let mut p = PadPreset::parse(legacy).unwrap();
        assert!(!p.keep_active);
        assert_eq!(p.sample(0.5).last_zones, [None, None]);
        p.keep_active = true;
        p.trigger_effects[0].last_zone = Some(4);
        let parsed = PadPreset::parse(&p.to_toml().unwrap()).unwrap();
        assert!(parsed.keep_active);
        assert_eq!(parsed.sample(0.5).last_zones, [Some(4), None]);
        for invalid in [2, 10] {
            p.trigger_effects[0].last_zone = Some(invalid);
            assert!(p.validate().is_err());
        }
    }

    #[test]
    fn built_in_preset_round_trips_through_toml() {
        let mut preset = preset();
        preset.tracks.push(PresetTrack {
            channel: PresetChannel::StrongMotor,
            keys: vec![
                key(0.0, 1.0, Interpolation::Smooth),
                key(1.0, 0.0, Interpolation::Linear),
            ],
        });
        preset.player_lights.push(PlayerLightsKey {
            time: 0.5,
            mask: 0b10101,
        });
        preset.trigger_effects.push(TriggerEffectKey {
            last_zone: None,
            time: 0.0,
            trigger: PresetTrigger::Right,
            mode: TriggerMode::Weapon,
            start: 2,
            end: 6,
            strength: 8,
            frequency: 0,
            zones: [0; RVE_TRIGGER_ZONES],
        });
        let text = preset.to_toml().unwrap();
        assert!(!text.contains("custom"), "{text}");
        assert_eq!(PadPreset::parse(&text).unwrap(), preset);
    }

    #[test]
    fn custom_device_needs_every_custom_field_and_built_in_needs_none() {
        let mut custom = preset();
        custom.device = "Arcade Stick".to_owned();
        let missing = custom.validate().unwrap_err();
        assert!(missing.contains("custom fields"), "{missing}");

        custom.custom = Some(CustomDevice {
            name: "Arcade Stick".to_owned(),
            icon: "/icons/stick.png".to_owned(),
            capabilities: vec!["Rumble".to_owned(), "Light".to_owned()],
            mapping: "03000000aaaa0000bbbb000000000000,Arcade Stick,a:b0,b:b1".to_owned(),
        });
        custom.validate().unwrap();
        assert_eq!(
            custom.custom_capabilities(),
            rve_sdk::abi::RVE_PAD_CAP_RUMBLE | rve_sdk::abi::RVE_PAD_CAP_LIGHT
        );

        for broken in [
            CustomDevice {
                icon: String::new(),
                ..custom.custom.clone().unwrap()
            },
            CustomDevice {
                capabilities: vec!["Laser".to_owned()],
                ..custom.custom.clone().unwrap()
            },
            CustomDevice {
                mapping: "nope".to_owned(),
                ..custom.custom.clone().unwrap()
            },
            CustomDevice {
                name: "Other".to_owned(),
                ..custom.custom.clone().unwrap()
            },
        ] {
            let mut preset = custom.clone();
            preset.custom = Some(broken);
            assert!(preset.validate().is_err());
        }

        let mut built_in = custom.clone();
        built_in.device = "DualSense".to_owned();
        assert!(built_in.validate().unwrap_err().contains("must be empty"));
    }

    #[test]
    fn invalid_fields_are_rejected_with_the_problem_named() {
        type Break = fn(&mut PadPreset);
        let cases: [(Break, &str); 6] = [
            (|p| p.guid = "XYZ".to_owned(), "guid"),
            (|p| p.length = 0.0, "length"),
            (
                |p| {
                    p.tracks.push(PresetTrack {
                        channel: PresetChannel::WeakMotor,
                        keys: vec![key(3.0, 0.5, Interpolation::Linear)],
                    })
                },
                "outside the preset length",
            ),
            (
                |p| {
                    p.tracks.push(PresetTrack {
                        channel: PresetChannel::WeakMotor,
                        keys: vec![key(0.0, 1.5, Interpolation::Linear)],
                    })
                },
                "outside [0, 1]",
            ),
            (
                |p| {
                    p.player_lights = vec![
                        PlayerLightsKey { time: 1.0, mask: 1 },
                        PlayerLightsKey { time: 0.5, mask: 1 },
                    ]
                },
                "sorted",
            ),
            (
                |p| {
                    p.player_lights = vec![PlayerLightsKey {
                        time: 0.0,
                        mask: 64,
                    }]
                },
                "five lights",
            ),
        ];
        for (break_it, expected) in cases {
            let mut preset = preset();
            break_it(&mut preset);
            let error = preset.validate().unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        assert!(PadPreset::parse("guid = 1").is_err());
    }

    #[test]
    fn curves_interpolate_linearly_step_and_smooth_and_hold_their_ends() {
        let keys = [
            key(1.0, 0.0, Interpolation::Linear),
            key(2.0, 1.0, Interpolation::Step),
            key(3.0, 0.0, Interpolation::Smooth),
            key(4.0, 1.0, Interpolation::Linear),
        ];
        assert_eq!(sample_curve(&keys, 0.0), 0.0);
        assert_eq!(sample_curve(&keys, 1.5), 0.5);
        assert_eq!(sample_curve(&keys, 2.5), 1.0);
        assert_eq!(sample_curve(&keys, 3.25), 0.15625);
        assert_eq!(sample_curve(&keys, 9.0), 1.0);
        assert_eq!(sample_curve(&[], 1.0), 0.0);
    }

    #[test]
    fn frame_reports_only_the_outputs_the_preset_drives() {
        let mut preset = preset();
        preset.tracks.push(PresetTrack {
            channel: PresetChannel::LightGreen,
            keys: vec![key(0.0, 1.0, Interpolation::Linear)],
        });
        preset.trigger_effects.push(TriggerEffectKey {
            last_zone: None,
            time: 1.0,
            trigger: PresetTrigger::Left,
            mode: TriggerMode::Feedback,
            start: 3,
            end: 0,
            strength: 4,
            frequency: 0,
            zones: [0; RVE_TRIGGER_ZONES],
        });
        let early = preset.sample(0.5);
        assert_eq!(early.motors, None);
        assert_eq!(early.light, Some([0, 255, 0]));
        assert_eq!(early.triggers, [None, None]);
        assert_eq!(
            preset.sample(1.5).triggers[0],
            Some(GamepadTriggerEffect::Feedback {
                start: 3,
                strength: 4,
            })
        );
    }

    #[test]
    fn play_state_waits_for_the_delay_repeats_and_finishes() {
        assert_eq!(play_state(0.5, 1.0, 2.0, 2), PlayState::Waiting);
        assert_eq!(play_state(1.5, 1.0, 2.0, 2), PlayState::Playing(0.5));
        assert_eq!(play_state(3.5, 1.0, 2.0, 2), PlayState::Playing(0.5));
        assert_eq!(play_state(5.0, 1.0, 2.0, 2), PlayState::Finished);
        assert_eq!(play_state(0.5, 0.0, 1.0, 0), PlayState::Playing(0.5));
    }

    #[test]
    fn new_guids_are_valid_and_differ() {
        let (first, second) = (new_guid(), new_guid());
        assert!(is_guid(&first) && is_guid(&second));
        assert_ne!(first, second);
    }
}
