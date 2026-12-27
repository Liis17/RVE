use super::*;
use crate::acoustic::{
    ACOUSTIC_BLOCK_FRAMES, DirectParams, MAX_STEAM_AUDIO_VOICES, ReverbIr, Spatializer,
    StatefulAcousticBackend, StatefulAcousticEvent, TestAcousticBackend,
};
use crate::stream::Frame;
use rtrb::PushError;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::Ordering as AtomicOrdering;

struct CallbackAllocator;

thread_local! {
    static TRACK_CALLBACK_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    static CALLBACK_ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static CALLBACK_ALLOCATOR: CallbackAllocator = CallbackAllocator;

unsafe impl GlobalAlloc for CallbackAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_callback_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_callback_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note_callback_allocation();
        unsafe { System.realloc(pointer, layout, size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn note_callback_allocation() {
    let tracking = TRACK_CALLBACK_ALLOCATIONS
        .try_with(Cell::get)
        .unwrap_or(false);
    if tracking {
        let _ = CALLBACK_ALLOCATIONS.try_with(|allocations| {
            allocations.set(allocations.get() + 1);
        });
    }
}

const RATE: u32 = 48_000;

fn clip(rate: u32, channels: u16, samples: Vec<f32>) -> Arc<Clip> {
    Arc::new(Clip {
        sample_rate: rate,
        channels,
        samples,
        envelope: Vec::new(),
    })
}

fn request(looping: bool) -> PlayRequest {
    PlayRequest {
        group: AudioGroup::Effects,
        volume: 1.0,
        looping,
        spatial: None,
        spatial_blend: 0.0,
        reverb_send: 0.0,
        rolloff: Rolloff::Inverse,
        pitch: 1.0,
        force_mono: false,
        fade_in: 0.0,
        stream: false,
    }
}

fn spatial_request(looping: bool) -> PlayRequest {
    PlayRequest {
        spatial: Some(Distances {
            min: 1.0,
            max: 30.0,
        }),
        spatial_blend: 1.0,
        ..request(looping)
    }
}

fn voice(id: u64) -> VoiceId {
    VoiceId::from_raw(id).expect("тестовый id ненулевой")
}

fn mixer() -> Mixer {
    Mixer::new(RATE, Arc::new(Spatial::new()))
}

fn acoustic_mixer(
    sample_rate: u32,
    generation: u64,
    spatializer: Spatializer,
) -> (
    Mixer,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, [1.0, 0.0, 0.0]);
    let (backend, calls, frames, resets) = TestAcousticBackend::new(sample_rate, generation);
    (
        Mixer::with_acoustic_backend(sample_rate, spatial, spatializer, Box::new(backend)),
        calls,
        frames,
        resets,
    )
}

fn stateful_acoustic_mixer(
    spatializer: Spatializer,
) -> (Mixer, crate::acoustic::StatefulAcousticProbe) {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, [0.0, 0.0, -3.0]);
    let (backend, probe) = StatefulAcousticBackend::new(RATE, 1);
    (
        Mixer::with_acoustic_backend(RATE, spatial, spatializer, Box::new(backend)),
        probe,
    )
}

fn play(mixer: &mut Mixer, id: u64, emitter: usize, clip: Arc<Clip>, request: PlayRequest) {
    mixer.apply(MixerCommand::Play {
        voice: voice(id),
        playback_id: PlaybackId(id),
        emitter,
        clip,
        request,
        start_frame: 0,
    });
}

fn drain(mixer: &mut Mixer) -> Vec<VoiceId> {
    let mut ids = Vec::new();
    mixer.drain_ended(|event| {
        let playback_id = match event {
            PlaybackEvent::Ended(id) | PlaybackEvent::StartRejected(id) => id,
        };
        ids.push(voice(playback_id.0));
        true
    });
    ids
}

fn render_mono(mixer: &mut Mixer, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    mixer.render(&mut out, 1);
    out
}

fn render_stereo(mixer: &mut Mixer, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    mixer.render(&mut out, 2);
    out
}

#[test]
fn one_shot_finishes_and_reports_its_voice() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.5; 300]),
        request(false),
    );
    let out = render_mono(&mut mixer, 320);
    assert!(
        out[256..300]
            .iter()
            .all(|value| (*value - 0.5).abs() < 1e-6)
    );
    assert!(out[300..].iter().all(|value| *value == 0.0));
    assert_eq!(mixer.active_voices(), 0);
    assert_eq!(drain(&mut mixer), vec![voice(1)]);
    assert!(drain(&mut mixer).is_empty());
}

#[test]
fn looping_voice_repeats_and_keeps_playing() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        2,
        3,
        clip(RATE, 1, vec![0.25, -0.25]),
        request(true),
    );
    let out = render_mono(&mut mixer, 9);
    assert!(out[0] > 0.0 && out[1] < 0.0 && out[2] > 0.0, "{out:?}");
    assert_eq!(mixer.active_voices(), 1);
    assert!(drain(&mut mixer).is_empty());
}

#[test]
fn group_and_master_volumes_multiply_voice_volume() {
    let mut mixer = mixer();
    mixer.apply(MixerCommand::SetGroupVolume {
        group: AudioGroup::Effects,
        volume: 0.5,
    });
    mixer.apply(MixerCommand::SetGroupVolume {
        group: AudioGroup::Master,
        volume: 0.5,
    });
    render_mono(&mut mixer, 256);
    assert_eq!(mixer.group_gain(AudioGroup::Effects), 0.5);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 2048]),
        request(false),
    );
    let out = render_mono(&mut mixer, 1024);
    assert!((out[1000] - 0.25).abs() < 1e-5, "{}", out[1000]);

    mixer.apply(MixerCommand::SetGroupVolume {
        group: AudioGroup::Master,
        volume: 0.0,
    });
    render_mono(&mut mixer, 256);
    let silent = render_mono(&mut mixer, 256);
    assert!(silent.iter().all(|value| value.abs() < 1e-6));
}

#[test]
fn group_and_master_volume_changes_ramp_without_sample_jumps() {
    for group in [AudioGroup::Effects, AudioGroup::Master] {
        let mut mixer = mixer();
        play(
            &mut mixer,
            1,
            0,
            clip(RATE, 1, vec![1.0; 1024]),
            request(true),
        );
        let before = render_mono(&mut mixer, 512);
        mixer.apply(MixerCommand::SetGroupVolume { group, volume: 0.0 });
        let after = render_mono(&mut mixer, 512);

        let boundary_delta = (after[0] - before[511]).abs();
        let max_delta = after
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(boundary_delta, f32::max);
        assert!(max_delta < 0.05, "{group:?} sample jump: {max_delta}");
        assert!(after[400..].iter().all(|sample| sample.abs() < 1e-6));
    }
}

#[test]
fn set_group_volume_during_snapshot_fade_keeps_filter_and_reverb_ramps() {
    let mut mixer = mixer();
    let effects = AudioGroupEffects {
        lowpass_hz: 800.0,
        highpass_hz: 100.0,
        reverb: Some(engine_scene::AudioReverb {
            room_size: 0.7,
            damping: 0.4,
            wet: 0.8,
        }),
    };
    mixer.apply(MixerCommand::SetGroupState {
        group: AudioGroup::Music,
        volume: 1.0,
        effects,
        fade_seconds: 5.0,
    });
    render_mono(&mut mixer, RATE as usize);

    let index = group_index(AudioGroup::Music);
    let remaining = mixer.buses[index].ramps_remaining();
    assert!(remaining.0 > 0 && remaining.1 > 0 && remaining.2 > 0);

    mixer.apply(MixerCommand::SetGroupState {
        group: AudioGroup::Music,
        volume: 0.5,
        effects,
        fade_seconds: 0.005,
    });

    assert_eq!(mixer.buses[index].ramps_remaining(), remaining);
}

#[test]
fn reapplying_pop_mix_targets_keeps_the_fade_and_group_gain_ramp() {
    let mut mixer = mixer();
    let snapshot_effects = AudioGroupEffects {
        lowpass_hz: 500.0,
        highpass_hz: 300.0,
        reverb: Some(engine_scene::AudioReverb {
            room_size: 0.7,
            damping: 0.4,
            wet: 0.8,
        }),
    };
    mixer.apply(MixerCommand::SetGroupState {
        group: AudioGroup::Music,
        volume: 0.2,
        effects: snapshot_effects,
        fade_seconds: 0.005,
    });
    render_mono(&mut mixer, 512);
    mixer.apply(MixerCommand::SetGroupState {
        group: AudioGroup::Music,
        volume: 1.0,
        effects: AudioGroupEffects::default(),
        fade_seconds: 2.0,
    });
    render_mono(&mut mixer, RATE as usize / 2);

    let index = group_index(AudioGroup::Music);
    let remaining = (
        mixer.group_gains[index].remaining,
        mixer.buses[index].ramps_remaining(),
    );
    let current_gain = mixer.group_gains[index].current;
    assert!(remaining.0 > 0 && remaining.1.0 > 0 && remaining.1.1 > 0 && remaining.1.2 > 0);

    mixer.apply(MixerCommand::SetGroupEffects {
        group: AudioGroup::Music,
        effects: AudioGroupEffects::default(),
    });
    mixer.apply(MixerCommand::SetGroupVolume {
        group: AudioGroup::Music,
        volume: 1.0,
    });

    assert_eq!(
        (
            mixer.group_gains[index].remaining,
            mixer.buses[index].ramps_remaining(),
        ),
        remaining
    );
    assert_eq!(mixer.group_gains[index].current, current_gain);
}

#[test]
fn master_group_voices_reach_the_output() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        sine_clip(440.0, RATE as usize),
        PlayRequest {
            group: AudioGroup::Master,
            ..request(true)
        },
    );
    let out = render_mono(&mut mixer, 512);
    assert!(out.iter().any(|sample| sample.abs() > 0.2));
}

#[test]
fn master_group_volume_is_applied_once_to_master_voices() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 2048]),
        PlayRequest {
            group: AudioGroup::Master,
            ..request(true)
        },
    );
    mixer.apply(MixerCommand::SetGroupVolume {
        group: AudioGroup::Master,
        volume: 0.5,
    });

    let out = render_mono(&mut mixer, 512);
    assert!((out[400] - 0.5).abs() < 1e-5, "{}", out[400]);
}

#[test]
fn snapshot_group_gain_and_filter_ramp_over_samples() {
    let mut mixer = mixer();
    mixer.apply(MixerCommand::SetGroupState {
        group: AudioGroup::Music,
        volume: 0.0,
        effects: effects_lowpass(120.0),
        fade_seconds: 0.02,
    });
    play(
        &mut mixer,
        1,
        0,
        sine_clip(440.0, RATE as usize),
        PlayRequest {
            group: AudioGroup::Music,
            ..request(true)
        },
    );
    let out = render_mono(&mut mixer, 1024);
    let max_delta = out
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max);
    assert!(max_delta < 0.2, "sample jump: {max_delta}");
    assert!(
        out[1000].abs() < 0.05,
        "filtered tail after fade is small: {}",
        out[1000]
    );
    assert_eq!(mixer.group_gain(AudioGroup::Music), 0.0);
}

#[test]
fn attenuation_is_full_inside_min_zero_at_max_and_beyond() {
    let distances = Distances {
        min: 2.0,
        max: 10.0,
    };
    assert_eq!(attenuation(0.0, distances), 1.0);
    assert_eq!(attenuation(2.0, distances), 1.0);
    assert!((attenuation(4.0, distances) - 0.375).abs() < 1e-6);
    assert_eq!(attenuation(10.0, distances), 0.0);
    assert_eq!(attenuation(50.0, distances), 0.0);
}

