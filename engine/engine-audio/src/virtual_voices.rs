//! Логический пул голосов и выбор слышимых голосов для микшера.

use crate::mixer::{Distances, Listener, Rolloff, VOICE_SLOTS, spatial_attenuation};
use engine_scene::VoiceId;

pub const MAX_VIRTUAL_VOICES: usize = 1024;

pub(crate) const SCHEDULE_PERIOD: std::time::Duration = std::time::Duration::from_millis(15);
pub(crate) const MAX_TRANSITIONS_PER_TICK: usize = 8;
pub(crate) const MAX_STREAM_OPENS: usize = 4;

const MIN_GAIN: f32 = 0.0001;
const RETAIN_GAIN: f32 = MIN_GAIN * 0.707_945_76;
const REPLACE_RATIO: f32 = 1.412_537_6;

#[derive(Clone, Copy)]
pub(crate) struct Candidate {
    pub voice: VoiceId,
    pub gain: f32,
    pub current: bool,
}

/// Выбирает до `VOICE_SLOTS` кандидатов: новые должны превышать −80 dB, а текущие
/// удерживаются до −83 dB и уступают место новому голосу только при разнице не менее 3 dB.
pub(crate) fn select(candidates: &[Candidate]) -> Vec<VoiceId> {
    let mut current: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|candidate| candidate.current && candidate.gain >= RETAIN_GAIN)
        .collect();
    sort_loudest(&mut current);
    current.truncate(VOICE_SLOTS);

    let mut incoming: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|candidate| !candidate.current && candidate.gain >= MIN_GAIN)
        .collect();
    sort_loudest(&mut incoming);

    let mut selected = current;
    for candidate in incoming {
        if selected.len() < VOICE_SLOTS {
            selected.push(candidate);
            continue;
        }

        let weakest_current = selected
            .iter()
            .enumerate()
            .filter(|(_, selected)| selected.current)
            .min_by(|(_, left), (_, right)| left.gain.total_cmp(&right.gain));
        if let Some((index, weakest)) = weakest_current
            && candidate.gain >= weakest.gain * REPLACE_RATIO
        {
            selected[index] = candidate;
            continue;
        }

        if let Some((index, weakest)) = selected
            .iter()
            .enumerate()
            .filter(|(_, selected)| !selected.current)
            .min_by(|(_, left), (_, right)| left.gain.total_cmp(&right.gain))
            && candidate.gain > weakest.gain
        {
            selected[index] = candidate;
        }
    }
    selected
        .into_iter()
        .map(|candidate| candidate.voice)
        .collect()
}

fn sort_loudest(candidates: &mut [Candidate]) {
    candidates.sort_by(|left, right| {
        right
            .gain
            .total_cmp(&left.gain)
            .then_with(|| left.voice.get().cmp(&right.voice.get()))
    });
}

pub(crate) fn audibility(
    emitter: [f32; 3],
    listener: Listener,
    distances: Option<Distances>,
    blend: f32,
    rolloff: Rolloff,
    linear_gain: f32,
) -> f32 {
    let attenuation = distances.map_or(1.0, |distances| {
        spatial_attenuation(emitter, listener, distances, blend, rolloff)
    });
    (attenuation * linear_gain).max(0.0)
}

pub(crate) fn envelope_gain(envelope: &[u8], frame: f64, sample_rate: u32) -> f32 {
    if envelope.is_empty() || sample_rate == 0 {
        return 1.0;
    }
    let bucket = ((frame.max(0.0) * 100.0) / f64::from(sample_rate)) as usize;
    let encoded = envelope[bucket.min(envelope.len() - 1)];
    if encoded == 0 {
        return 0.0;
    }
    let decibels = f32::from(encoded) * 0.5 - 127.5;
    10.0_f32.powf(decibels / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: u64, gain: f32, current: bool) -> Candidate {
        Candidate {
            voice: VoiceId::from_raw(id).unwrap(),
            gain,
            current,
        }
    }

    #[test]
    fn chooses_the_loudest_sixty_four_new_voices() {
        let candidates: Vec<_> = (1..=200)
            .map(|id| candidate(id, id as f32 / 200.0, false))
            .collect();
        let selected = select(&candidates);
        assert_eq!(selected.len(), VOICE_SLOTS);
        assert_eq!(selected[0], VoiceId::from_raw(200).unwrap());
        assert_eq!(selected[63], VoiceId::from_raw(137).unwrap());
    }

    #[test]
    fn retains_a_current_voice_until_a_new_voice_is_three_decibels_louder() {
        let mut full = (1..=64)
            .map(|id| candidate(id, if id == 1 { 0.2 } else { 0.5 }, true))
            .collect::<Vec<_>>();
        let below_hysteresis = candidate(65, 0.27, false);
        full.push(below_hysteresis);
        assert!(select(&full).contains(&voice_id(1)));

        full[64] = candidate(65, 0.284, false);
        let selected = select(&full);
        assert!(selected.contains(&voice_id(65)));
        assert!(!selected.contains(&voice_id(1)));
    }

    fn voice_id(id: u64) -> VoiceId {
        VoiceId::from_raw(id).unwrap()
    }

    #[test]
    fn envelope_uses_ten_millisecond_buckets() {
        let envelope = [0, 255];
        assert_eq!(envelope_gain(&envelope, 0.0, 48_000), 0.0);
        assert_eq!(envelope_gain(&envelope, 480.0, 48_000), 1.0);
    }
}
