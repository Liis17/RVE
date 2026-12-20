//! Формат микс-снапшотов `.rvemix`.

use crate::audio::{
    AudioGroup, AudioGroupEffects, AudioReverb, MAX_AUDIO_FADE, group_effects_problem,
};
use serde::Deserialize;

pub const MIX_SNAPSHOT_EXTENSION: &str = "rvemix";
pub const MAX_MIX_SNAPSHOT_BYTES: usize = 64 * 1024;
pub const MIN_MIX_VOLUME_DB: f32 = -80.0;
pub const MAX_MIX_VOLUME_DB: f32 = 24.0;

/// Общая настройка групповых шин, которую можно включить поверх базового микшера.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixSnapshot {
    pub fade_in: f32,
    pub fade_out: f32,
    groups: [Option<MixGroupSnapshot>; 4],
}

/// Настройка одной группы в микс-снапшоте.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixGroupSnapshot {
    pub volume_db: f32,
    /// `None` означает, что снапшот оставляет эффекты этой группы без изменений.
    pub effects: Option<AudioGroupEffects>,
}

impl MixSnapshot {
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > MAX_MIX_SNAPSHOT_BYTES {
            return Err(format!(
                "mix snapshot exceeds {MAX_MIX_SNAPSHOT_BYTES} bytes"
            ));
        }
        let wire: MixSnapshotWire =
            toml::from_str(source).map_err(|error| format!("invalid mix snapshot: {error}"))?;
        if !wire.fade_in.is_finite() || !(0.0..=MAX_AUDIO_FADE).contains(&wire.fade_in) {
            return Err("fade_in must be finite and in the range 0..=60 seconds".into());
        }
        if !wire.fade_out.is_finite() || !(0.0..=MAX_AUDIO_FADE).contains(&wire.fade_out) {
            return Err("fade_out must be finite and in the range 0..=60 seconds".into());
        }

        let mut groups = [None; 4];
        for (index, group) in [
            wire.groups.master,
            wire.groups.music,
            wire.groups.effects,
            wire.groups.ambient,
        ]
        .into_iter()
        .enumerate()
        {
            let Some(group) = group else {
                continue;
            };
            if !group.volume_db.is_finite()
                || !(MIN_MIX_VOLUME_DB..=MAX_MIX_VOLUME_DB).contains(&group.volume_db)
            {
                return Err(format!(
                    "group volume_db must be in the range {MIN_MIX_VOLUME_DB}..={MAX_MIX_VOLUME_DB} dB"
                ));
            }
            let has_effects =
                group.lowpass_hz.is_some() || group.highpass_hz.is_some() || group.reverb.is_some();
            let effects = has_effects.then_some(AudioGroupEffects {
                lowpass_hz: group.lowpass_hz.unwrap_or(0.0),
                highpass_hz: group.highpass_hz.unwrap_or(0.0),
                reverb: group.reverb.map(Into::into),
            });
            if let Some(effects) = effects
                && let Some(problem) = group_effects_problem(&effects)
            {
                return Err(format!("group effects: {problem}"));
            }
            groups[index] = Some(MixGroupSnapshot {
                volume_db: group.volume_db,
                effects,
            });
        }
        Ok(Self {
            fade_in: wire.fade_in,
            fade_out: wire.fade_out,
            groups,
        })
    }

    pub fn group(&self, group: AudioGroup) -> Option<MixGroupSnapshot> {
        self.groups[group_index(group)]
    }
}

fn group_index(group: AudioGroup) -> usize {
    match group {
        AudioGroup::Master => 0,
        AudioGroup::Music => 1,
        AudioGroup::Effects => 2,
        AudioGroup::Ambient => 3,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MixSnapshotWire {
    #[serde(default)]
    fade_in: f32,
    #[serde(default)]
    fade_out: f32,
    #[serde(default)]
    groups: MixGroupsWire,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MixGroupsWire {
    #[serde(default)]
    master: Option<MixGroupWire>,
    #[serde(default)]
    music: Option<MixGroupWire>,
    #[serde(default)]
    effects: Option<MixGroupWire>,
    #[serde(default)]
    ambient: Option<MixGroupWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MixGroupWire {
    #[serde(default)]
    volume_db: f32,
    lowpass_hz: Option<f32>,
    highpass_hz: Option<f32>,
    reverb: Option<MixReverbWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MixReverbWire {
    room_size: f32,
    damping: f32,
    wet: f32,
}

impl From<MixReverbWire> for AudioReverb {
    fn from(value: MixReverbWire) -> Self {
        Self {
            room_size: value.room_size,
            damping: value.damping,
            wet: value.wet,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fades_group_volume_and_bus_effects() {
        let mix = MixSnapshot::parse(
            "fade_in = 0.25\nfade_out = 0.5\n[groups.music]\nvolume_db = -6.0\nlowpass_hz = 1200.0\n[groups.music.reverb]\nroom_size = 0.7\ndamping = 0.4\nwet = 0.2\n",
        )
        .unwrap();
        let music = mix.group(AudioGroup::Music).unwrap();
        assert_eq!(mix.fade_in, 0.25);
        assert_eq!(mix.fade_out, 0.5);
        assert_eq!(music.volume_db, -6.0);
        assert_eq!(
            music.effects,
            Some(AudioGroupEffects {
                lowpass_hz: 1200.0,
                highpass_hz: 0.0,
                reverb: Some(AudioReverb {
                    room_size: 0.7,
                    damping: 0.4,
                    wet: 0.2,
                }),
            })
        );
    }

    #[test]
    fn rejects_unknown_groups_fields_and_invalid_values() {
        for source in [
            "[groups.sfx]\nvolume_db = -6.0\n",
            "unexpected = true\n",
            "fade_in = 61.0\n",
            "[groups.master]\nvolume_db = -81.0\n",
            "[groups.effects]\nlowpass_hz = 5.0\n",
            "[groups.ambient.reverb]\nroom_size = 0.5\ndamping = 0.5\nwet = 1.5\n",
        ] {
            assert!(MixSnapshot::parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_documents_over_the_size_limit() {
        let source = " ".repeat(MAX_MIX_SNAPSHOT_BYTES + 1);
        assert!(MixSnapshot::parse(&source).unwrap_err().contains("bytes"));
    }
}