#[test]
fn spatial_voice_pans_toward_its_side_and_is_silent_past_max() {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let mut mixer = Mixer::new(RATE, Arc::clone(&spatial));

    spatial.set_emitter(0, [-5.0, 0.0, 0.0]);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 4]),
        spatial_request(true),
    );
    let left = render_stereo(&mut mixer, 64);
    let (l, r) = (left[120], left[121]);
    assert!(l > r * 2.0, "слева: l={l} r={r}");

    spatial.set_emitter(0, [5.0, 0.0, 0.0]);
    let right = render_stereo(&mut mixer, 64);
    let (l, r) = (right[120], right[121]);
    assert!(r > l * 2.0, "справа: l={l} r={r}");

    spatial.set_emitter(0, [100.0, 0.0, 0.0]);
    let far = render_stereo(&mut mixer, 512);
    assert!(far[1000..].iter().all(|value| value.abs() < 1e-5));
    assert_eq!(
        mixer.active_voices(),
        1,
        "голос дальше max остаётся активным"
    );
}

#[test]
fn spatial_emitter_at_listener_is_centred() {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([1.0, 2.0, 3.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, [1.0, 2.0, 3.0]);
    let mut mixer = Mixer::new(RATE, spatial);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 4]),
        spatial_request(true),
    );
    let out = render_stereo(&mut mixer, 64);
    assert!((out[100] - out[101]).abs() < 1e-6);
}

#[test]
fn resampling_22050_to_48000_produces_expected_frame_count() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(22_050, 1, vec![0.5; 22_050]),
        request(false),
    );
    let mut frames = 0;
    let mut block = vec![0.0; 256];
    while mixer.active_voices() > 0 && frames < 100_000 {
        mixer.render(&mut block, 1);
        frames += 256;
    }
    let expected: i64 = 48_000;
    assert!(
        (frames as i64 - expected).abs() < 256,
        "{frames} кадров, ожидалось около {expected}"
    );
}

#[test]
fn multiple_real_voices_can_share_an_emitter_slot() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        5,
        clip(RATE, 1, vec![0.5; 100_000]),
        request(true),
    );
    play(
        &mut mixer,
        2,
        5,
        clip(RATE, 1, vec![0.5; 100_000]),
        request(false),
    );
    assert!(drain(&mut mixer).is_empty());
    assert_eq!(mixer.active_voices(), 2);
}

#[test]
fn stop_fades_out_then_removes_the_voice() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 100_000]),
        request(true),
    );
    render_mono(&mut mixer, 512);
    mixer.apply(MixerCommand::Stop {
        playback_id: PlaybackId(1),
    });
    let fade = render_mono(&mut mixer, 512);
    assert!(
        fade[0] > 0.9,
        "fade начинается с текущей громкости: {}",
        fade[0]
    );
    assert!(fade[fade.len() - 1] < fade[0]);
    assert_eq!(mixer.active_voices(), 0);
    assert_eq!(drain(&mut mixer), vec![voice(1)]);
}

#[test]
fn volume_change_is_ramped_without_jumps() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 100_000]),
        request(true),
    );
    let before = render_mono(&mut mixer, 512);
    mixer.apply(MixerCommand::SetVoiceVolume {
        voice: voice(1),
        volume: 0.0,
    });
    let after = render_mono(&mut mixer, 512);
    let jump = (after[0] - before[511]).abs();
    assert!(jump < 0.05, "скачок на границе блоков: {jump}");
    let settled = render_mono(&mut mixer, 512);
    assert!(settled.iter().all(|value| value.abs() < 1e-6));
}

#[test]
fn stereo_clip_downmixes_to_mono_and_extra_channels_stay_silent() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 2, vec![1.0, 0.0, 1.0, 0.0]),
        request(false),
    );
    let mono = render_mono(&mut mixer, 2);
    assert!((mono[1] - 0.5).abs() < 1e-6, "{mono:?}");

    let mut quad_mixer = Mixer::new(RATE, Arc::new(Spatial::new()));
    play(
        &mut quad_mixer,
        1,
        0,
        clip(RATE, 2, [1.0, 0.0].repeat(8)),
        request(true),
    );
    let mut quad = vec![9.0_f32; 4 * 512];
    quad_mixer.render(&mut quad, 4);
    let frame = &quad[400 * 4..401 * 4];
    assert!((frame[0] - 1.0).abs() < 1e-6, "{frame:?}");
    assert!(frame[1].abs() < 1e-6, "{frame:?}");
    assert_eq!(frame[2], 0.0);
    assert_eq!(frame[3], 0.0);
}

#[test]
fn paused_mixer_is_silent_and_does_not_advance() {
    let ramp: Vec<f32> = (0..100_000).map(|index| index as f32 / 1000.0).collect();
    let mut mixer = mixer();
    play(&mut mixer, 1, 0, clip(RATE, 1, ramp), request(false));
    render_mono(&mut mixer, 256);
    mixer.apply(MixerCommand::SetPaused(true));
    assert!(
        render_mono(&mut mixer, 16)
            .iter()
            .all(|value| *value == 0.0)
    );
    mixer.apply(MixerCommand::SetPaused(false));
    let out = render_mono(&mut mixer, 4);
    assert!(
        (out[0] - 0.256).abs() < 1e-4,
        "пауза не должна двигать позицию: {out:?}"
    );
}

#[test]
fn ended_queue_keeps_events_until_the_sink_accepts_them() {
    let mut mixer = mixer();
    for id in 1..=3 {
        play(
            &mut mixer,
            id,
            id as usize,
            clip(RATE, 1, vec![0.1; 1]),
            request(false),
        );
    }
    render_mono(&mut mixer, 8);
    let mut attempts = Vec::new();
    mixer.drain_ended(|event| {
        let playback_id = match event {
            PlaybackEvent::Ended(id) | PlaybackEvent::StartRejected(id) => id,
        };
        attempts.push(voice(playback_id.0));
        attempts.len() < 2
    });
    assert_eq!(attempts, vec![voice(1), voice(2)]);
    assert_eq!(drain(&mut mixer), vec![voice(2), voice(3)]);
}

#[test]
fn seqlock_read_gives_up_after_bounded_attempts_while_a_write_is_open() {
    let slot = SeqSlot::<3>::new();
    slot.store_bits([1, 2, 3]);
    assert_eq!(slot.try_load_bits(), Some([1, 2, 3]));
    slot.seq
        .store(slot.seq.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    assert_eq!(slot.try_load_bits(), None);
}

#[test]
fn an_open_emitter_write_keeps_the_voice_at_its_previous_position() {
    let spatial = Arc::new(Spatial::new());
    spatial.set_emitter(0, [0.0, 0.0, 5.0]);
    let mut mixer = Mixer::new(RATE, Arc::clone(&spatial));
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 48_000]),
        spatial_request(true),
    );
    // Первый блок ещё нарастает от нуля; установившийся уровень — последний кадр.
    let before = render_mono(&mut mixer, 256);

    let seq = spatial.emitters[0].seq.load(Ordering::Relaxed);
    spatial.emitters[0].seq.store(seq + 1, Ordering::Relaxed);
    assert_eq!(spatial.emitter(0), None);
    let during = render_mono(&mut mixer, 256);

    assert!(
        during
            .iter()
            .all(|value| (value - before[255]).abs() < 1e-6),
        "громкость и панорама прежние: {during:?}"
    );
}

#[test]
fn stopped_voice_fades_out_without_a_jump_while_a_new_voice_starts_on_another_lane() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.5; 4800]),
        request(false),
    );
    let _ = render_mono(&mut mixer, 256);
    mixer.apply(MixerCommand::Stop {
        playback_id: PlaybackId(1),
    });
    play(
        &mut mixer,
        2,
        1,
        clip(RATE, 1, vec![0.0; 4800]),
        request(false),
    );

    let out = render_mono(&mut mixer, 512);
    let fade = (FADE_SECONDS * RATE as f32).ceil() as usize;
    assert!(
        (out[0] - 0.5).abs() < 1e-6,
        "первый кадр без скачка: {}",
        out[0]
    );
    let largest_step = out
        .windows(2)
        .map(|pair| (pair[0] - pair[1]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        largest_step <= 0.5 / fade as f32 + 1e-6,
        "шаг {largest_step}"
    );
    assert!(out[fade..].iter().all(|value| *value == 0.0));
    assert_eq!(drain(&mut mixer), vec![voice(1)]);
}

#[test]
fn device_output_stays_within_unit_range_and_non_finite_samples_become_silence() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 48_000]),
        request(true),
    );
    mixer.apply(MixerCommand::SetVoiceVolume {
        voice: voice(1),
        volume: 4.0,
    });
    let loud = render_mono(&mut mixer, 512);
    assert!(
        loud.iter().all(|value| (-1.0..=1.0).contains(value)),
        "{loud:?}"
    );
    assert_eq!(loud.last().copied(), Some(1.0));

    mixer.apply(MixerCommand::SetVoiceVolume {
        voice: voice(1),
        volume: f32::NAN,
    });
    let broken = render_mono(&mut mixer, 256);
    assert!(broken.iter().all(|value| *value == 0.0), "{broken:?}");
}

/// Пространственный голос с постоянным сигналом (или заданным клипом) и передним слушателем.
fn spatial_mixer(emitter: [f32; 3], blend: f32, rolloff: Rolloff, samples: Vec<f32>) -> Mixer {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, emitter);
    let mut mixer = Mixer::new(RATE, spatial);
    let request = PlayRequest {
        spatial: Some(Distances {
            min: 1.0,
            max: 30.0,
        }),
        spatial_blend: blend,
        rolloff,
        ..request(true)
    };
    play(&mut mixer, 1, 0, clip(RATE, 1, samples), request);
    mixer
}

#[test]
fn zero_blend_matches_a_plain_2d_voice_wherever_the_emitter_is() {
    let mut flat = mixer();
    play(&mut flat, 1, 0, clip(RATE, 1, vec![1.0; 4]), request(true));
    let mut blended = spatial_mixer([-5.0, 0.0, 0.0], 0.0, Rolloff::Inverse, vec![1.0; 4]);
    let a = render_stereo(&mut flat, 256);
    let b = render_stereo(&mut blended, 256);
    assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6));
}

#[test]
fn half_blend_pans_less_than_full_blend() {
    let mut full = spatial_mixer([-5.0, 0.0, 0.0], 1.0, Rolloff::Inverse, vec![1.0; 4]);
    let mut half = spatial_mixer([-5.0, 0.0, 0.0], 0.5, Rolloff::Inverse, vec![1.0; 4]);
    let f = render_stereo(&mut full, 128);
    let h = render_stereo(&mut half, 128);
    // Полная панорама: правый канал молчит. Смесь 0.5: правый канал звучит, но тише левого.
    assert!(f[241].abs() < 1e-6, "полная панорама: правый {}", f[241]);
    let ratio = h[241] / h[240];
    assert!(
        ratio > 0.2 && ratio < 0.8,
        "смесь 0.5 даёт соотношение {ratio}"
    );
}

#[test]
fn sound_behind_the_listener_is_quieter_and_darker() {
    // Слушатель смотрит в -Z: излучатель на +Z находится за спиной на том же расстоянии.
    let rms = |emitter: [f32; 3], samples: Vec<f32>| {
        let mut mixer = spatial_mixer(emitter, 1.0, Rolloff::Inverse, samples);
        let out = render_stereo(&mut mixer, 2048);
        let tail = &out[1024..];
        (tail.iter().map(|value| value * value).sum::<f32>() / tail.len() as f32).sqrt()
    };
    let front = [0.0, 0.0, -5.0];
    let behind = [0.0, 0.0, 5.0];
    let steady_front = rms(front, vec![1.0; 4]);
    let steady_behind = rms(behind, vec![1.0; 4]);
    assert!(
        steady_behind < steady_front * 0.8,
        "за спиной тише: {steady_behind} >= {steady_front}"
    );

    // Высокая частота (Найквист) гасится фильтром за спиной сильнее, чем постоянный сигнал.
    let high = vec![1.0, -1.0];
    let front_high = rms(front, high.clone());
    let behind_high = rms(behind, high);
    assert!(
        behind_high < front_high * 0.5,
        "за спиной не приглушено: {behind_high} >= {front_high}"
    );
}

#[test]
fn mono_output_mixes_both_channels_to_the_same_value() {
    let stereo = || clip(RATE, 2, [1.0f32, 0.0].repeat(8));
    let mut normal = mixer();
    play(&mut normal, 1, 0, stereo(), request(true));
    let apart = render_stereo(&mut normal, 64);
    assert!(
        apart
            .chunks(2)
            .any(|frame| (frame[0] - frame[1]).abs() > 1e-3)
    );

    let mut mono = mixer();
    mono.apply(MixerCommand::SetMonoOutput(true));
    play(&mut mono, 1, 0, stereo(), request(true));
    let together = render_stereo(&mut mono, 64);
    assert!(
        together
            .chunks(2)
            .all(|frame| (frame[0] - frame[1]).abs() < 1e-6)
    );
    assert!(together[100] > 0.0, "звук не должен пропасть при сведении");
}

#[test]
fn force_mono_collapses_one_stereo_voice_only() {
    let stereo = clip(RATE, 2, [1.0f32, 0.0].repeat(8));
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        stereo,
        PlayRequest {
            force_mono: true,
            ..request(true)
        },
    );
    let out = render_stereo(&mut mixer, 64);
    assert!(
        out.chunks(2)
            .all(|frame| (frame[0] - frame[1]).abs() < 1e-6)
    );
}

#[test]
fn pitch_scales_playback_speed_and_invalid_pitch_plays_at_normal_speed() {
    let ten = || clip(RATE, 1, vec![0.5; 10]);
    let pitched = |pitch: f32| PlayRequest {
        pitch,
        ..request(false)
    };

    let mut fast = mixer();
    play(&mut fast, 1, 0, ten(), pitched(2.0));
    render_mono(&mut fast, 6);
    assert_eq!(
        drain(&mut fast),
        vec![voice(1)],
        "вдвое быстрее: 10 кадров за 5"
    );

    let mut normal = mixer();
    play(&mut normal, 1, 0, ten(), pitched(1.0));
    render_mono(&mut normal, 6);
    assert!(drain(&mut normal).is_empty());

    // NaN не должен сделать шаг бесконечным: голос завершается за длину клипа.
    let mut broken = mixer();
    play(&mut broken, 1, 0, ten(), pitched(f32::NAN));
    render_mono(&mut broken, 12);
    assert_eq!(drain(&mut broken), vec![voice(1)]);
}

#[test]
fn linear_rolloff_reaches_silence_at_max_and_differs_from_inverse() {
    let distances = Distances {
        min: 1.0,
        max: 30.0,
    };
    assert_eq!(linear_attenuation(1.0, distances), 1.0);
    assert!((linear_attenuation(15.5, distances) - 0.5).abs() < 1e-6);
    assert_eq!(linear_attenuation(30.0, distances), 0.0);
    assert!((attenuation(15.5, distances) - linear_attenuation(15.5, distances)).abs() > 0.1);
}

/// Стерео-клип `[1, 0]` с излучателем в 1 м прямо перед слушателем: панорама нулевая, затухания нет.
fn stereo_front_mixer(blend: f32) -> Mixer {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, [0.0, 0.0, -1.0]);
    let mut mixer = Mixer::new(RATE, spatial);
    let request = PlayRequest {
        spatial: Some(Distances {
            min: 1.0,
            max: 30.0,
        }),
        spatial_blend: blend,
        ..request(true)
    };
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 2, [1.0, 0.0].repeat(8)),
        request,
    );
    mixer
}

/// Разность левого и правого каналов в последнем кадре блока (голос уже вышел на целевую громкость).
fn last_channel_difference(mixer: &mut Mixer) -> f32 {
    let out = render_stereo(mixer, 256);
    out[out.len() - 2] - out[out.len() - 1]
}

#[test]
fn spatial_blend_mixes_toward_mono_instead_of_switching_at_any_positive_value() {
    let stereo = last_channel_difference(&mut stereo_front_mixer(0.0));
    let half = last_channel_difference(&mut stereo_front_mixer(0.5));
    let full = last_channel_difference(&mut stereo_front_mixer(1.0));
    assert!(stereo > 0.1, "стерео-разность потеряна: {stereo}");
    assert!(full.abs() < 1e-4, "полный blend должен быть моно: {full}");
    // Прежнее жёсткое переключение давало при blend 0.5 моно (разность 0); плавное сведение
    // сохраняет часть стерео и уменьшает её относительно 2D.
    assert!(
        half > 0.2 * stereo && half < 0.9 * stereo,
        "blend 0.5 должен частично сводить стерео: {half} при 2D {stereo}"
    );
}

#[test]
fn lowpass_recovers_when_its_state_becomes_non_finite() {
    let mut mixer = spatial_mixer([0.0, 0.0, 5.0], 1.0, Rolloff::Inverse, vec![1.0; 4]);
    // Излучатель за спиной: low-pass активен (alpha < 1), поэтому испорченное состояние
    // продолжило бы распространяться NaN-ом, если его не сбросить.
    let voice = mixer.voices[0].as_mut().expect("голос играет");
    voice.lowpass = [f32::NAN, f32::INFINITY];
    let out = render_stereo(&mut mixer, 512);
    assert!(out.iter().all(|value| value.is_finite()), "{out:?}");
    let tail = render_stereo(&mut mixer, 512);
    assert!(tail.iter().all(|value| value.is_finite()));
    assert!(
        tail.iter().any(|value| value.abs() > 1e-3),
        "голос замолчал"
    );
}

fn effects_lowpass(hz: f32) -> AudioGroupEffects {
    AudioGroupEffects {
        lowpass_hz: hz,
        ..AudioGroupEffects::default()
    }
}

fn sine_clip(frequency: f32, frames: usize) -> Arc<Clip> {
    let samples = (0..frames)
        .map(|index| (2.0 * std::f32::consts::PI * frequency * index as f32 / RATE as f32).sin())
        .collect();
    clip(RATE, 1, samples)
}

fn peak(values: &[f32]) -> f32 {
    values
        .iter()
        .fold(0.0f32, |peak, value| peak.max(value.abs()))
}

#[test]
fn virtualized_voice_fades_out_in_a_tail_instead_of_being_cut() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.5; 100_000]),
        request(false),
    );
    let _ = render_mono(&mut mixer, 256);
    // Виртуализация освобождает физический голос, а хвост доживает в отдельном пуле.
    mixer.apply(MixerCommand::Virtualize {
        playback_id: PlaybackId(1),
    });
    play(
        &mut mixer,
        2,
        0,
        clip(RATE, 1, vec![0.0; 100_000]),
        request(false),
    );
    assert_eq!(
        drain(&mut mixer),
        Vec::<VoiceId>::new(),
        "событие приходит только после затухания хвоста"
    );
    assert_eq!(mixer.fading_tails(), 1);

    let out = render_mono(&mut mixer, 512);
    let fade = (FADE_SECONDS * RATE as f32).ceil() as usize;
    assert!((out[0] - 0.5).abs() < 1e-6, "без обрыва: {}", out[0]);
    let largest_step = out
        .windows(2)
        .map(|pair| (pair[0] - pair[1]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        largest_step <= 0.5 / fade as f32 + 1e-6,
        "шаг {largest_step}"
    );
    assert!(out[fade..].iter().all(|value| *value == 0.0));
    assert_eq!(mixer.fading_tails(), 0);
    assert_eq!(mixer.active_voices(), 1, "новый голос звучит дальше");
    assert_eq!(
        drain(&mut mixer),
        vec![voice(1)],
        "хвост завершается один раз"
    );
}

#[test]
fn fade_in_ramps_from_silence_to_full_volume_over_its_duration() {
    let mut mixer = mixer();
    // Длиннее блока 256 кадров, в котором громкость голоса сглаживается от нуля.
    let seconds = 0.05;
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 100_000]),
        PlayRequest {
            fade_in: seconds,
            ..request(false)
        },
    );
    let frames = (seconds * RATE as f32).ceil() as usize;
    let out = render_mono(&mut mixer, frames * 2);
    assert_eq!(out[0], 0.0, "первый кадр тихий");
    assert!(
        (out[frames / 2] - 0.5).abs() < 0.01,
        "середина: {}",
        out[frames / 2]
    );
    assert!(
        out.windows(2).all(|pair| pair[1] >= pair[0] - 1e-6),
        "рост без провалов"
    );
    assert!((out[frames + 1] - 1.0).abs() < 1e-6);
}

#[test]
fn fade_out_on_request_lasts_its_duration_and_short_values_use_the_default() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 200_000]),
        request(true),
    );
    let _ = render_mono(&mut mixer, 256);
    mixer.apply(MixerCommand::FadeOut {
        playback_id: PlaybackId(1),
        seconds: 0.05,
    });
    let frames = (0.05 * RATE as f32).ceil() as usize;
    let out = render_mono(&mut mixer, frames + 256);
    assert!(
        (out[frames / 2] - 0.5).abs() < 0.01,
        "середина: {}",
        out[frames / 2]
    );
    assert!(out[frames - 1] > 0.0);
    assert!(out[frames..].iter().all(|value| *value == 0.0));
    assert_eq!(drain(&mut mixer), vec![voice(1)]);

    play(
        &mut mixer,
        2,
        0,
        clip(RATE, 1, vec![1.0; 200_000]),
        request(true),
    );
    mixer.apply(MixerCommand::FadeOut {
        playback_id: PlaybackId(2),
        seconds: 0.0,
    });
    let out = render_mono(&mut mixer, 512);
    let default = (FADE_SECONDS * RATE as f32).ceil() as usize;
    assert!(out[default..].iter().all(|value| *value == 0.0));
}

#[test]
fn a_second_stop_can_shorten_a_fade_but_never_extend_it() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 200_000]),
        request(true),
    );
    mixer.apply(MixerCommand::Stop {
        playback_id: PlaybackId(1),
    });
    mixer.apply(MixerCommand::FadeOut {
        playback_id: PlaybackId(1),
        seconds: 1.0,
    });
    let out = render_mono(&mut mixer, 1024);
    let default = (FADE_SECONDS * RATE as f32).ceil() as usize;
    assert!(out[default..].iter().all(|value| *value == 0.0));
    assert_eq!(drain(&mut mixer), vec![voice(1)]);
}

#[test]
fn group_lowpass_filters_only_its_own_group() {
    let mut mixer = mixer();
    mixer.apply(MixerCommand::SetGroupEffects {
        group: AudioGroup::Effects,
        effects: effects_lowpass(300.0),
    });
    play(&mut mixer, 1, 0, sine_clip(6000.0, 48_000), request(true));
    let filtered = render_mono(&mut mixer, 4800);
    assert!(
        peak(&filtered[2400..]) < 0.05,
        "{}",
        peak(&filtered[2400..])
    );

    let mut mixer = super::Mixer::new(RATE, Arc::new(Spatial::new()));
    mixer.apply(MixerCommand::SetGroupEffects {
        group: AudioGroup::Effects,
        effects: effects_lowpass(300.0),
    });
    play(
        &mut mixer,
        1,
        0,
        sine_clip(6000.0, 48_000),
        PlayRequest {
            group: AudioGroup::Music,
            ..request(true)
        },
    );
    let untouched = render_mono(&mut mixer, 4800);
    assert!(peak(&untouched[2400..]) > 0.9);
}

#[test]
fn master_effects_process_the_whole_mix_and_reset_turns_them_off() {
    let mut mixer = mixer();
    mixer.apply(MixerCommand::SetGroupEffects {
        group: AudioGroup::Master,
        effects: effects_lowpass(300.0),
    });
    play(
        &mut mixer,
        1,
        0,
        sine_clip(6000.0, 96_000),
        PlayRequest {
            group: AudioGroup::Ambient,
            ..request(true)
        },
    );
    let filtered = render_mono(&mut mixer, 4800);
    assert!(peak(&filtered[2400..]) < 0.05);
    mixer.apply(MixerCommand::SetGroupEffects {
        group: AudioGroup::Master,
        effects: AudioGroupEffects::default(),
    });
    let restored = render_mono(&mut mixer, 4800);
    assert!(peak(&restored[2400..]) > 0.9);
}

#[test]
fn group_reverb_keeps_sounding_after_the_voice_ends() {
    let mut mixer = mixer();
    mixer.apply(MixerCommand::SetGroupEffects {
        group: AudioGroup::Effects,
        effects: AudioGroupEffects {
            reverb: Some(engine_scene::AudioReverb {
                room_size: 0.8,
                damping: 0.2,
                wet: 1.0,
            }),
            ..AudioGroupEffects::default()
        },
    });
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![1.0; 256]),
        request(false),
    );
    let _ = render_mono(&mut mixer, 512);
    assert_eq!(drain(&mut mixer), vec![voice(1)]);
    let tail = render_mono(&mut mixer, 4800);
    assert!(peak(&tail) > 0.0, "хвост реверберации звучит без голосов");
}

#[test]
fn acoustic_fifo_is_continuous_across_callback_sizes_and_processes_256_frame_blocks() {
    let (mut whole, whole_calls, whole_frames, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    let clip = clip(RATE, 1, vec![0.25; 4096]);
    play(&mut whole, 1, 0, Arc::clone(&clip), spatial_request(true));
    let expected = render_stereo(&mut whole, 512);
    assert_eq!(whole_calls.load(AtomicOrdering::Relaxed), 2);
    assert_eq!(
        whole_frames.load(AtomicOrdering::Relaxed),
        ACOUSTIC_BLOCK_FRAMES
    );

    let (mut split, split_calls, split_frames, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(&mut split, 1, 0, clip, spatial_request(true));
    let mut actual = Vec::with_capacity(1024);
    for frames in [13, 91, 152, 1, 255] {
        let mut callback = vec![0.0; frames * 2];
        split.render_with_commands(&mut callback, 2, |_| {});
        actual.extend_from_slice(&callback);
    }
    assert_eq!(actual, expected);
    assert_eq!(split_calls.load(AtomicOrdering::Relaxed), 2);
    assert_eq!(
        split_frames.load(AtomicOrdering::Relaxed),
        ACOUSTIC_BLOCK_FRAMES
    );
}

#[test]
fn mixer_without_acoustic_backend_keeps_its_legacy_sample_output() {
    let mut mixer = mixer();
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 2, vec![0.2, -0.4, 0.6, 0.0, -0.2, 0.4]),
        PlayRequest {
            group: AudioGroup::Master,
            ..request(false)
        },
    );
    let output = render_stereo(&mut mixer, 3);
    let first_gain = 1.0 / 3.0;
    let second_gain = 2.0 / 3.0;
    let expected = [
        0.2 * first_gain,
        -0.4 * first_gain,
        0.6 * second_gain,
        0.0,
        -0.2,
        0.4,
    ];
    assert_eq!(output, expected);
}

#[test]
fn acoustic_render_does_not_allocate_in_the_callback_path() {
    let (mut mixer, _, _, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.25; 4096]),
        spatial_request(true),
    );
    let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(false));
    CALLBACK_ALLOCATIONS.with(|allocations| allocations.set(0));
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(true));
    mixer.render_with_commands(&mut output, 2, |_| {});
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(false));
    let allocations = CALLBACK_ALLOCATIONS.with(Cell::get);
    assert_eq!(allocations, 0);
}

#[test]
fn acoustic_one_shot_end_is_reported_when_its_last_fifo_sample_is_consumed() {
    let (mut mixer, _, _, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.4, 0.3, 0.2]),
        spatial_request(false),
    );
    let mut frame = [0.0; 2];
    let mut ended = 0;
    for expected in [0, 0, 1] {
        mixer.render_with_commands(&mut frame, 2, |_| {});
        mixer.drain_ended(|event| {
            assert_eq!(event, PlaybackEvent::Ended(PlaybackId(1)));
            ended += 1;
            true
        });
        assert_eq!(ended, expected);
    }
}

#[test]
fn pause_and_stop_preserve_fifo_end_timing_and_reused_slots_reset_dsp() {
    let (mut paused, _, _, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(
        &mut paused,
        1,
        0,
        clip(RATE, 1, vec![0.4, 0.3, 0.2]),
        spatial_request(false),
    );
    paused.apply(MixerCommand::SetPaused(true));
    for frames in [13, 91, ACOUSTIC_BLOCK_FRAMES - 104] {
        let mut output = vec![1.0; frames * 2];
        paused.render_with_commands(&mut output, 2, |_| {});
        assert!(output.iter().all(|sample| *sample == 0.0));
    }
    assert_eq!(drain(&mut paused), Vec::<VoiceId>::new());
    paused.apply(MixerCommand::SetPaused(false));
    for expected_ended in [false, false, true] {
        let mut frame = [0.0; 2];
        paused.render_with_commands(&mut frame, 2, |_| {});
        let ended = drain(&mut paused);
        assert_eq!(ended == vec![voice(1)], expected_ended);
    }

    let (mut stopped, _, _, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(
        &mut stopped,
        2,
        0,
        clip(RATE, 1, vec![0.4]),
        spatial_request(true),
    );
    let mut warm = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    stopped.render_with_commands(&mut warm, 2, |_| {});
    stopped.apply(MixerCommand::Stop {
        playback_id: PlaybackId(2),
    });
    let mut fade = Vec::with_capacity(stopped.fade_frames as usize * 2);
    for frames in [37, 79, stopped.fade_frames as usize - 116] {
        let mut callback = vec![0.0; frames * 2];
        stopped.render_with_commands(&mut callback, 2, |_| {});
        fade.extend_from_slice(&callback);
    }
    assert_eq!(drain(&mut stopped), vec![voice(2)]);
    let fade_right: Vec<_> = fade
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| frame[1])
        .collect();
    let largest_step = fade_right
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(largest_step < 0.01, "stop fade click: {largest_step}");

    let (mut reused, _, _, resets) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(
        &mut reused,
        3,
        0,
        clip(RATE, 1, vec![0.4, 0.3, 0.2]),
        spatial_request(false),
    );
    let mut first_part = [0.0; 6];
    reused.render_with_commands(&mut first_part, 2, |_| {});
    let last_old_sample = first_part[5];
    assert_eq!(drain(&mut reused), vec![voice(3)]);
    let command_clip = clip(RATE, 1, vec![0.25; 1024]);
    let mut pending = Some(MixerCommand::Play {
        voice: voice(4),
        playback_id: PlaybackId(4),
        emitter: 0,
        clip: command_clip,
        request: spatial_request(true),
        start_frame: 0,
    });
    let mut fifo_rest = [0.0; (ACOUSTIC_BLOCK_FRAMES - 3) * 2];
    reused.render_with_commands(&mut fifo_rest, 2, |_| {
        if let Some(command) = pending.take() {
            unreachable!("FIFO still contains rendered samples: {command:?}");
        }
    });
    assert_eq!(resets.load(AtomicOrdering::Relaxed), 2);
    let mut one_frame = [0.0; 2];
    reused.render_with_commands(&mut one_frame, 2, |mixer| {
        if let Some(command) = pending.take() {
            mixer.apply(command);
        }
    });
    assert_eq!(resets.load(AtomicOrdering::Relaxed), 4);
    assert!(
        (one_frame[1] - last_old_sample).abs() < 0.01,
        "slot reuse click: old={last_old_sample}, new={}",
        one_frame[1]
    );
}

#[test]
fn switching_spatializer_crossfades_for_one_block() {
    let (mut mixer, calls, _, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.4; 4096]),
        spatial_request(true),
    );
    let before = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let mut command = Some(MixerCommand::SetSpatializer(Spatializer::Panning));
    let after = {
        let mut output = vec![0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        mixer.render_with_commands(&mut output, 2, |mixer| {
            if let Some(command) = command.take() {
                mixer.apply(command);
            }
        });
        output
    };
    let jump = (before[before.len() - 1] - after[1]).abs();
    assert!(
        jump < 0.01,
        "first sample after mode change jumped by {jump}"
    );
    assert_eq!(calls.load(AtomicOrdering::Relaxed), 3);
}

#[test]
fn spatializer_change_back_before_the_block_cancels_the_crossfade() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.4; 4096]),
        spatial_request(true),
    );
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    probe.clear_events();

    mixer.apply(MixerCommand::SetSpatializer(Spatializer::Panning));
    mixer.apply(MixerCommand::SetSpatializer(Spatializer::Hrtf));
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);

    assert_eq!(mixer.previous_spatializer, Spatializer::Hrtf);
    assert_eq!(mixer.spatializer_crossfade, 0);
    assert!(probe.events().contains(&StatefulAcousticEvent::Process(
        0,
        Spatializer::Hrtf,
        [0.0, 0.0, -1.0],
    )));
    assert!(
        !probe
            .events()
            .iter()
            .any(|event| matches!(event, StatefulAcousticEvent::ProcessPair(..)))
    );
}

#[test]
fn spatializer_switch_does_not_jump_for_a_rear_source_at_half_blend() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    mixer.spatial.set_emitter(0, [0.0, 0.0, 5.0]);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.4; ACOUSTIC_BLOCK_FRAMES * 8]),
        PlayRequest {
            spatial_blend: 0.5,
            ..spatial_request(true)
        },
    );
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES * 3);
    let before = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let direct_before = probe.direct_applications();
    mixer.apply(MixerCommand::SetSpatializer(Spatializer::Panning));
    let after = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);

    let jump = (before[before.len() - 2] - after[0])
        .abs()
        .max((before[before.len() - 1] - after[1]).abs());
    assert!(jump < 0.01, "rear mode transition jumped by {jump}");
    assert_eq!(probe.direct_applications(), direct_before + 2);
}

#[test]
fn previous_spatializer_keeps_processing_its_own_input_during_a_transition() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    mixer.spatial.set_emitter(0, [0.0, 0.0, 5.0]);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.4; ACOUSTIC_BLOCK_FRAMES * 8]),
        PlayRequest {
            spatial_blend: 0.5,
            ..spatial_request(true)
        },
    );
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES * 3);
    let steady_hrtf_input = probe.last_direct_input(Spatializer::Hrtf);
    mixer.apply(MixerCommand::SetSpatializer(Spatializer::Panning));
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);

    let previous_input = probe.last_direct_input(Spatializer::Hrtf);
    assert!(
        (previous_input - steady_hrtf_input).abs() < 1e-6,
        "HRTF received {previous_input} during the transition instead of its own {steady_hrtf_input}"
    );
}

#[test]
fn spatializer_switch_does_not_jump_for_stereo_dry_at_half_blend() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    mixer.spatial.set_emitter(0, [0.0, 0.0, 1.0]);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 2, [0.4, 0.0].repeat(ACOUSTIC_BLOCK_FRAMES * 8)),
        PlayRequest {
            spatial_blend: 0.5,
            ..spatial_request(true)
        },
    );
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES * 3);
    let before = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let direct_before = probe.direct_applications();
    mixer.apply(MixerCommand::SetSpatializer(Spatializer::Panning));
    let after = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);

    let jump = (before[before.len() - 2] - after[0])
        .abs()
        .max((before[before.len() - 1] - after[1]).abs());
    assert!(jump < 0.01, "stereo dry transition jumped by {jump}");
    assert_eq!(probe.direct_applications(), direct_before + 2);
}

#[test]
fn hrtf_voice_selection_ignores_rear_attenuation_but_panning_selection_uses_it() {
    for (spatializer, rear_selected) in [(Spatializer::Hrtf, true), (Spatializer::Panning, false)] {
        let (mut mixer, _) = stateful_acoustic_mixer(spatializer);
        let clip = clip(RATE, 1, vec![0.25; ACOUSTIC_BLOCK_FRAMES * 2]);
        for id in 0..MAX_STEAM_AUDIO_VOICES + 1 {
            let rear = id == MAX_STEAM_AUDIO_VOICES;
            mixer.spatial.set_emitter(
                id,
                if rear {
                    [0.0, 0.0, 1.0]
                } else {
                    [0.0, 0.0, -1.0]
                },
            );
            play(
                &mut mixer,
                id as u64 + 1,
                id,
                Arc::clone(&clip),
                PlayRequest {
                    volume: if rear { 1.0 } else { 0.8 },
                    ..spatial_request(true)
                },
            );
        }

        let listener = mixer.spatial.listener().expect("listener is configured");
        let (selected, _) = mixer.select_acoustic_voices(listener);
        assert_eq!(selected[MAX_STEAM_AUDIO_VOICES], rear_selected);
    }
}

#[test]
fn a_never_rendered_voice_starts_directly_on_the_acoustic_route() {
    let mut initial = stateful_acoustic_mixer(Spatializer::Hrtf).0;
    let mut already_selected = stateful_acoustic_mixer(Spatializer::Hrtf).0;
    initial.spatial.set_emitter(0, [0.0, 0.0, 5.0]);
    already_selected.spatial.set_emitter(0, [0.0, 0.0, 5.0]);
    let request = spatial_request(true);
    let source = clip(RATE, 1, vec![0.25; ACOUSTIC_BLOCK_FRAMES * 2]);
    play(&mut initial, 1, 0, Arc::clone(&source), request);
    play(&mut already_selected, 1, 0, source, request);
    already_selected.voices[0]
        .as_mut()
        .expect("voice starts in the first lane")
        .acoustic_selected = true;

    let first_render = render_stereo(&mut initial, ACOUSTIC_BLOCK_FRAMES);
    let reference = render_stereo(&mut already_selected, ACOUSTIC_BLOCK_FRAMES);

    assert!(
        first_render
            .iter()
            .zip(reference)
            .all(|(actual, expected)| (actual - expected).abs() < 1e-6)
    );
}

#[test]
fn panning_half_blend_keeps_the_original_stereo_dry_share() {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, [1.0, 0.0, 0.0]);
    let (backend, _, _, _) = TestAcousticBackend::new(RATE, 1);
    let mut mixer =
        Mixer::with_acoustic_backend(RATE, spatial, Spatializer::Panning, Box::new(backend));
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 2, [1.0, 0.0].repeat(ACOUSTIC_BLOCK_FRAMES * 2)),
        PlayRequest {
            spatial_blend: 0.5,
            ..spatial_request(true)
        },
    );

    let output = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let left = output[output.len() - 2];
    let right = output[output.len() - 1];
    assert!((left - 0.5).abs() < 1e-5, "dry left channel was {left}");
    assert!(
        (right - 0.25).abs() < 1e-5,
        "spatial right channel was {right}"
    );
}

#[test]
fn dry_share_lowpass_keeps_its_own_state_apart_from_the_panning_share() {
    let (mut mixer, _) = stateful_acoustic_mixer(Spatializer::Panning);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 2, [1.0, 0.0].repeat(ACOUSTIC_BLOCK_FRAMES)),
        PlayRequest {
            spatial_blend: 0.5,
            ..spatial_request(true)
        },
    );
    let voice = mixer.voices[0]
        .as_mut()
        .expect("voice starts in the first lane");
    let mut settled = (0.0, 0.0);
    for _ in 0..1000 {
        settled = voice.lowpass_step_pair(0, 1.0, 0.75, 0.5);
    }

    assert!(
        (settled.0 - 1.0).abs() < 1e-4,
        "dry settled at {}",
        settled.0
    );
    assert!(
        (settled.1 - 0.75).abs() < 1e-4,
        "panning settled at {}",
        settled.1
    );
}

#[test]
fn acoustic_directions_use_steam_audio_right_handed_listener_axes() {
    for (id, emitter, axis) in [
        (201, [0.0, 0.0, -3.0], 2),
        (202, [0.0, 0.0, 3.0], 2),
        (203, [0.0, 2.0, 0.0], 1),
        (204, [2.0, 0.0, 0.0], 0),
    ] {
        let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
        mixer.spatial.set_emitter(0, emitter);
        play(
            &mut mixer,
            id,
            0,
            clip(RATE, 1, vec![0.25; ACOUSTIC_BLOCK_FRAMES * 2]),
            spatial_request(true),
        );
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        let direction = probe
            .events()
            .into_iter()
            .find_map(|event| match event {
                StatefulAcousticEvent::Process(_, _, direction)
                | StatefulAcousticEvent::ProcessPair(_, _, _, direction) => Some(direction),
                _ => None,
            })
            .expect("selected spatial voice reaches the acoustic backend");
        if id == 201 {
            assert!(direction[axis] < -0.99, "front direction was {direction:?}");
        } else {
            assert!(direction[axis] > 0.99, "direction was {direction:?}");
        }
    }
}

#[test]
fn acoustic_selection_uses_hysteresis_and_crossfades_the_32_voice_boundary() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    let clip = clip(RATE, 1, vec![0.1; ACOUSTIC_BLOCK_FRAMES * 8]);
    for id in 1..=MAX_STEAM_AUDIO_VOICES + 1 {
        play(
            &mut mixer,
            id as u64,
            0,
            Arc::clone(&clip),
            PlayRequest {
                volume: if id <= MAX_STEAM_AUDIO_VOICES {
                    1.0
                } else {
                    0.99
                },
                ..spatial_request(true)
            },
        );
    }
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);

    probe.clear_events();
    mixer.apply(MixerCommand::SetVoiceVolume {
        voice: voice(MAX_STEAM_AUDIO_VOICES as u64),
        volume: 0.95,
    });
    mixer.apply(MixerCommand::SetVoiceVolume {
        voice: voice(MAX_STEAM_AUDIO_VOICES as u64 + 1),
        volume: 1.0,
    });
    let stable = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let stable_slots: Vec<_> = probe
        .events()
        .into_iter()
        .filter_map(|event| match event {
            StatefulAcousticEvent::Process(slot, _, _) => Some(slot),
            _ => None,
        })
        .collect();
    assert!(stable_slots.contains(&(MAX_STEAM_AUDIO_VOICES - 1)));
    assert!(!stable_slots.contains(&(MAX_STEAM_AUDIO_VOICES)));

    probe.clear_events();
    mixer.apply(MixerCommand::SetVoiceVolume {
        voice: voice(MAX_STEAM_AUDIO_VOICES as u64 + 1),
        volume: 1.2,
    });
    let changed = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let jump = (stable[stable.len() - 1] - changed[1]).abs();
    assert!(jump < 0.1, "route change clicked by {jump}");
    let transition_slots: Vec<_> = probe
        .events()
        .into_iter()
        .filter_map(|event| match event {
            StatefulAcousticEvent::Process(slot, _, _) => Some(slot),
            _ => None,
        })
        .collect();
    assert!(transition_slots.contains(&(MAX_STEAM_AUDIO_VOICES - 1)));
    assert!(transition_slots.contains(&(MAX_STEAM_AUDIO_VOICES)));
    assert!(probe.events().contains(&StatefulAcousticEvent::ResetEffect(
        MAX_STEAM_AUDIO_VOICES,
        Spatializer::Hrtf,
    )));

    probe.clear_events();
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let settled_slots: Vec<_> = probe
        .events()
        .into_iter()
        .filter_map(|event| match event {
            StatefulAcousticEvent::Process(slot, _, _) => Some(slot),
            _ => None,
        })
        .collect();
    assert!(!settled_slots.contains(&(MAX_STEAM_AUDIO_VOICES - 1)));
    assert!(settled_slots.contains(&(MAX_STEAM_AUDIO_VOICES)));
}

#[test]
fn virtualized_voice_keeps_its_dsp_slot_until_its_fade_out_finishes() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    play(
        &mut mixer,
        301,
        0,
        clip(RATE, 1, vec![0.5; ACOUSTIC_BLOCK_FRAMES * 4]),
        spatial_request(true),
    );
    let before = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let dsp_slot = mixer.voices[0].as_ref().unwrap().dsp_slot;
    probe.clear_events();
    mixer.apply(MixerCommand::Virtualize {
        playback_id: PlaybackId(301),
    });
    let tail = mixer.tails[0].as_ref().unwrap();
    assert_eq!(tail.dsp_slot, dsp_slot);

    play(
        &mut mixer,
        302,
        0,
        clip(RATE, 1, vec![0.0; ACOUSTIC_BLOCK_FRAMES * 4]),
        spatial_request(true),
    );
    let new_slot = mixer.voices[0].as_ref().unwrap().dsp_slot;
    assert_ne!(new_slot, dsp_slot, "a live tail retains DSP slot ownership");

    let after = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let jump = (before[before.len() - 1] - after[1]).abs();
    assert!(
        jump < 0.02,
        "virtualization reset the fade-out DSP by {jump}"
    );
    assert!(probe.events().contains(&StatefulAcousticEvent::Process(
        dsp_slot,
        Spatializer::Hrtf,
        [0.0, 0.0, -1.0],
    )));
    assert!(
        probe
            .events()
            .contains(&StatefulAcousticEvent::ResetSlot(new_slot))
    );
}

#[test]
fn spatializer_switches_reset_the_incoming_effect_and_apply_direct_per_mode() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    play(
        &mut mixer,
        401,
        0,
        clip(RATE, 1, vec![0.4; ACOUSTIC_BLOCK_FRAMES * 8]),
        spatial_request(true),
    );
    let mut previous = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let dsp_slot = mixer.voices[0].as_ref().unwrap().dsp_slot;

    for spatializer in [
        Spatializer::Panning,
        Spatializer::Hrtf,
        Spatializer::Panning,
    ] {
        let calls_before = probe.direct_applications();
        probe.clear_events();
        mixer.apply(MixerCommand::SetSpatializer(spatializer));
        let current = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        let jump = (previous[previous.len() - 1] - current[1]).abs();
        assert!(jump < 0.02, "spatializer switch clicked by {jump}");
        let events = probe.events();
        assert!(events.contains(&StatefulAcousticEvent::ResetEffect(dsp_slot, spatializer,)));
        assert!(events.iter().any(|event| matches!(
            event,
            StatefulAcousticEvent::ProcessPair(_, _, current, _) if *current == spatializer
        )));
        assert_eq!(probe.direct_applications(), calls_before + 2);
        previous = current;
    }
}

#[test]
fn hrtf_does_not_apply_the_builtin_rear_filter_or_attenuation() {
    let energy_at = |emitter: [f32; 3]| {
        let (mut mixer, _) = stateful_acoustic_mixer(Spatializer::Hrtf);
        mixer.spatial.set_emitter(0, emitter);
        play(
            &mut mixer,
            501,
            0,
            clip(
                RATE,
                1,
                (0..ACOUSTIC_BLOCK_FRAMES * 8)
                    .map(|index| if index % 2 == 0 { 0.5 } else { -0.5 })
                    .collect(),
            ),
            spatial_request(true),
        );
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        let steady = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        (steady.iter().map(|sample| sample * sample).sum::<f32>() / steady.len() as f32).sqrt()
    };
    let front = energy_at([0.0, 0.0, -5.0]);
    let rear = energy_at([0.0, 0.0, 5.0]);
    assert!((front - rear).abs() < 0.02, "front={front}, rear={rear}");
}

#[test]
fn acoustic_backend_is_limited_to_the_most_audible_spatial_voices() {
    let (mut mixer, calls, _, _) = acoustic_mixer(RATE, 1, Spatializer::Hrtf);
    let clip = clip(RATE, 1, vec![0.25; 4096]);
    for id in 1..=MAX_STEAM_AUDIO_VOICES + 1 {
        play(
            &mut mixer,
            id as u64,
            0,
            Arc::clone(&clip),
            PlayRequest {
                volume: 1.0 / id as f32,
                ..spatial_request(true)
            },
        );
    }
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    assert_eq!(calls.load(AtomicOrdering::Relaxed), MAX_STEAM_AUDIO_VOICES);
}

#[test]
fn stream_voice_plays_its_frames_ends_and_returns_its_ring() {
    let frames: Vec<Frame> = (0..600).map(|index| [index as f32 / 1000.0; 2]).collect();
    let (_producer, reader) = crate::stream::test_reader(&frames, RATE, true);
    let mut mixer = mixer();
    mixer.apply(MixerCommand::PlayStream {
        voice: voice(1),
        playback_id: PlaybackId(1),
        emitter: 0,
        stream: reader,
        request: request(false),
    });
    let out = render_stereo(&mut mixer, 1024);
    // Первый блок сглаживает громкость от нуля; дальше кадры идут без изменений.
    for index in 256..598 {
        assert!(
            (out[index * 2] - index as f32 / 1000.0).abs() < 1e-6,
            "кадр {index}: {}",
            out[index * 2]
        );
    }
    assert!(out[1200..].iter().all(|value| *value == 0.0));
    assert_eq!(drain(&mut mixer), vec![voice(1)]);
    let mut returned = 0;
    mixer.drain_retired(|_reader| {
        returned += 1;
        Ok(())
    });
    assert_eq!(
        returned, 1,
        "кольцо возвращено, а не освобождено в callback"
    );
}

#[test]
fn stream_underrun_is_silence_and_the_voice_keeps_playing() {
    let (mut producer, reader) = crate::stream::test_reader(&[[0.5; 2]; 4], RATE, false);
    let mut mixer = mixer();
    mixer.apply(MixerCommand::PlayStream {
        voice: voice(1),
        playback_id: PlaybackId(1),
        emitter: 0,
        stream: reader,
        request: request(false),
    });
    let out = render_mono(&mut mixer, 256);
    assert!(out[..3].iter().all(|value| *value > 0.0));
    assert!(out[8..].iter().all(|value| *value == 0.0));
    assert_eq!(mixer.active_voices(), 1, "голос ждёт новых кадров");
    let _ = producer.push([0.25; 2]);
    let _ = render_mono(&mut mixer, 1);
    assert!(drain(&mut mixer).is_empty());
}

#[test]
fn retired_rings_stay_queued_while_the_sink_is_full() {
    let mut mixer = mixer();
    for id in 1..=2 {
        let (_producer, reader) = crate::stream::test_reader(&[], RATE, true);
        mixer.apply(MixerCommand::PlayStream {
            voice: voice(id),
            playback_id: PlaybackId(id),
            emitter: id as usize,
            stream: reader,
            request: request(false),
        });
    }
    let _ = render_mono(&mut mixer, 16);
    mixer.drain_retired(Err);
    let mut returned = 0;
    mixer.drain_retired(|_reader| {
        returned += 1;
        Ok(())
    });
    assert_eq!(returned, 2);
}

#[test]
fn retired_overflow_never_drops_a_reader_in_the_callback() {
    let mut mixer = mixer();
    for (index, slot) in mixer.retired.iter_mut().enumerate().take(RETIRED_CAPACITY) {
        let (_, reader) = crate::stream::test_reader(&[], RATE, true);
        *slot = Some(RetiredStream {
            playback_id: PlaybackId(index as u64),
            reader,
        });
    }
    let drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (_, reader) =
        crate::stream::test_reader_with_drop_counter(&[], RATE, true, Arc::clone(&drops));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        mixer.retire_source(
            PlaybackId(10_000),
            Source::Stream {
                reader,
                window: [[0.0; 2]; 2],
                fraction: 0.0,
            },
        );
    }));
    assert!(result.is_err(), "debug assertion catches pool exhaustion");
    assert_eq!(drops.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(mixer.retired_overflows(), 1);
}

#[test]
fn hundreds_of_tail_replacements_survive_full_ended_and_retired_rings() {
    let mut mixer = mixer();
    let (mut ended_tx, mut ended_rx) = rtrb::RingBuffer::new(1);
    let (mut retired_tx, mut retired_rx) = rtrb::RingBuffer::new(1);
    let mut completed = Vec::new();
    let mut retired_count = 0;
    let reader_drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    for batch in 0..4_u64 {
        for index in 1..=VOICE_SLOTS as u64 {
            let id = batch * VOICE_SLOTS as u64 + index;
            let (_producer, reader) = crate::stream::test_reader_with_drop_counter(
                &[[0.25; 2]; 1024],
                RATE,
                false,
                Arc::clone(&reader_drops),
            );
            mixer.apply(MixerCommand::PlayStream {
                voice: voice(id),
                playback_id: PlaybackId(id),
                emitter: index as usize,
                stream: reader,
                request: request(true),
            });
        }
        for index in 1..=VOICE_SLOTS as u64 {
            let id = batch * VOICE_SLOTS as u64 + index;
            mixer.apply(MixerCommand::Virtualize {
                playback_id: PlaybackId(id),
            });
        }
        let _ = render_stereo(&mut mixer, 512);
        mixer.drain_ended(|event| ended_tx.push(event).is_ok());
        mixer.drain_retired(|retired| match retired_tx.push(retired) {
            Ok(()) => Ok(()),
            Err(PushError::Full(retired)) => Err(retired),
        });

        while let Ok(event) = ended_rx.pop() {
            completed.push(event);
            mixer.drain_ended(|event| ended_tx.push(event).is_ok());
        }
        while let Ok(retired) = retired_rx.pop() {
            retired_count += 1;
            drop(retired.reader);
            mixer.drain_retired(|retired| match retired_tx.push(retired) {
                Ok(()) => Ok(()),
                Err(PushError::Full(retired)) => Err(retired),
            });
        }
    }

    assert_eq!(completed.len(), VOICE_SLOTS * 4);
    assert_eq!(retired_count, VOICE_SLOTS * 4);
    assert_eq!(
        reader_drops.load(std::sync::atomic::Ordering::Relaxed),
        VOICE_SLOTS * 4,
        "все 256 колец стримов освобождены принимающим потоком"
    );
    let mut ids: Vec<_> = completed
        .into_iter()
        .map(|event| match event {
            PlaybackEvent::Ended(id) | PlaybackEvent::StartRejected(id) => id.0,
        })
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, (1..=(VOICE_SLOTS * 4) as u64).collect::<Vec<_>>());
    assert_eq!(mixer.ended_overflows(), 0);
    assert_eq!(mixer.retired_overflows(), 0);
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
}

#[test]
fn occluded_spatializer_transition_filters_both_modes_without_a_level_jump() {
    for (from, to) in [
        (Spatializer::Hrtf, Spatializer::Panning),
        (Spatializer::Panning, Spatializer::Hrtf),
    ] {
        let (mut mixer, _) = stateful_acoustic_mixer(from);
        play(
            &mut mixer,
            1,
            0,
            clip(RATE, 1, vec![0.4; ACOUSTIC_BLOCK_FRAMES * 16]),
            spatial_request(true),
        );
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        mixer.voices[0].as_mut().unwrap().direct = DirectParams {
            occlusion: 0.2,
            transmission: [0.0; 3],
            air_absorption: [1.0; 3],
        };
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES * 2);
        let before = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        mixer.apply(MixerCommand::SetSpatializer(to));
        let during = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        let after = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES * 2);

        let occluded_before = rms(&before[before.len() - 64..]);
        assert!(occluded_before > 0.0);
        for (label, window) in [
            ("transition end", &during[during.len() - 64..]),
            ("after transition", &after[after.len() - 64..]),
        ] {
            let level = rms(window);
            let mode_gain = |mode| if mode == Spatializer::Hrtf { 0.75 } else { 1.0 };
            let expected = occluded_before * mode_gain(to) / mode_gain(from);
            assert!(
                (level - expected).abs() < expected * 0.1,
                "{from:?}->{to:?} {label}: level {level}, expected about {expected}"
            );
        }
        let jump = (before[before.len() - 2] - during[0])
            .abs()
            .max((before[before.len() - 1] - during[1]).abs());
        assert!(jump < 0.01, "{from:?}->{to:?} jumped by {jump}");
    }
}

fn occluded(occlusion: f32) -> DirectParams {
    DirectParams {
        occlusion,
        transmission: [0.0; 3],
        air_absorption: [1.0; 3],
    }
}

struct PoolBoundaryRig {
    mixer: Mixer,
    challenger_slot: usize,
}

fn pool_boundary_rig(
    spatializer: Spatializer,
    blend: f32,
    initially_selected: bool,
    reverb_send: f32,
) -> PoolBoundaryRig {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let (backend, _, _, _) = TestAcousticBackend::new(RATE, 1);
    let mut mixer = Mixer::with_acoustic_backend(RATE, spatial, spatializer, Box::new(backend));
    let audible = clip(RATE, 1, vec![0.5; ACOUSTIC_BLOCK_FRAMES * 16]);
    let silent = clip(RATE, 1, vec![0.0; ACOUSTIC_BLOCK_FRAMES * 16]);
    for lane in 0..=MAX_STEAM_AUDIO_VOICES {
        mixer.spatial.renew_lane(lane);
        mixer.spatial.set_emitter(lane, [0.0, 0.0, -3.0]);
        play(
            &mut mixer,
            lane as u64 + 1,
            lane,
            if lane == 0 {
                Arc::clone(&audible)
            } else {
                Arc::clone(&silent)
            },
            PlayRequest {
                spatial_blend: blend,
                reverb_send: if lane == 0 { reverb_send } else { 0.0 },
                ..spatial_request(true)
            },
        );
    }
    mixer.voices[1]
        .as_mut()
        .expect("challenger is the second voice")
        .volume = if initially_selected { 0.0 } else { 1.0 };
    publish_direct(&mixer, 0, 1, occluded(0.1));
    PoolBoundaryRig {
        mixer,
        challenger_slot: 1,
    }
}

fn pool_boundary_transition(
    rig: &mut PoolBoundaryRig,
    enter: bool,
) -> (f32, f32, f32, f32, f32, f32) {
    let mut before = (0.0, 0.0);
    for _ in 0..3 {
        let output = render_stereo(&mut rig.mixer, ACOUSTIC_BLOCK_FRAMES);
        before = (rms(&output), rms(&rig.mixer.reverb_bus));
    }
    assert_eq!(
        rig.mixer.voices[0]
            .as_ref()
            .expect("candidate voice")
            .acoustic_selected,
        !enter,
        "candidate starts on the expected side of the pool"
    );
    rig.mixer.voices[rig.challenger_slot]
        .as_mut()
        .expect("challenger voice")
        .volume = if enter { 0.0 } else { 1.0 };
    let transition = render_stereo(&mut rig.mixer, ACOUSTIC_BLOCK_FRAMES);
    let transition_level = rms(&transition);
    let transition_send = rms(&rig.mixer.reverb_bus);
    let after = render_stereo(&mut rig.mixer, ACOUSTIC_BLOCK_FRAMES);
    let after_level = rms(&after);
    let after_send = rms(&rig.mixer.reverb_bus);
    assert_eq!(
        rig.mixer.voices[0]
            .as_ref()
            .expect("candidate voice")
            .acoustic_selected,
        enter,
        "candidate crossed the pool boundary"
    );
    (
        before.0,
        transition_level,
        after_level,
        before.1,
        transition_send,
        after_send,
    )
}

fn assert_pool_boundary_level(
    spatializer: Spatializer,
    blend: f32,
    enter: bool,
) -> Result<(), String> {
    let mut rig = pool_boundary_rig(spatializer, blend, !enter, 0.0);
    let mut failures = Vec::new();
    let metrics = pool_boundary_transition(&mut rig, enter);
    if let Err(error) = check_pool_boundary_level(spatializer, blend, enter, metrics) {
        failures.push(error);
    }
    if !enter {
        let metrics = pool_boundary_transition(&mut rig, true);
        if let Err(error) = check_pool_boundary_level(spatializer, blend, true, metrics) {
            failures.push(format!("after exit: {error}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

fn check_pool_boundary_level(
    spatializer: Spatializer,
    blend: f32,
    enter: bool,
    (before, transition, after, _, _, _): (f32, f32, f32, f32, f32, f32),
) -> Result<(), String> {
    let hrtf_gain = if spatializer == Spatializer::Hrtf {
        0.75
    } else {
        1.0
    };
    let expected_after_ratio =
        (1.0 - blend + blend * 0.1 * hrtf_gain) / (1.0 - blend + blend * 0.1);
    let expected_after = if enter {
        before * expected_after_ratio
    } else {
        before / expected_after_ratio
    };
    let expected_transition =
        ((before * before + before * expected_after + expected_after * expected_after) / 3.0)
            .sqrt();
    if (after - expected_after).abs() > expected_after * 0.05 {
        return Err(format!(
            "{spatializer:?}, blend {blend}, enter {enter}: after {after}, expected {expected_after}"
        ));
    }
    if (transition - expected_transition).abs() > expected_transition * 0.1 {
        return Err(format!(
            "{spatializer:?}, blend {blend}, enter {enter}: transition {transition}, expected {expected_transition}"
        ));
    }
    Ok(())
}

#[test]
fn entering_the_acoustic_pool_keeps_full_spatial_level_continuous() {
    let failures: Vec<_> = [Spatializer::Hrtf, Spatializer::Panning]
        .into_iter()
        .filter_map(|spatializer| assert_pool_boundary_level(spatializer, 1.0, true).err())
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn entering_the_acoustic_pool_keeps_partial_dry_level_continuous() {
    let failures: Vec<_> = [Spatializer::Hrtf, Spatializer::Panning]
        .into_iter()
        .filter_map(|spatializer| assert_pool_boundary_level(spatializer, 0.5, true).err())
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn leaving_the_acoustic_pool_keeps_full_spatial_level_continuous() {
    let failures: Vec<_> = [Spatializer::Hrtf, Spatializer::Panning]
        .into_iter()
        .filter_map(|spatializer| assert_pool_boundary_level(spatializer, 1.0, false).err())
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn leaving_the_acoustic_pool_keeps_partial_dry_level_continuous() {
    let failures: Vec<_> = [Spatializer::Hrtf, Spatializer::Panning]
        .into_iter()
        .filter_map(|spatializer| assert_pool_boundary_level(spatializer, 0.5, false).err())
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn reverb_send_stays_constant_across_acoustic_pool_boundaries() {
    let mut failures = Vec::new();
    for spatializer in [Spatializer::Hrtf, Spatializer::Panning] {
        for blend in [1.0, 0.5] {
            for enter in [true, false] {
                let mut rig = pool_boundary_rig(spatializer, blend, !enter, 1.0);
                rig.mixer.spatial.set_emitter(0, [0.0, 0.0, 3.0]);
                let (_, _, _, send_before, send_transition, send_after) =
                    pool_boundary_transition(&mut rig, enter);
                let tolerance = send_before * 1e-5;
                if send_before == 0.0
                    || (send_transition - send_before).abs() > tolerance
                    || (send_after - send_before).abs() > tolerance
                {
                    failures.push(format!(
                        "{spatializer:?}, blend {blend}, enter {enter}: send {send_before} -> {send_transition} -> {send_after}"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn acoustic_pool_switches_do_not_allocate_in_the_callback() {
    for enter in [true, false] {
        let mut rig = pool_boundary_rig(Spatializer::Hrtf, 0.5, !enter, 0.0);
        for _ in 0..3 {
            let _ = render_stereo(&mut rig.mixer, ACOUSTIC_BLOCK_FRAMES);
        }
        rig.mixer.voices[rig.challenger_slot]
            .as_mut()
            .expect("challenger voice")
            .volume = if enter { 0.0 } else { 1.0 };
        let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        CALLBACK_ALLOCATIONS.with(|allocations| allocations.set(0));
        TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(true));
        rig.mixer.render_with_commands(&mut output, 2, |_| {});
        TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(false));
        assert_eq!(CALLBACK_ALLOCATIONS.with(Cell::get), 0);
        CALLBACK_ALLOCATIONS.with(|allocations| allocations.set(0));
        TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(true));
        rig.mixer.render_with_commands(&mut output, 2, |_| {});
        TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(false));
        assert_eq!(CALLBACK_ALLOCATIONS.with(Cell::get), 0);
    }
}

fn publish_direct(mixer: &Mixer, lane: usize, device_generation: u64, params: DirectParams) {
    mixer.spatial.publish_direct(
        lane,
        DirectTag {
            lane_generation: mixer.spatial.lane_generation(lane),
            device_generation,
            ..DirectTag::default()
        },
        params,
    );
}

#[test]
fn simulated_occlusion_reaches_its_voice_and_stale_results_are_ignored() {
    let (mut mixer, _, _, _) = acoustic_mixer(RATE, 7, Spatializer::Hrtf);
    mixer.spatial.renew_lane(0);
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.5; ACOUSTIC_BLOCK_FRAMES * 16]),
        spatial_request(true),
    );
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES * 2);
    let open = rms(&render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES));

    // Wrong device generation and another lane owner's generation are stale.
    publish_direct(&mixer, 0, 6, occluded(0.1));
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    mixer.spatial.publish_direct(
        0,
        DirectTag {
            lane_generation: mixer.spatial.lane_generation(0) + 1,
            device_generation: 7,
            ..DirectTag::default()
        },
        occluded(0.1),
    );
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let stale = rms(&render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES));
    assert!(
        (stale - open).abs() < open * 0.01,
        "stale {stale}, open {open}"
    );
    assert_eq!(
        mixer.voices[0].as_ref().unwrap().direct,
        DirectParams::NEUTRAL
    );

    publish_direct(&mixer, 0, 7, occluded(0.25));
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let blocked = rms(&render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES));
    assert!(
        (blocked - open * 0.25).abs() < open * 0.02,
        "occluded {blocked}, open {open}"
    );
}

#[test]
fn occlusion_lowers_a_voice_in_acoustic_voice_selection() {
    let (mut mixer, probe) = stateful_acoustic_mixer(Spatializer::Hrtf);
    let clip = clip(RATE, 1, vec![0.1; ACOUSTIC_BLOCK_FRAMES * 8]);
    for id in 1..=MAX_STEAM_AUDIO_VOICES + 1 {
        let lane = id;
        mixer.spatial.renew_lane(lane);
        mixer.spatial.set_emitter(lane, [0.0, 0.0, -3.0]);
        play(
            &mut mixer,
            id as u64,
            lane,
            Arc::clone(&clip),
            spatial_request(true),
        );
    }
    publish_direct(&mixer, 1, 1, occluded(0.1));
    probe.clear_events();
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let occluded_slot = mixer.voices[0].as_ref().unwrap().dsp_slot;
    let processed: Vec<_> = probe
        .events()
        .into_iter()
        .filter_map(|event| match event {
            StatefulAcousticEvent::Process(slot, _, _) => Some(slot),
            _ => None,
        })
        .collect();
    assert_eq!(processed.len(), MAX_STEAM_AUDIO_VOICES);
    assert!(!processed.contains(&occluded_slot));
}

fn reverb_mixer(reverb_send: f32) -> (Mixer, Arc<std::sync::atomic::AtomicU64>) {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    reverb_mixer_with(spatial, reverb_send)
}

/// Renders one callback block; the serial of the IR in use and whether new sound goes into it.
pub(crate) fn render_reverb(mixer: &mut Mixer) -> (Option<u64>, bool) {
    let _ = render_stereo(mixer, ACOUSTIC_BLOCK_FRAMES);
    (mixer.reverb_ir.map(|ir| ir.serial), mixer.reverb_current)
}

pub(crate) fn reverb_mixer_with(
    spatial: Arc<Spatial>,
    reverb_send: f32,
) -> (Mixer, Arc<std::sync::atomic::AtomicU64>) {
    spatial.set_emitter(0, [0.0, 0.0, -2.0]);
    let (backend, _, _, _) = TestAcousticBackend::new(RATE, 1);
    let serial = Arc::clone(&backend.reverb_serial);
    let mut mixer =
        Mixer::with_acoustic_backend(RATE, spatial, Spatializer::Hrtf, Box::new(backend));
    play(
        &mut mixer,
        1,
        0,
        clip(RATE, 1, vec![0.5; ACOUSTIC_BLOCK_FRAMES * 16]),
        PlayRequest {
            reverb_send,
            ..spatial_request(true)
        },
    );
    (mixer, serial)
}

fn publish_reverb(mixer: &Mixer, serial: u64, device_generation: u64) {
    mixer.spatial.publish_reverb(ReverbIr {
        ir: 0x1000,
        num_channels: 4,
        ir_size: RATE as i32,
        serial,
        device_generation,
        epoch: ListenerEpoch::default(),
    });
}

#[test]
fn reverb_bus_carries_only_the_send_and_acknowledges_the_ir_it_uses() {
    let (mut dry, _) = reverb_mixer(0.0);
    let (mut silent_send, silent_serial) = reverb_mixer(0.0);
    let (mut wet, wet_serial) = reverb_mixer(1.0);
    publish_reverb(&silent_send, 5, 1);
    publish_reverb(&wet, 5, 1);
    // An IR from another output device is never used.
    let (mut other_device, other_serial) = reverb_mixer(1.0);
    publish_reverb(&other_device, 5, 2);

    let dry = render_stereo(&mut dry, ACOUSTIC_BLOCK_FRAMES * 2);
    let silent = render_stereo(&mut silent_send, ACOUSTIC_BLOCK_FRAMES * 2);
    let wet_out = render_stereo(&mut wet, ACOUSTIC_BLOCK_FRAMES * 2);
    let other = render_stereo(&mut other_device, ACOUSTIC_BLOCK_FRAMES * 2);

    assert_eq!(silent, dry, "reverb_send = 0 must not reach the reverb bus");
    assert_eq!(other, dry);
    assert_eq!(other_serial.load(AtomicOrdering::Relaxed), 0);
    assert_eq!(silent_serial.load(AtomicOrdering::Relaxed), 5);
    assert_eq!(wet_serial.load(AtomicOrdering::Relaxed), 5);
    assert!(rms(&wet_out) > rms(&dry) * 1.2);
    assert_eq!(wet.spatial.reverb_acknowledged(), 5);
    assert_eq!(other_device.spatial.reverb_acknowledged(), 0);
}

fn reverb_peak(value: &std::sync::atomic::AtomicU32) -> f32 {
    f32::from_bits(value.load(AtomicOrdering::Relaxed))
}

/// Mixer with `MAX_STEAM_AUDIO_VOICES` voices on lanes 2.. and, when `extra`, voice 1 on lane 1.
fn crowded_mixer(extra: bool) -> (Mixer, Arc<std::sync::atomic::AtomicU32>) {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let (backend, _, _, _) = TestAcousticBackend::new(RATE, 1);
    let reverb_input = Arc::clone(&backend.reverb_input_peak);
    let mut mixer =
        Mixer::with_acoustic_backend(RATE, spatial, Spatializer::Hrtf, Box::new(backend));
    let clip = clip(RATE, 1, vec![0.1; ACOUSTIC_BLOCK_FRAMES * 16]);
    let first = if extra { 1 } else { 2 };
    for id in first..=MAX_STEAM_AUDIO_VOICES + 1 {
        mixer.spatial.renew_lane(id);
        mixer.spatial.set_emitter(id, [0.0, 0.0, -3.0]);
        play(
            &mut mixer,
            id as u64,
            id,
            Arc::clone(&clip),
            PlayRequest {
                reverb_send: 1.0,
                ..spatial_request(true)
            },
        );
    }
    (mixer, reverb_input)
}

#[test]
fn occluded_voice_outside_the_steam_audio_pool_stays_occluded_and_feeds_the_reverb() {
    let (mut with_wall, wall_reverb) = crowded_mixer(true);
    let (mut without, plain_reverb) = crowded_mixer(false);
    // Voice 1 is fully occluded, so the selection leaves it to the non-acoustic path.
    publish_direct(&with_wall, 1, 1, occluded(0.0));
    // Without a reverb IR the output is the dry mix only.
    for _ in 0..3 {
        let walled = render_stereo(&mut with_wall, ACOUSTIC_BLOCK_FRAMES);
        let plain = render_stereo(&mut without, ACOUSTIC_BLOCK_FRAMES);
        let difference = walled
            .iter()
            .zip(&plain)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            difference < 1e-4,
            "the occluded voice must be silent outside the pool too: {difference}"
        );
    }
    publish_reverb(&with_wall, 3, 1);
    publish_reverb(&without, 3, 1);
    let _ = render_stereo(&mut without, ACOUSTIC_BLOCK_FRAMES);
    let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    CALLBACK_ALLOCATIONS.with(|allocations| allocations.set(0));
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(true));
    with_wall.render_with_commands(&mut output, 2, |_| {});
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(false));
    assert_eq!(CALLBACK_ALLOCATIONS.with(Cell::get), 0);
    assert!(
        reverb_peak(&wall_reverb) > reverb_peak(&plain_reverb) * 1.01,
        "the occluded voice still sends to the room reverb: {} vs {}",
        reverb_peak(&wall_reverb),
        reverb_peak(&plain_reverb)
    );
}

#[test]
fn group_volume_mutes_the_reverb_send_too() {
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    spatial.set_emitter(0, [0.0, 0.0, -2.0]);
    let (backend, _, _, _) = TestAcousticBackend::new(RATE, 1);
    let reverb_input = Arc::clone(&backend.reverb_input_peak);
    let mut mixer =
        Mixer::with_acoustic_backend(RATE, spatial, Spatializer::Panning, Box::new(backend));
    // Voice 1 goes through Steam Audio, voices 2..=33 fill the pool so voice 34 does not.
    let clip = clip(RATE, 1, vec![0.5; ACOUSTIC_BLOCK_FRAMES * 16]);
    for id in 1..=MAX_STEAM_AUDIO_VOICES + 1 {
        mixer.spatial.renew_lane(id);
        mixer
            .spatial
            .set_emitter(id, [0.0, 0.0, -2.0 - id as f32 * 0.01]);
        play(
            &mut mixer,
            id as u64,
            id,
            Arc::clone(&clip),
            PlayRequest {
                reverb_send: 1.0,
                ..spatial_request(true)
            },
        );
    }
    publish_reverb(&mixer, 4, 1);
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    assert!(reverb_peak(&reverb_input) > 0.0);
    mixer.apply(MixerCommand::SetGroupVolume {
        group: AudioGroup::Effects,
        volume: 0.0,
    });
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    let output = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    assert_eq!(
        reverb_peak(&reverb_input),
        0.0,
        "muted group sends nothing to reverb"
    );
    assert!(
        output.iter().all(|sample| sample.abs() < 1e-6),
        "muted group is silent, wet included"
    );
}

#[test]
fn occluded_and_reverberant_render_does_not_allocate_in_the_callback_path() {
    let (mut mixer, _) = reverb_mixer(1.0);
    let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
    publish_direct(&mixer, 0, 1, occluded(0.3));
    publish_reverb(&mixer, 9, 1);
    let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    CALLBACK_ALLOCATIONS.with(|allocations| allocations.set(0));
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(true));
    mixer.render_with_commands(&mut output, 2, |_| {});
    TRACK_CALLBACK_ALLOCATIONS.with(|tracking| tracking.set(false));
    assert_eq!(CALLBACK_ALLOCATIONS.with(Cell::get), 0);
    assert_eq!(mixer.voices[0].as_ref().unwrap().direct, occluded(0.3));
    assert_eq!(mixer.spatial.reverb_acknowledged(), 9);
}

/// The same relative motion must sound the same at the world origin and 10,000 km away.
#[test]
fn panning_and_attenuation_do_not_depend_on_the_distance_from_the_world_origin() {
    let render = |sector: [i32; 3]| {
        let spatial = Arc::new(Spatial::new());
        // The pair crosses a sector border together.
        let listener_at = |x: f64| {
            WorldPosition::from_parts(sector, [511.0, 0.0, 0.0])
                .unwrap()
                .translated([x, 0.0, 0.0])
                .unwrap()
        };
        let mut mixer = Mixer::new(RATE, Arc::clone(&spatial));
        let place = |x: f64| {
            let position = listener_at(x);
            spatial.set_listener_at(WorldListener {
                position,
                right: [1.0, 0.0, 0.0],
                forward: [0.0, 0.0, -1.0],
            });
            spatial.set_emitter_at(0, position.translated([1.25, 0.0, -1.5]).unwrap());
        };
        place(0.0);
        play(
            &mut mixer,
            1,
            0,
            clip(RATE, 1, vec![0.5; BLOCK_FRAMES * 64]),
            spatial_request(true),
        );
        let mut out = Vec::new();
        for step in 0..40 {
            place(f64::from(step) * 0.05);
            out.extend(render_stereo(&mut mixer, BLOCK_FRAMES));
        }
        out
    };
    let near = render([0; 3]);
    let settled = &near[BLOCK_FRAMES * 4..];
    assert!(settled.iter().any(|sample| *sample != 0.0));
    let difference = |other: &[f32]| {
        other
            .iter()
            .zip(&near)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max)
    };
    for sector in [[9_765, 0, 0], [-9_766, 0, 9_765]] {
        assert!(difference(&render(sector)) < 1e-4, "{sector:?}");
    }
}

#[test]
fn a_jump_or_a_new_world_drops_results_of_the_previous_place() {
    type Jump = fn(&Spatial);
    let jumps: [(&str, Jump); 4] = [
        ("listener", |spatial| {
            spatial.set_listener([500.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        }),
        ("emitter", |spatial| {
            spatial.set_emitter(0, [500.0, 0.0, 0.0])
        }),
        ("world", |spatial| {
            spatial.replace_scene();
        }),
        // The origin or probe batch changed: a delayed answer is for the previous one.
        ("simulated scene", |spatial| {
            spatial.accept_direct(1);
            spatial.expire_reverb(1);
            spatial.keep_reverb_since(1);
        }),
    ];
    for (name, jump) in jumps {
        let (mut mixer, serial) = reverb_mixer(1.0);
        let place = |mixer: &Mixer| DirectTag {
            lane_generation: mixer.spatial.lane_generation(0),
            emitter_generation: mixer.spatial.emitter_generation(0),
            listener: mixer.spatial.direct_epoch(),
            device_generation: 1,
        };
        let ir = |serial: u64, epoch: ListenerEpoch| ReverbIr {
            ir: 0x1000,
            num_channels: 4,
            ir_size: RATE as i32,
            serial,
            device_generation: 1,
            epoch,
        };
        let before = place(&mixer);
        mixer.spatial.publish_direct(0, before, occluded(0.25));
        mixer.spatial.publish_reverb(ir(5, before.listener));
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        assert_eq!(mixer.voices[0].as_ref().unwrap().direct, occluded(0.25));
        assert!(mixer.reverb_current);

        jump(&mixer.spatial);
        // The answer for the old place arrives after the jump, newer than the one in use.
        mixer.spatial.publish_direct(0, before, occluded(0.5));
        mixer.spatial.publish_reverb(ir(6, before.listener));
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        let direct = mixer.voices[0].as_ref().unwrap().direct;
        assert_eq!(direct, DirectParams::NEUTRAL, "{name}");
        // A source jump does not change the listener's room.
        let same_room = name == "emitter";
        assert_eq!(mixer.reverb_current, same_room, "{name}");
        let expected_serial = if same_room { 6 } else { 5 };
        assert_eq!(serial.load(AtomicOrdering::Relaxed), expected_serial);

        let after = place(&mixer);
        assert_ne!(after, before);
        mixer.spatial.publish_direct(0, after, occluded(0.75));
        mixer.spatial.publish_reverb(ir(7, after.listener));
        let _ = render_stereo(&mut mixer, ACOUSTIC_BLOCK_FRAMES);
        assert_eq!(mixer.voices[0].as_ref().unwrap().direct, occluded(0.75));
        assert!(mixer.reverb_current, "{name}");
        assert_eq!(serial.load(AtomicOrdering::Relaxed), 7);
    }
}
