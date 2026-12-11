use super::*;
#[cfg(feature = "device")]
use crate::mixer::Mixer;
use crate::stream::{PlaybackId, StreamMetadata, StreamReader};
use engine_scene::{AudioGroup, SceneDocument, SoundEventCatalog, World};
use rtrb::RingBuffer;
#[cfg(feature = "device")]
use std::cell::RefCell;
#[cfg(feature = "device")]
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::thread;
use std::time::Duration;
use std::time::Instant;

fn voice(id: u64) -> VoiceId {
    VoiceId::from_raw(id).expect("тестовый id ненулевой")
}

fn spatial_request(looping: bool) -> PlayRequest {
    PlayRequest {
        spatial: Some(Distances {
            min: 1.0,
            max: 30.0,
        }),
        ..request(looping)
    }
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

fn sound_event(text: &str) -> Arc<SoundEvent> {
    Arc::new(toml::from_str(text).unwrap())
}

fn load_mix(h: &mut Harness, path: &str, source: &str) -> MixId {
    let id = h.handle.push_mix(path).unwrap();
    h.step();
    h.reads.send(Ok(source.as_bytes().to_vec())).unwrap();
    h.step();
    id
}

fn music_gain(h: &Harness) -> f32 {
    h.core.effective_group_state(AudioGroup::Music).gain
}

/// Минимальный 16-битный моно WAV нужной длины в кадрах (22050 Гц).
fn wav_bytes(frames: usize) -> Vec<u8> {
    let data_len = (frames * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&22_050u32.to_le_bytes());
    out.extend_from_slice(&(22_050u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    let data_start = out.len();
    out.resize(data_start + data_len as usize, 0);
    for sample in out[data_start..].as_chunks_mut::<2>().0 {
        sample.copy_from_slice(&0x4000_u16.to_le_bytes());
    }
    out
}

#[test]
fn logical_pool_fills_without_evicting_live_voices() {
    let mut table = Lanes::default();
    for id in 1..=MAX_VIRTUAL_VOICES as u64 {
        assert_eq!(table.allocate(voice(id), false), Ok((id - 1) as usize));
    }
    assert_eq!(
        table.allocate(voice(1025), false),
        Err(AudioError::NoFreeVoice)
    );
    assert_eq!(table.slot_of(voice(1)), Some(0));
}

#[test]
fn duplicate_logical_voice_is_rejected_without_replacing_its_slot() {
    let mut table = Lanes::default();
    table.allocate(voice(1), false).unwrap();
    assert_eq!(
        table.allocate(voice(1), false),
        Err(AudioError::NoFreeVoice)
    );
    assert_eq!(table.slot_of(voice(1)), Some(0));
}

#[test]
fn release_frees_only_the_lane_owned_by_that_voice() {
    let mut table = Lanes::default();
    table.allocate(voice(1), false).unwrap();
    assert_eq!(table.release(voice(2)), None);
    assert_eq!(table.slot_of(voice(1)), Some(0));
    assert_eq!(table.release(voice(1)), Some(0));
    assert_eq!(table.slot_of(voice(1)), None);
}

#[test]
fn play_reserves_a_lane_and_sends_it_with_the_command() {
    let (handle, commands, _events) = AudioHandle::detached();
    handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    let lane = handle.lane_of(voice(1)).expect("слот выделен");
    match commands.try_recv() {
        Ok(Command::Play {
            voice: sent,
            emitter: sent_emitter,
            path,
            ..
        }) => {
            assert_eq!(sent, voice(1));
            assert_eq!(sent_emitter, lane);
            assert_eq!(path, "audio/hum.wav");
        }
        other => panic!("ожидалась команда Play: {other:?}"),
    }
}

#[test]
fn full_logical_pool_rejects_play_without_sending_or_evicting() {
    let (handle, commands, _events) = AudioHandle::detached();
    for id in 1..=MAX_VIRTUAL_VOICES as u64 {
        handle
            .play(voice(id), "audio/hum.wav", request(false))
            .unwrap();
    }
    assert_eq!(commands.try_iter().count(), MAX_VIRTUAL_VOICES);
    assert_eq!(
        handle.play(voice(1025), "audio/hum.wav", request(false)),
        Err(AudioError::NoFreeVoice)
    );
    let sent: Vec<Command> = commands.try_iter().collect();
    assert!(
        sent.is_empty(),
        "заполненный пул не посылает команду замены"
    );
}

#[test]
fn full_queue_rejects_commands_and_a_rejected_play_gives_back_its_lane() {
    let (handle, commands, _events) = AudioHandle::detached();
    for _ in 0..COMMAND_CAPACITY {
        handle.preload(Vec::new()).unwrap();
    }
    assert_eq!(
        handle.play(voice(1), "audio/hum.wav", request(false)),
        Err(AudioError::QueueFull)
    );
    assert_eq!(handle.lane_of(voice(1)), None);
    assert_eq!(handle.stop(voice(2)), Err(AudioError::QueueFull));
    assert_eq!(commands.try_iter().count(), COMMAND_CAPACITY);
    handle.stop(voice(2)).unwrap();
    assert!(matches!(commands.try_recv(), Ok(Command::Stop(id)) if id == voice(2)));
}

#[test]
fn positions_are_written_without_the_command_queue() {
    let (handle, commands, _events) = AudioHandle::detached();
    handle
        .play(voice(1), "audio/hum.wav", request(true))
        .unwrap();
    for _ in 0..COMMAND_CAPACITY - 1 {
        handle.preload(Vec::new()).unwrap();
    }
    assert_eq!(handle.preload(Vec::new()), Err(AudioError::QueueFull));
    let lane = handle.lane_of(voice(1)).unwrap();
    for step in 0..10_000 {
        handle.set_emitter(voice(1), [step as f32, 0.0, 0.0]);
    }
    assert_eq!(handle.spatial().emitter(lane), Some([9_999.0, 0.0, 0.0]));
    handle.set_emitter(voice(42), [1.0, 1.0, 1.0]);
    assert_eq!(commands.try_iter().count(), COMMAND_CAPACITY);
}

#[test]
fn play_at_writes_the_emitter_before_the_voice_can_render() {
    let (handle, _commands, _events) = AudioHandle::detached();
    handle
        .play_at(
            voice(1),
            "audio/hum.wav",
            spatial_request(true),
            [4.0, 0.0, 0.0],
        )
        .unwrap();
    let lane = handle.lane_of(voice(1)).unwrap();
    assert_eq!(handle.spatial().emitter(lane), Some([4.0, 0.0, 0.0]));
}

#[test]
fn run_returns_on_shutdown_without_an_output_device() {
    let (engine, handle) = AudioEngine::new(AudioConfig::default());
    let worker = thread::spawn(move || engine.run());
    handle.shutdown();
    worker.join().unwrap();
}

#[test]
fn run_returns_when_every_handle_is_dropped() {
    let (engine, handle) = AudioEngine::new(AudioConfig::default());
    let worker = thread::spawn(move || engine.run());
    drop(handle);
    worker.join().unwrap();
}

/// Поток `rve-audio` без запуска: команды подаются из теста, чтения и декодирование — синхронно.
struct Harness {
    handle: AudioHandle,
    commands: Receiver<Command>,
    core: Core,
    mixer: rtrb::Consumer<MixerCommand>,
    decode_jobs: Receiver<DecodeJob>,
    stream_jobs: Receiver<StreamJob>,
    reads: flume::Sender<Result<Vec<u8>, String>>,
    reads_started: Arc<AtomicUsize>,
    now: Instant,
}

impl Harness {
    fn new() -> Self {
        let (engine, handle) = AudioEngine::new_with_seed(AudioConfig::default(), 0);
        let AudioEngine {
            commands,
            events_tx,
            lanes,
            spatial,
            random_seed,
            ..
        } = engine;
        let (reads, script) = flume::unbounded::<Result<Vec<u8>, String>>();
        let reads_started = Arc::new(AtomicUsize::new(0));
        let started = Arc::clone(&reads_started);
        let make_read = |script: flume::Receiver<Result<Vec<u8>, String>>,
                         started: Arc<AtomicUsize>| {
            Box::new(move |_path: &str| {
                started.fetch_add(1, AtomicOrdering::Relaxed);
                let script = script.clone();
                Ok(Box::new(move || match script.try_recv() {
                    Ok(result) => Some(result),
                    Err(flume::TryRecvError::Empty) => None,
                    Err(flume::TryRecvError::Disconnected) => Some(Err("канал закрыт".to_owned())),
                }) as ReadPoll)
            }) as ReadSource
        };
        let read = make_read(script.clone(), Arc::clone(&started));
        let mix_read = make_read(script, started);
        let (mixer_tx, mixer) = RingBuffer::new(MIXER_CAPACITY);
        let (decode_tx, decode_jobs) = flume::unbounded();
        let (stream_tx, stream_jobs) = flume::unbounded();
        let now = Instant::now();
        let mut core = Core::new(
            lanes,
            spatial,
            read,
            mix_read,
            events_tx,
            decode_tx,
            Some(stream_tx),
            now,
            random_seed,
        );
        core.mixer = Some(mixer_tx);
        Self {
            handle,
            commands,
            core,
            mixer,
            decode_jobs,
            stream_jobs,
            reads,
            reads_started,
            now,
        }
    }

    /// Выполняет накопленные команды, запускает готовые чтения и декодирует полученные байты.
    fn step(&mut self) {
        self.dispatch_commands();
        self.core.poll_reads();
        while let Ok(job) = self.decode_jobs.try_recv() {
            let result = decode("wav", &job.bytes, &AtomicBool::new(false));
            self.core.decoded(Decoded {
                path: job.path,
                result,
            });
        }
        self.core.tick(self.now);
    }

    fn dispatch_commands(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            assert!(self.core.command_at(command, self.now));
        }
    }

    fn reads(&self) -> usize {
        self.reads_started.load(AtomicOrdering::Relaxed)
    }

    /// Команды, дошедшие до кольца микшера, в порядке отправки.
    fn sent(&mut self) -> Vec<MixerCommand> {
        std::iter::from_fn(|| self.mixer.pop().ok()).collect()
    }

    fn advance(&mut self, duration: Duration) {
        self.now += duration;
        self.core.tick(self.now);
    }

    fn complete_voice(&mut self, id: VoiceId) {
        let playbacks: Vec<_> = self
            .core
            .playbacks
            .iter()
            .filter_map(|(&playback_id, playback)| (playback.voice == id).then_some(playback_id))
            .collect();
        for playback_id in playbacks {
            self.core
                .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
            self.core.playback_retired(playback_id);
        }
    }

    fn cache_clip(&mut self, path: &str, frames: usize, sample_rate: u32) {
        let clip = Arc::new(Clip {
            sample_rate,
            channels: 1,
            samples: vec![0.5; frames],
            envelope: Vec::new(),
        });
        self.core.cache_bytes += clip.bytes();
        self.core.cache.insert(path.to_owned(), Arc::clone(&clip));
        self.core.stream_metadata.insert(
            path.to_owned(),
            VoiceMetadata {
                frames: frames as u64,
                sample_rate,
                envelope: Arc::from([]),
            },
        );
    }

    fn real_voices(&self) -> HashSet<VoiceId> {
        self.core
            .voices
            .iter()
            .filter_map(|(&id, voice)| matches!(voice.status, VoiceStatus::Real(_)).then_some(id))
            .collect()
    }
}

#[test]
fn snapshot_volumes_add_in_decibels_and_pop_in_either_order() {
    for pop_first in [true, false] {
        let mut h = Harness::new();
        let first = load_mix(
            &mut h,
            "/mixes/first.rvemix",
            "fade_in = 0.1\nfade_out = 0.2\n[groups.music]\nvolume_db = -6.0\n",
        );
        let second = load_mix(
            &mut h,
            "/mixes/second.rvemix",
            "fade_in = 0.1\nfade_out = 0.2\n[groups.music]\nvolume_db = -3.0\n",
        );
        assert!((music_gain(&h) - 10.0_f32.powf(-9.0 / 20.0)).abs() < 0.0001);

        let (removed, remaining) = if pop_first {
            (first, second)
        } else {
            (second, first)
        };
        h.handle.pop_mix(removed).unwrap();
        h.step();
        let remaining_db = if pop_first { -3.0 } else { -6.0 };
        assert!((music_gain(&h) - 10.0_f32.powf(remaining_db / 20.0)).abs() < 0.0001);
        h.handle.pop_mix(remaining).unwrap();
        h.step();
        assert!((music_gain(&h) - 1.0).abs() < 0.0001);
    }
}

#[test]
fn snapshots_override_effects_by_activation_order_and_restore_base_effects() {
    let mut h = Harness::new();
    let base = AudioGroupEffects {
        lowpass_hz: 300.0,
        ..AudioGroupEffects::default()
    };
    h.handle.set_group_effects(AudioGroup::Music, base).unwrap();
    h.step();
    let first = load_mix(
        &mut h,
        "mixes/first.rvemix",
        "[groups.music]\nlowpass_hz = 1000.0\n",
    );
    let second = load_mix(
        &mut h,
        "mixes/second.rvemix",
        "[groups.music]\nvolume_db = -6.0\n",
    );
    assert_eq!(
        h.core
            .effective_group_state(AudioGroup::Music)
            .effects
            .lowpass_hz,
        1000.0
    );

    let third = load_mix(
        &mut h,
        "mixes/third.rvemix",
        "[groups.music]\nlowpass_hz = 2000.0\n",
    );
    assert_eq!(
        h.core
            .effective_group_state(AudioGroup::Music)
            .effects
            .lowpass_hz,
        2000.0
    );
    h.handle.pop_mix(third).unwrap();
    h.step();
    assert_eq!(
        h.core
            .effective_group_state(AudioGroup::Music)
            .effects
            .lowpass_hz,
        1000.0
    );
    h.handle.pop_mix(first).unwrap();
    h.step();
    assert_eq!(
        h.core.effective_group_state(AudioGroup::Music).effects,
        base
    );
    h.handle.pop_mix(second).unwrap();
    h.step();
    assert_eq!(
        h.core.effective_group_state(AudioGroup::Music).effects,
        base
    );
}

#[test]
fn mix_activated_after_loading_moves_to_the_end_of_effect_order() {
    let mut h = Harness::new();
    h.handle.push_mix("mixes/first.rvemix").unwrap();
    h.handle.push_mix("mixes/second.rvemix").unwrap();
    h.step();

    h.core.loaded_mix(
        "mixes/second.rvemix",
        Arc::new(MixSnapshot::parse("[groups.music]\nlowpass_hz = 500.0\n").unwrap()),
    );
    h.core.loaded_mix(
        "mixes/first.rvemix",
        Arc::new(MixSnapshot::parse("[groups.music]\nlowpass_hz = 2000.0\n").unwrap()),
    );

    assert_eq!(
        h.core
            .effective_group_state(AudioGroup::Music)
            .effects
            .lowpass_hz,
        2000.0
    );
}

#[test]
fn mixes_ready_in_one_poll_activate_in_push_order() {
    let mut h = Harness::new();
    let paths: Vec<_> = (0..12)
        .map(|index| format!("mixes/{index}.rvemix"))
        .collect();
    for path in &paths {
        h.handle.push_mix(path).unwrap();
    }
    h.step();

    for (index, path) in paths.iter().enumerate() {
        let bytes = format!("[groups.music]\nvolume_db = -{index}.0\n").into_bytes();
        let mut result = Some(Ok(bytes));
        h.core
            .mix_loading
            .insert(path.clone(), Box::new(move || result.take()));
    }
    h.core.poll_mix_reads();

    let active_paths: Vec<_> = h
        .core
        .active_mixes
        .iter()
        .map(|active| active.path.as_str())
        .collect();
    assert_eq!(
        active_paths,
        paths.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

#[test]
fn group_volume_update_during_long_snapshot_fade_preserves_effect_targets() {
    let mut h = Harness::new();
    let id = load_mix(
        &mut h,
        "mixes/slow.rvemix",
        "fade_in = 5.0\n[groups.music]\nvolume_db = -6.0\nlowpass_hz = 800.0\nhighpass_hz = 100.0\n",
    );
    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupState {
            group: AudioGroup::Music,
            fade_seconds,
            ..
        } if *fade_seconds == 5.0
    )));

    h.advance(Duration::from_secs(1));
    h.handle.set_group_volume(AudioGroup::Music, 0.5).unwrap();
    h.step();

    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupState {
            group: AudioGroup::Music,
            effects,
            fade_seconds,
            ..
        } if *fade_seconds == 0.005
            && effects.lowpass_hz == 800.0
            && effects.highpass_hz == 100.0
    )));
    h.handle.pop_mix(id).unwrap();
}

#[test]
fn group_settings_after_pop_use_the_snapshot_fade_targets() {
    let mut h = Harness::new();
    let base = AudioGroupEffects {
        lowpass_hz: 1200.0,
        ..AudioGroupEffects::default()
    };
    h.handle.set_group_effects(AudioGroup::Music, base).unwrap();
    h.step();
    let _ = h.sent();

    let id = load_mix(
        &mut h,
        "mixes/room.rvemix",
        "fade_out = 2.0\n[groups.music]\nlowpass_hz = 500.0\n",
    );
    let _ = h.sent();
    h.handle.pop_mix(id).unwrap();
    h.step();
    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupState {
            group: AudioGroup::Music,
            effects,
            fade_seconds: 2.0,
            ..
        } if *effects == base
    )));

    h.handle.set_group_effects(AudioGroup::Music, base).unwrap();
    h.handle.set_group_volume(AudioGroup::Music, 0.5).unwrap();
    h.step();
    let commands = h.sent();
    assert!(commands.iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupEffects {
            group: AudioGroup::Music,
            effects,
        } if *effects == base
    )));
    assert!(commands.iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupVolume {
            group: AudioGroup::Music,
            volume: 0.5,
        }
    )));
}

#[test]
fn long_snapshot_fade_keeps_currently_loud_voices_selected() {
    let mut h = Harness::new();
    h.core.mixer = None;
    for id in 1..=VOICE_SLOTS as u64 {
        let path = format!("audio/music-{id}.wav");
        h.cache_clip(&path, 4800, 48_000);
        h.handle
            .play(
                voice(id),
                &path,
                PlayRequest {
                    group: AudioGroup::Music,
                    ..request(true)
                },
            )
            .unwrap();
    }
    h.cache_clip("audio/effect.wav", 4800, 48_000);
    h.handle
        .play(
            voice(VOICE_SLOTS as u64 + 1),
            "audio/effect.wav",
            request(true),
        )
        .unwrap();
    h.step();
    assert!(!h.core.voices[&voice(VOICE_SLOTS as u64 + 1)].want_real);

    load_mix(
        &mut h,
        "mixes/slow-duck.rvemix",
        "fade_in = 5.0\n[groups.music]\nvolume_db = -12.0\n",
    );
    h.advance(Duration::from_secs(1));

    assert!(h.core.voices[&voice(VOICE_SLOTS as u64)].want_real);
    assert!(!h.core.voices[&voice(VOICE_SLOTS as u64 + 1)].want_real);
}

#[test]
fn zero_fade_mix_transitions_use_the_click_protection_floor() {
    let mut h = Harness::new();
    let id = load_mix(
        &mut h,
        "mixes/short.rvemix",
        "[groups.music]\nvolume_db = -6.0\n",
    );
    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupState {
            group: AudioGroup::Music,
            fade_seconds,
            ..
        } if *fade_seconds == 0.005
    )));
    h.handle.pop_mix(id).unwrap();
    h.step();
    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupState {
            group: AudioGroup::Music,
            volume,
            fade_seconds,
            ..
        } if (*volume - 1.0).abs() < 0.0001 && *fade_seconds == 0.005
    )));
}

#[test]
fn invalid_mix_resource_reports_failure_without_activating_a_snapshot() {
    let mut h = Harness::new();
    h.handle.push_mix("mixes/invalid.rvemix").unwrap();
    h.step();
    h.reads.send(Ok(b"unexpected = true\n".to_vec())).unwrap();
    h.step();
    assert!(h.core.active_mixes.is_empty());
    assert!(matches!(
        h.handle.poll_events().as_slice(),
        [AudioEvent::Failed(message)] if message.contains("invalid mix snapshot")
    ));
}

#[test]
fn event_snapshot_is_active_while_loading_and_is_removed_by_stop_all() {
    let mut h = Harness::new();
    let parent = voice(500);
    let event = sound_event(
        "mix = \"/mixes/duck.rvemix\"\nroot = { clip = { path = \"/audio/not-loaded.wav\" } }",
    );
    let snapshot = Arc::new(MixSnapshot::parse("[groups.music]\nvolume_db = -12.0\n").unwrap());
    h.handle
        .play_event_with_mix(
            parent,
            "events/duck.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
            Some(snapshot),
            None,
        )
        .unwrap();
    h.step();
    let child = *h.core.event_voices[&parent].children.iter().next().unwrap();
    assert_eq!(h.core.voices[&child].status, VoiceStatus::Loading);
    assert!((music_gain(&h) - 10.0_f32.powf(-12.0 / 20.0)).abs() < 0.0001);

    h.handle.stop_all().unwrap();
    h.step();
    assert!(h.core.active_mixes.is_empty());
    assert!((music_gain(&h) - 1.0).abs() < 0.0001);
    assert_eq!(h.handle.poll_events(), vec![AudioEvent::VoiceEnded(parent)]);
}

#[test]
fn failed_event_clip_releases_its_mix_snapshot() {
    let mut h = Harness::new();
    let parent = voice(501);
    let event = sound_event(
        "mix = \"/mixes/duck.rvemix\"\nroot = { clip = { path = \"/audio/broken.wav\" } }",
    );
    let snapshot = Arc::new(MixSnapshot::parse("[groups.music]\nvolume_db = -12.0\n").unwrap());
    h.handle
        .play_event_with_mix(
            parent,
            "events/duck.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
            Some(snapshot),
            None,
        )
        .unwrap();
    h.step();
    h.reads.send(Err("truncated".to_owned())).unwrap();
    h.step();
    assert!(h.core.active_mixes.is_empty());
    assert!((music_gain(&h) - 1.0).abs() < 0.0001);
    assert!(
        h.handle
            .poll_events()
            .contains(&AudioEvent::VoiceEnded(parent))
    );
}

#[test]
fn sound_event_reverb_send_is_carried_into_the_mixer_play_request() {
    let mut h = Harness::new();
    h.cache_clip("audio/send.wav", 48_000, 48_000);
    let parent = voice(509);
    let event = sound_event(
        "spatial_blend = 0.5\nreverb_send = 0.35\nroot = { clip = { path = \"/audio/send.wav\" } }",
    );
    h.handle
        .play_event(
            parent,
            "events/send.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            Some([1.0, 0.0, 0.0]),
        )
        .unwrap();
    h.step();
    assert_eq!(h.core.event_voices[&parent].request.reverb_send, 0.35);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play { request, .. }] if request.reverb_send == 0.35
    ));
}

#[test]
fn event_snapshot_covers_virtual_voice_and_is_removed_when_it_finishes() {
    let mut h = Harness::new();
    h.cache_clip("audio/short.wav", 4800, 48_000);
    let parent = voice(502);
    let event = sound_event(
        "group = \"music\"\nmix = \"/mixes/duck.rvemix\"\nroot = { clip = { path = \"/audio/short.wav\" } }",
    );
    let snapshot = Arc::new(MixSnapshot::parse("[groups.music]\nvolume_db = -12.0\n").unwrap());
    h.handle
        .play_event_with_mix(
            parent,
            "events/short.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
            Some(snapshot),
            None,
        )
        .unwrap();
    h.step();
    let child = *h.core.event_voices[&parent].children.iter().next().unwrap();
    assert!(h.core.voices[&child].started_before);
    h.core.device_lost();
    assert_eq!(h.core.voices[&child].status, VoiceStatus::Virtual);
    assert!((music_gain(&h) - 10.0_f32.powf(-12.0 / 20.0)).abs() < 0.0001);

    h.advance(Duration::from_millis(120));
    assert!(h.core.active_mixes.is_empty());
    assert!((music_gain(&h) - 1.0).abs() < 0.0001);
    assert_eq!(h.handle.poll_events(), vec![AudioEvent::VoiceEnded(parent)]);
}

#[test]
fn snapshot_gain_changes_virtual_voice_selection() {
    let mut h = Harness::new();
    h.core.mixer = None;
    for id in 1..=VOICE_SLOTS as u64 {
        let path = format!("audio/music-{id}.wav");
        h.cache_clip(&path, 4800, 48_000);
        h.handle
            .play(
                voice(id),
                &path,
                PlayRequest {
                    group: AudioGroup::Music,
                    ..request(true)
                },
            )
            .unwrap();
    }
    h.cache_clip("audio/effect.wav", 4800, 48_000);
    h.handle
        .play(
            voice(VOICE_SLOTS as u64 + 1),
            "audio/effect.wav",
            request(true),
        )
        .unwrap();
    h.step();
    assert!(!h.core.voices[&voice(VOICE_SLOTS as u64 + 1)].want_real);

    load_mix(
        &mut h,
        "mixes/music-duck.rvemix",
        "[groups.music]\nvolume_db = -12.0\n",
    );
    h.advance(SCHEDULE_PERIOD);
    assert!(h.core.voices[&voice(VOICE_SLOTS as u64 + 1)].want_real);
    assert!(!h.core.voices[&voice(VOICE_SLOTS as u64)].want_real);
}

#[test]
fn device_reopen_restores_snapshot_state_without_a_ramp() {
    let mut h = Harness::new();
    let _id = load_mix(
        &mut h,
        "/mixes/duck.rvemix",
        "fade_in = 2.0\n[groups.music]\nvolume_db = -12.0\nlowpass_hz = 800.0\n",
    );
    h.handle.set_group_volume(AudioGroup::Effects, 0.5).unwrap();
    h.step();
    let _ = h.sent();
    h.core.device_lost();
    let (producer, mut commands) = RingBuffer::new(MIXER_CAPACITY);
    h.core.device_opened(producer);
    let restored: Vec<_> = std::iter::from_fn(|| commands.pop().ok()).collect();
    assert!(
        restored.iter().any(|command| matches!(
            command,
            MixerCommand::SetGroupState {
                group: AudioGroup::Music,
                volume,
                effects,
                fade_seconds: 0.0,
            } if (*volume - 10.0_f32.powf(-12.0 / 20.0)).abs() < 0.0001
                && effects.lowpass_hz == 800.0
        )),
        "{restored:?}"
    );
    assert!(restored.iter().any(|command| matches!(
        command,
        MixerCommand::SetGroupVolumeImmediate {
            group: AudioGroup::Effects,
            volume: 0.5,
        }
    )));
}

#[test]
fn clearing_bridge_mixes_after_shutdown_is_silent() {
    let (engine, handle) = AudioEngine::new(AudioConfig::default());
    let worker = thread::spawn(move || engine.run());
    handle.shutdown();
    worker.join().unwrap();

    assert_eq!(handle.clear_bridge_mixes(), Ok(()));
}

#[test]
fn bridge_scene_replacement_keeps_manual_mix_until_bridge_drop() {
    let mut h = Harness::new();
    let id = load_mix(
        &mut h,
        "/mixes/room.rvemix",
        "[groups.ambient]\nvolume_db = -4.0\n",
    );
    let document = SceneDocument::parse(
        "scenes/empty.rvescene",
        "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
    )
    .unwrap();
    let world = World::from_document(&document).unwrap();
    let mut bridge = AudioBridge::new(h.handle.clone());
    bridge.scene_replaced(&world, &SoundEventCatalog::default());
    h.step();
    assert!(
        h.core
            .active_mixes
            .iter()
            .any(|active| active.owner == MixOwner::Manual(id))
    );

    drop(bridge);
    h.step();
    assert!(
        !h.core
            .active_mixes
            .iter()
            .any(|active| active.owner == MixOwner::Manual(id))
    );
    assert!((h.core.effective_group_state(AudioGroup::Ambient).gain - 1.0).abs() < 0.0001);
}

#[test]
fn stop_before_the_clip_loads_cancels_the_play() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.handle.stop(voice(1)).unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    let sent = h.sent();
    assert!(
        sent.iter()
            .all(|command| matches!(command, MixerCommand::Stop { .. })),
        "{sent:?}"
    );
    assert_eq!(h.reads(), 1);
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(
        h.handle.poll_events(),
        vec![AudioEvent::VoiceEnded(voice(1))]
    );
}

#[test]
fn ready_clip_is_sent_to_the_mixer_on_its_lane_and_cached_for_later_plays() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    match h.sent().as_slice() {
        [
            MixerCommand::Play {
                voice: id,
                emitter,
                clip,
                ..
            },
        ] => {
            assert_eq!(*id, voice(1));
            assert_eq!(*emitter, 0);
            assert_eq!(clip.frames(), 2205);
        }
        other => panic!("ожидалась команда Play: {other:?}"),
    }

    h.handle
        .play(voice(2), "audio/hum.wav", request(false))
        .unwrap();
    h.step();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play { voice: id, .. }] if *id == voice(2)
    ));
    assert_eq!(h.reads(), 1, "второй запуск берёт клип из кеша");
}

#[test]
fn a_clip_that_cannot_be_read_releases_its_lane_and_plays_nothing() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/missing.wav", request(false))
        .unwrap();
    h.reads.send(Err("не найден".to_owned())).unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert!(h.sent().is_empty());
    let events = h.handle.poll_events();
    assert!(
        matches!(
            events.as_slice(),
            [AudioEvent::Failed(message), AudioEvent::VoiceEnded(ended)]
                if message.contains("audio/missing.wav") && *ended == voice(1)
        ),
        "{events:?}"
    );

    h.handle
        .play(voice(2), "audio/missing.wav", request(false))
        .unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(2)), None);
    assert_eq!(h.reads(), 1, "отказавший путь не читается повторно");
}

#[test]
fn corrupt_bytes_fail_the_clip_and_release_its_lane() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.reads.send(Ok(b"not a wav".to_vec())).unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert!(h.sent().is_empty());
}

#[test]
fn clip_over_the_cache_budget_fails_without_panicking() {
    let mut h = Harness::new();
    h.core.cache_bytes = CACHE_LIMIT_BYTES;
    h.handle
        .play(voice(1), "audio/big.wav", request(false))
        .unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert!(h.sent().is_empty());
}

#[test]
fn stop_all_drops_every_waiting_play() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.handle
        .play(voice(2), "audio/hum.wav", request(false))
        .unwrap();
    h.handle.stop_all().unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    assert!(h.sent().is_empty(), "waiting voices end in Core");
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(h.handle.lane_of(voice(2)), None);
    let mut ended: Vec<_> = h
        .handle
        .poll_events()
        .into_iter()
        .filter_map(|event| match event {
            AudioEvent::VoiceEnded(id) => Some(id),
            AudioEvent::Failed(_) => None,
        })
        .collect();
    ended.sort_by_key(|id| id.get());
    assert_eq!(ended, vec![voice(1), voice(2)]);
}

#[test]
fn ended_voice_frees_its_lane_and_reports_the_event() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    assert!(matches!(h.sent().as_slice(), [MixerCommand::Play { .. }]));
    h.complete_voice(voice(1));
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(
        h.handle.poll_events(),
        vec![AudioEvent::VoiceEnded(voice(1))]
    );
}

#[test]
fn layered_event_emits_one_parent_end_after_its_last_child() {
    let mut h = Harness::new();
    h.cache_clip("audio/a.wav", 100, 48_000);
    h.cache_clip("audio/b.wav", 100, 48_000);
    let event = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/a.wav\" } }, { clip = { path = \"/audio/b.wav\" } }] } }",
    );
    let parent = voice(40);
    h.handle
        .play_event(
            parent,
            "events/layer.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    let children: Vec<_> = h
        .sent()
        .into_iter()
        .filter_map(|command| match command {
            MixerCommand::Play { voice, .. } => Some(voice),
            _ => None,
        })
        .collect();
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|child| *child != parent));

    h.complete_voice(children[0]);
    assert!(h.handle.poll_events().is_empty());
    h.complete_voice(children[1]);
    assert_eq!(h.handle.poll_events(), vec![AudioEvent::VoiceEnded(parent)]);
    assert_eq!(h.handle.lane_of(parent), None);
}

#[test]
fn synchronous_event_child_failure_does_not_end_parent_before_other_children() {
    let mut h = Harness::new();
    h.core.failed.insert("audio/bad.wav".to_owned());
    h.cache_clip("audio/good.wav", 100, 48_000);
    let event = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/bad.wav\" } }, { clip = { path = \"/audio/good.wav\" } }] } }",
    );
    let parent = voice(46);
    h.handle
        .play_event(
            parent,
            "events/failure.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();

    let children: Vec<_> = h
        .sent()
        .into_iter()
        .filter_map(|command| match command {
            MixerCommand::Play { voice, .. } => Some(voice),
            _ => None,
        })
        .collect();
    assert_eq!(children.len(), 1, "good child must still start");
    assert!(h.handle.poll_events().is_empty());

    h.complete_voice(children[0]);
    assert_eq!(h.handle.poll_events(), vec![AudioEvent::VoiceEnded(parent)]);
}

#[test]
fn evicting_a_starting_events_sibling_does_not_end_the_parent_early() {
    let mut h = Harness::new();
    h.cache_clip("audio/fill.wav", 480_000, 48_000);
    h.cache_clip("audio/quiet.wav", 480_000, 48_000);
    h.cache_clip("audio/loud.wav", 480_000, 48_000);
    let repeated = (0..255)
        .map(|_| "{ clip = { path = \"/audio/fill.wav\" } }")
        .collect::<Vec<_>>()
        .join(",");
    let filler = sound_event(&format!(
        "root = {{ layer = {{ children = [{repeated}] }} }}"
    ));
    let last_filler = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/fill.wav\" } }, { clip = { path = \"/audio/fill.wav\" } }, { clip = { path = \"/audio/fill.wav\" } }, { clip = { path = \"/audio/fill.wav\" } }, { clip = { path = \"/audio/fill.wav\" } }, { clip = { path = \"/audio/fill.wav\" } }, { clip = { path = \"/audio/fill.wav\" } }] } }",
    );
    for index in 0..8 {
        h.handle
            .play_event(
                voice(800_000 + index),
                "events/filler.rvesound",
                Some(Arc::clone(&filler)),
                1.0,
                0.0,
                BTreeMap::new(),
                None,
            )
            .unwrap();
        h.step();
    }
    h.handle
        .play_event(
            voice(800_008),
            "events/last-filler.rvesound",
            Some(last_filler),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    assert_eq!(
        h.core
            .event_children
            .values()
            .filter(|child| child.active)
            .count(),
        MAX_EVENT_CHILD_VOICES - 1
    );

    let event = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/quiet.wav\", volume_db_random = [-120.0, -120.0] } }, { clip = { path = \"/audio/loud.wav\" } }] } }",
    );
    let parent = voice(800_009);
    h.handle
        .play_event(
            parent,
            "events/sibling.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();

    let children: Vec<_> = h
        .core
        .event_children
        .iter()
        .filter_map(|(&id, child)| (child.parent == parent && child.active).then_some(id))
        .collect();
    assert_eq!(children.len(), 1, "the loud child must replace its sibling");
    assert_eq!(
        h.handle
            .poll_events()
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        0
    );

    h.core.terminal_voice(children[0]);
    let events = h.handle.poll_events();
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        1,
        "events={events:?}, event={:?}, children={:?}",
        h.core.event_voices.get(&parent).map(|event| (
            event.starting,
            event.ended,
            event.children.len()
        )),
        h.core
            .event_children
            .iter()
            .filter_map(|(&id, child)| (child.parent == parent).then_some((id, child.active)))
            .collect::<Vec<_>>()
    );
}

#[test]
fn stopping_an_event_emits_one_parent_end() {
    let mut h = Harness::new();
    h.cache_clip("audio/a.wav", 48_000, 48_000);
    h.cache_clip("audio/b.wav", 48_000, 48_000);
    let event = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/a.wav\" } }, { clip = { path = \"/audio/b.wav\" } }] } }",
    );
    let parent = voice(47);
    h.handle
        .play_event(
            parent,
            "events/stop.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    let children: Vec<_> = h.core.event_voices[&parent]
        .children
        .iter()
        .copied()
        .collect();

    h.handle.stop(parent).unwrap();
    h.step();
    for child in children {
        h.complete_voice(child);
    }

    assert_eq!(
        h.handle
            .poll_events()
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        1
    );
    assert_eq!(h.handle.lane_of(parent), None);
    assert!(h.core.event_children.is_empty());
}

#[test]
fn stop_all_emits_one_parent_end_for_an_event() {
    let mut h = Harness::new();
    h.cache_clip("audio/a.wav", 48_000, 48_000);
    h.cache_clip("audio/b.wav", 48_000, 48_000);
    let event = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/a.wav\" } }, { clip = { path = \"/audio/b.wav\" } }] } }",
    );
    let parent = voice(48);
    h.handle
        .play_event(
            parent,
            "events/stop-all.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    let children: Vec<_> = h.core.event_voices[&parent]
        .children
        .iter()
        .copied()
        .collect();

    h.handle.stop_all().unwrap();
    h.step();
    for child in children {
        h.complete_voice(child);
    }

    assert_eq!(
        h.handle
            .poll_events()
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        1
    );
    assert_eq!(h.handle.lane_of(parent), None);
    assert!(h.core.event_children.is_empty());
}

#[test]
fn a_virtual_event_child_uses_accumulated_pitch_position() {
    let mut h = Harness::new();
    h.cache_clip("audio/long.wav", 480_000, 48_000);
    let event = sound_event(
        "parameters = { speed = { min = 0.0, max = 1.0, default = 0.0 } }\nroot = { clip = { path = \"/audio/long.wav\", volume_by = { param = \"speed\", points = [[0.0, 1.0], [1.0, 0.0]] }, pitch_by = { param = \"speed\", points = [[0.0, 1.0], [1.0, 3.0]] } } }",
    );
    let parent = voice(49);
    h.handle
        .play_event(
            parent,
            "events/pitch.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    let child = *h.core.event_voices[&parent].children.iter().next().unwrap();
    let playback_id = h.core.voices[&child].status.playback().unwrap();
    h.advance(Duration::from_secs(4));
    assert_eq!(h.core.position_frames(&h.core.voices[&child]), 192_000.0);

    h.handle.set_param(parent, "speed", 1.0).unwrap();
    h.step();
    h.advance(Duration::from_secs(1));
    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::Virtualize { playback_id: id } if *id == playback_id
    )));
    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
    h.core.playback_retired(playback_id);

    let Some(voice) = h.core.voices.get(&child) else {
        panic!("virtual child ended before reaching the clip's end");
    };
    assert_eq!(h.core.position_frames(voice), 336_000.0);
    assert!(h.handle.poll_events().is_empty());

    h.core.start_clip(child);
    assert!(h.sent().iter().any(|command| matches!(
        command,
        MixerCommand::Play { voice: id, start_frame, .. }
            if *id == child && *start_frame == 336_000
    )));
    h.complete_voice(child);
    assert_eq!(h.handle.poll_events(), vec![AudioEvent::VoiceEnded(parent)]);
    assert_eq!(h.handle.lane_of(parent), None);
    assert!(h.core.event_children.is_empty());
}

#[test]
fn live_parameters_update_the_volume_and_pitch_of_playing_children() {
    let mut h = Harness::new();
    h.cache_clip("audio/default.wav", 100, 48_000);
    h.cache_clip("audio/alternate.wav", 200, 48_000);
    let event = sound_event(
        "parameters = { mode = { min = 0.0, max = 1.0, default = 0.0 }, amount = { min = 0.0, max = 1.0, default = 0.0 } }\nroot = { layer = { children = [{ clip = { path = \"/audio/default.wav\", volume_by = { param = \"amount\", points = [[0.0, 0.0], [1.0, 1.0]] } } }, { clip = { path = \"/audio/alternate.wav\", pitch_by = { param = \"amount\", points = [[0.0, 1.0], [1.0, 2.0]] } } }] } }",
    );
    let parent = voice(41);
    h.handle
        .play_event(
            parent,
            "events/live.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.handle.set_param(parent, "amount", 1.0).unwrap();
    h.step();
    let commands = h.sent();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, MixerCommand::Play { .. }))
            .count(),
        2
    );
    assert!(commands.iter().any(|command| matches!(
        command,
        MixerCommand::SetVoiceVolume { volume, .. } if *volume == 1.0
    )));
    assert!(commands.iter().any(|command| matches!(
        command,
        MixerCommand::SetVoicePitch { pitch, .. } if *pitch == 2.0
    )));
    assert!(
        h.core
            .voices
            .values()
            .any(|voice| voice.request.volume == 1.0)
    );
    assert!(
        h.core
            .voices
            .values()
            .any(|voice| voice.request.pitch == 2.0)
    );
}

#[test]
fn switch_selects_a_case_from_the_initial_parameter() {
    let mut h = Harness::new();
    h.cache_clip("audio/default.wav", 100, 48_000);
    h.cache_clip("audio/alternate.wav", 200, 48_000);
    let event = sound_event(
        "parameters = { mode = { min = 0.0, max = 1.0, default = 0.0 } }\nroot = { switch = { param = \"mode\", cases = [{ value = 1.0, node = { clip = { path = \"/audio/alternate.wav\" } } }], default = { clip = { path = \"/audio/default.wav\" } } } }",
    );
    let parent = voice(45);
    h.handle
        .play_event(
            parent,
            "events/switch.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::from([("mode".to_owned(), 1.0)]),
            None,
        )
        .unwrap();
    h.step();
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play { clip, .. }] if clip.frames() == 200
    ));
}

#[test]
fn parameters_apply_before_a_child_clip_is_ready() {
    let mut h = Harness::new();
    let event = sound_event(
        "parameters = { amount = { min = 0.0, max = 1.0, default = 0.0 } }\nroot = { clip = { path = \"/audio/later.wav\", volume_by = { param = \"amount\", points = [[0.0, 0.0], [1.0, 1.0]] } } }",
    );
    let parent = voice(42);
    h.handle
        .play_event(
            parent,
            "events/later.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.handle.set_param(parent, "amount", 1.0).unwrap();
    h.step();
    assert_eq!(h.reads(), 1);
    assert_eq!(h.core.voices.values().next().unwrap().request.volume, 1.0);
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    h.advance(SCHEDULE_PERIOD);
    let commands = h.sent();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            MixerCommand::Play { request, .. } if request.volume == 1.0
        )),
        "{commands:?}"
    );
}

#[test]
fn unknown_and_out_of_range_event_parameters_fail_once_per_parameter() {
    let mut h = Harness::new();
    h.cache_clip("audio/param.wav", 100, 48_000);
    let event = sound_event(
        "parameters = { amount = { min = 0.0, max = 1.0, default = 0.0 } }\nroot = { clip = { path = \"/audio/param.wav\" } }",
    );
    let parent = voice(43);
    h.handle
        .play_event(
            parent,
            "events/params.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.handle.set_param(parent, "unknown", 0.5).unwrap();
    h.handle.set_param(parent, "unknown", 0.75).unwrap();
    h.handle.set_param(parent, "amount", 2.0).unwrap();
    h.handle.set_param(parent, "amount", 3.0).unwrap();
    h.step();
    let failures: Vec<_> = h
        .handle
        .poll_events()
        .into_iter()
        .filter_map(|event| match event {
            AudioEvent::Failed(message) => Some(message),
            AudioEvent::VoiceEnded(_) => None,
        })
        .collect();
    assert_eq!(failures.len(), 2, "{failures:?}");
    assert!(failures.iter().any(|message| message.contains("unknown")));
    assert!(failures.iter().any(|message| message.contains("amount")));
}

#[test]
fn missing_event_clip_reports_one_failure_and_one_parent_end() {
    let mut h = Harness::new();
    let event = sound_event(
        "root = { layer = { children = [{ clip = { path = \"/audio/missing.wav\" } }, { clip = { path = \"/audio/missing.wav\" } }] } }",
    );
    let parent = voice(44);
    h.handle
        .play_event(
            parent,
            "events/missing.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    assert_eq!(h.reads(), 1);
    h.reads.send(Err("not found".to_owned())).unwrap();
    h.step();
    let events = h.handle.poll_events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AudioEvent::Failed(_)))
            .count(),
        1,
        "{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        1,
        "{events:?}"
    );
}

#[test]
fn unknown_event_reports_failure_and_ends_without_playing_a_clip() {
    let mut h = Harness::new();
    let parent = voice(51);
    h.handle
        .play_event(
            parent,
            "events/unknown.rvesound",
            None,
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();

    assert!(h.sent().is_empty());
    let events = h.handle.poll_events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AudioEvent::Failed(message) if message.contains("events/unknown.rvesound")))
            .count(),
        1,
        "{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        1,
        "{events:?}"
    );
    assert_eq!(h.handle.lane_of(parent), None);
}

#[test]
fn oversized_file_is_rejected_before_its_bytes_are_read() {
    let started = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&started);
    let mut poll = guarded_read(
        || Some(Ok(MAX_CLIP_FILE_BYTES + 1)),
        move || {
            flag.store(true, AtomicOrdering::Relaxed);
            Ok(Box::new(|| None) as ReadPoll)
        },
        MAX_CLIP_FILE_BYTES,
    );
    assert!(matches!(poll(), Some(Err(message)) if message.contains("лимита")));
    assert!(!started.load(AtomicOrdering::Relaxed));
}

#[test]
fn file_within_the_limit_is_read_once_its_size_is_known() {
    let mut size_pending = true;
    let mut poll = guarded_read(
        move || {
            if size_pending {
                size_pending = false;
                None
            } else {
                Some(Ok(4))
            }
        },
        move || Ok(Box::new(|| Some(Ok(vec![1u8, 2, 3, 4]))) as ReadPoll),
        MAX_CLIP_FILE_BYTES,
    );
    assert!(poll().is_none(), "размер ещё не получен");
    assert!(poll().is_none(), "чтение начато, байт пока нет");
    assert_eq!(poll(), Some(Ok(vec![1u8, 2, 3, 4])));
}

#[test]
fn preload_starts_one_read_per_path() {
    let mut h = Harness::new();
    h.handle
        .preload(vec!["audio/hum.wav".to_owned(), "audio/hum.wav".to_owned()])
        .unwrap();
    h.step();
    assert_eq!(h.reads(), 1);
}

#[test]
fn commands_beyond_the_mixer_ring_wait_in_order_and_none_are_lost() {
    let mut h = Harness::new();
    let total = MIXER_CAPACITY + 16;
    for index in 0..total {
        h.core.send_mixer(MixerCommand::SetGroupVolume {
            group: AudioGroup::Music,
            volume: index as f32,
        });
    }
    assert_eq!(
        h.core.outbox.len(),
        16,
        "кольцо вмещает MIXER_CAPACITY команд"
    );
    let mut received = h.sent();
    h.core.flush_mixer();
    received.extend(h.sent());
    let volumes: Vec<f32> = received
        .iter()
        .map(|command| match command {
            MixerCommand::SetGroupVolume { volume, .. } => *volume,
            other => panic!("неожиданная команда: {other:?}"),
        })
        .collect();
    assert_eq!(volumes, (0..total).map(|i| i as f32).collect::<Vec<_>>());
}

#[test]
fn delayed_play_keeps_a_queued_virtualization_when_the_ring_frees() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    for _ in 0..MIXER_CAPACITY {
        h.core.send_mixer(MixerCommand::SetPaused(false));
    }
    h.handle
        .play(
            voice(1),
            "loop.wav",
            PlayRequest {
                spatial_blend: 1.0,
                ..spatial_request(true)
            },
        )
        .unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    let playback_id = match h.core.playbacks.keys().copied().next() {
        Some(id) => id,
        None => panic!("ожидалась попытка воспроизведения"),
    };
    assert_eq!(h.core.outbox.len(), 1);

    h.handle.set_emitter(voice(1), [100.0, 0.0, 0.0]);
    h.advance(SCHEDULE_PERIOD);
    assert_eq!(h.core.outbox.len(), 2);
    assert_eq!(
        h.core.playbacks[&playback_id].location,
        PlaybackLocation::Tail
    );

    let _ = h.sent();
    h.core.flush_mixer();
    assert!(matches!(
        h.sent().as_slice(),
        [
            MixerCommand::Play { playback_id: started, .. },
            MixerCommand::Virtualize { playback_id: virtualized },
        ] if *started == playback_id && *virtualized == playback_id
    ));
    assert_eq!(
        h.core.playbacks[&playback_id].location,
        PlaybackLocation::Tail
    );
    assert_eq!(h.core.tail_count(), 1);
}

#[test]
fn shutdown_ends_run_even_when_the_command_queue_is_full() {
    let (engine, handle) = AudioEngine::new(AudioConfig::default());
    for _ in 0..COMMAND_CAPACITY {
        handle.preload(Vec::new()).unwrap();
    }
    assert_eq!(handle.preload(Vec::new()), Err(AudioError::QueueFull));
    handle.shutdown();
    // Таймаут — только страховка от зависания: без флага run не вернётся.
    let (done_tx, done_rx) = flume::bounded(1);
    thread::spawn(move || {
        engine.run();
        let _ = done_tx.send(());
    });
    assert!(done_rx.recv_timeout(Duration::from_secs(10)).is_ok());
}

#[test]
fn cancelled_decoder_skips_the_queued_jobs() {
    let jobs = |count: usize| {
        let (tx, rx) = flume::unbounded();
        for index in 0..count {
            tx.send(DecodeJob {
                path: format!("audio/{index}.wav"),
                bytes: wav_bytes(2205),
            })
            .unwrap();
        }
        drop(tx);
        rx
    };
    let (results_tx, results_rx) = flume::unbounded();
    decode_loop(jobs(3), results_tx, &AtomicBool::new(true));
    assert!(results_rx.try_iter().next().is_none());

    let (results_tx, results_rx) = flume::unbounded();
    decode_loop(jobs(3), results_tx, &AtomicBool::new(false));
    assert_eq!(results_rx.try_iter().count(), 3);
}

#[test]
fn stopped_voice_keeps_its_lane_until_the_mixer_reports_it_ended() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    let _ = h.sent();

    h.handle.stop(voice(1)).unwrap();
    h.handle
        .play(voice(2), "audio/hum.wav", request(false))
        .unwrap();
    assert_eq!(
        h.handle.lane_of(voice(1)),
        Some(0),
        "затухающий голос держит слот"
    );
    assert_eq!(
        h.handle.lane_of(voice(2)),
        Some(1),
        "новый запуск получает другой слот"
    );
    h.step();
    h.advance(SCHEDULE_PERIOD);
    assert!(
        matches!(
            h.sent().as_slice(),
            [
                MixerCommand::Stop { playback_id: stopped },
                MixerCommand::Play { voice: started, emitter: 1, .. },
            ] if *stopped == PlaybackId(0) && *started == voice(2)
        ),
        "порядок: Stop старого, затем Play нового"
    );

    h.complete_voice(voice(1));
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(h.handle.lane_of(voice(2)), Some(1));
}

#[test]
fn stop_fade_during_virtualization_fades_the_tail_and_ends_once() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    h.handle
        .play(
            voice(1),
            "loop.wav",
            PlayRequest {
                spatial_blend: 1.0,
                ..spatial_request(true)
            },
        )
        .unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    let playback_id = match h.sent().as_slice() {
        [MixerCommand::Play { playback_id, .. }] => *playback_id,
        commands => panic!("ожидался запуск клипа: {commands:?}"),
    };

    h.handle.set_emitter(voice(1), [100.0, 0.0, 0.0]);
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Virtualize { playback_id: sent }] if *sent == playback_id
    ));

    h.handle.stop_fade(voice(1), 0.25).unwrap();
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::FadeOut { playback_id: sent, seconds: 0.25 }] if *sent == playback_id
    ));

    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
    h.core.playback_retired(playback_id);
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(
        h.handle.poll_events(),
        vec![AudioEvent::VoiceEnded(voice(1))]
    );
    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
    assert!(h.handle.poll_events().is_empty());
}

#[test]
fn stopping_during_virtualization_ends_when_the_tail_returns() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    h.handle
        .play(
            voice(1),
            "loop.wav",
            PlayRequest {
                spatial_blend: 1.0,
                ..spatial_request(true)
            },
        )
        .unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    let playback_id = match h.sent().as_slice() {
        [MixerCommand::Play { playback_id, .. }] => *playback_id,
        other => panic!("ожидался Play: {other:?}"),
    };

    h.handle.set_emitter(voice(1), [100.0, 0.0, 0.0]);
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Virtualize { playback_id: sent }] if *sent == playback_id
    ));
    h.handle.stop_fade(voice(1), 10.0).unwrap();
    h.dispatch_commands();

    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
    h.core.playback_retired(playback_id);
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(
        h.handle.poll_events(),
        vec![AudioEvent::VoiceEnded(voice(1))]
    );
}

#[test]
fn cached_audible_clip_starts_during_play_command_at_frame_zero() {
    let mut h = Harness::new();
    h.cache_clip("ready.wav", 48_000, 48_000);
    h.handle
        .play(voice(1), "ready.wav", request(false))
        .unwrap();
    h.dispatch_commands();
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play {
            voice: started,
            start_frame: 0,
            ..
        }] if *started == voice(1)
    ));
}

#[test]
fn real_one_shot_waits_for_the_mixer_end_event() {
    let mut h = Harness::new();
    h.cache_clip("short.wav", 4_800, 48_000);
    h.handle
        .play(voice(1), "short.wav", request(false))
        .unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    let playback_id = match h.sent().as_slice() {
        [MixerCommand::Play { playback_id, .. }] => *playback_id,
        other => panic!("ожидался Play: {other:?}"),
    };

    h.advance(Duration::from_secs(1));
    assert!(h.sent().is_empty(), "часы Core не останавливают real голос");
    assert_eq!(
        h.core.voices[&voice(1)].status,
        VoiceStatus::Real(playback_id)
    );

    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
    h.core.playback_retired(playback_id);
    assert_eq!(h.handle.lane_of(voice(1)), None);
}

#[test]
fn looping_voices_without_a_device_remain_virtual_and_alive() {
    let mut h = Harness::new();
    h.core.mixer = None;
    h.handle
        .play(voice(1), "audio/hum.wav", request(true))
        .unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.handle.poll_events().is_empty());

    h.handle
        .play(voice(2), "audio/hum.wav", request(true))
        .unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(2)), Some(1));
    assert!(h.handle.poll_events().is_empty());
}

fn transition_count(commands: &[MixerCommand]) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                MixerCommand::Play { .. }
                    | MixerCommand::PlayStream { .. }
                    | MixerCommand::Virtualize { .. }
                    | MixerCommand::Stop { .. }
                    | MixerCommand::FadeOut { .. }
            )
        })
        .count()
}

#[test]
fn fading_voices_do_not_consume_transition_budget_or_repeat_fade_commands() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    for id in 1..=9 {
        h.handle.play(voice(id), "loop.wav", request(true)).unwrap();
    }
    h.dispatch_commands();
    h.core.tick(h.now);
    assert_eq!(
        h.sent()
            .iter()
            .filter(|command| matches!(command, MixerCommand::Play { .. }))
            .count(),
        MAX_TRANSITIONS_PER_TICK
    );

    for id in 1..=8 {
        h.handle.stop_fade(voice(id), 10.0).unwrap();
    }
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    let commands = h.sent();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, MixerCommand::FadeOut { .. }))
            .count(),
        8
    );
    assert!(commands.iter().any(|command| matches!(
        command,
        MixerCommand::Play { voice: started, .. } if *started == voice(9)
    )));

    h.advance(SCHEDULE_PERIOD);
    assert!(
        h.sent()
            .iter()
            .all(|command| !matches!(command, MixerCommand::FadeOut { .. }))
    );
}

#[test]
fn an_existing_fade_does_not_block_a_new_immediate_start() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    h.handle.play(voice(1), "loop.wav", request(true)).unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play { voice: started, .. }] if *started == voice(1)
    ));

    h.handle.stop_fade(voice(1), 10.0).unwrap();
    h.dispatch_commands();
    h.handle.play(voice(2), "loop.wav", request(true)).unwrap();
    h.dispatch_commands();
    h.core.flush_mixer();

    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play {
            voice: started,
            start_frame: 0,
            ..
        }] if *started == voice(2)
    ));
}

#[test]
fn a_new_stop_can_shorten_a_fade_without_repeating_it_each_tick() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    h.handle.play(voice(1), "loop.wav", request(true)).unwrap();
    h.dispatch_commands();
    let playback_id = match h.sent().as_slice() {
        [MixerCommand::Play { playback_id, .. }] => *playback_id,
        other => panic!("ожидался Play: {other:?}"),
    };

    h.handle.stop_fade(voice(1), 10.0).unwrap();
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::FadeOut { playback_id: sent, seconds: 10.0 }] if *sent == playback_id
    ));
    h.advance(SCHEDULE_PERIOD);
    assert!(h.sent().is_empty(), "одинаковый FadeOut не повторяется");

    h.handle.stop(voice(1)).unwrap();
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Stop { playback_id: sent }] if *sent == playback_id
    ));
}

#[test]
fn core_selects_sixty_four_audible_voices_and_follows_the_listener() {
    let mut h = Harness::new();
    h.cache_clip("shared.wav", 1_000_000, 48_000);
    let request = PlayRequest {
        spatial: Some(Distances {
            min: 1.0,
            max: 30.0,
        }),
        spatial_blend: 1.0,
        ..request(true)
    };
    for id in 1..=200 {
        h.handle.play(voice(id), "shared.wav", request).unwrap();
        let position = if id <= 136 { 100.0 } else { 0.0 };
        h.handle.set_emitter(voice(id), [position, 0.0, 0.0]);
    }
    h.dispatch_commands();
    h.core.tick(h.now);
    assert!(transition_count(&h.sent()) <= MAX_TRANSITIONS_PER_TICK);
    for _ in 0..7 {
        h.advance(SCHEDULE_PERIOD);
        let commands = h.sent();
        assert!(transition_count(&commands) <= MAX_TRANSITIONS_PER_TICK);
    }
    let expected: HashSet<_> = (137..=200).map(voice).collect();
    assert_eq!(h.real_voices(), expected);

    h.handle
        .set_listener([100.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    for _ in 0..24 {
        h.advance(SCHEDULE_PERIOD);
        let commands = h.sent();
        assert!(transition_count(&commands) <= MAX_TRANSITIONS_PER_TICK);
        for command in commands {
            if let MixerCommand::Virtualize { playback_id } = command {
                h.core
                    .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
                h.core.playback_retired(playback_id);
            }
        }
    }
    let expected: HashSet<_> = (1..=64).map(voice).collect();
    assert_eq!(h.real_voices(), expected);
}

#[test]
fn partial_spatial_voice_remains_audible_beyond_its_max_distance() {
    let mut h = Harness::new();
    h.cache_clip("shared.wav", 1_000_000, 48_000);
    for id in 1..=64 {
        let quiet = PlayRequest {
            volume: 0.4,
            ..request(true)
        };
        h.handle.play(voice(id), "shared.wav", quiet).unwrap();
    }
    let partial = PlayRequest {
        spatial: Some(Distances {
            min: 1.0,
            max: 30.0,
        }),
        spatial_blend: 0.5,
        ..request(true)
    };
    h.handle.play(voice(65), "shared.wav", partial).unwrap();
    h.handle.set_emitter(voice(65), [100.0, 0.0, 0.0]);
    h.dispatch_commands();
    h.core.tick(h.now);
    assert!(transition_count(&h.sent()) <= MAX_TRANSITIONS_PER_TICK);
    for _ in 0..7 {
        h.advance(SCHEDULE_PERIOD);
        let commands = h.sent();
        assert!(transition_count(&commands) <= MAX_TRANSITIONS_PER_TICK);
    }
    assert!(h.real_voices().contains(&voice(65)));
    assert!(!h.real_voices().contains(&voice(64)));
}

#[test]
fn a_paused_clock_keeps_an_unstarted_one_shot_alive() {
    let mut h = Harness::new();
    h.core.mixer = None;
    h.cache_clip("short.wav", 4_800, 48_000);
    h.handle
        .play(voice(1), "short.wav", request(false))
        .unwrap();
    h.step();
    h.advance(Duration::from_millis(50));
    h.handle.set_paused(true).unwrap();
    h.step();
    h.advance(Duration::from_millis(200));
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.handle.poll_events().is_empty());

    h.handle.set_paused(false).unwrap();
    h.step();
    h.advance(Duration::from_millis(50));
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.handle.poll_events().is_empty());
    h.advance(Duration::from_secs(1));
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.handle.poll_events().is_empty());
}

#[test]
fn returning_clip_voice_starts_at_its_logical_frame() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    h.handle.play(voice(1), "loop.wav", request(true)).unwrap();
    h.step();
    let first_playback = match h.sent().as_slice() {
        [
            MixerCommand::Play {
                voice: id,
                playback_id,
                start_frame: 0,
                ..
            },
        ] if *id == voice(1) => *playback_id,
        other => panic!("ожидался первый запуск: {other:?}"),
    };

    h.advance(Duration::from_millis(100));
    h.handle.set_voice_volume(voice(1), 0.0).unwrap();
    h.step();
    let _ = h.sent();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Virtualize { playback_id }] if *playback_id == first_playback
    ));
    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(first_playback));
    h.core.playback_retired(first_playback);

    h.handle.set_voice_volume(voice(1), 1.0).unwrap();
    h.step();
    let _ = h.sent();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play { voice: id, start_frame: 6_240, .. }] if *id == voice(1)
    ));
}

#[test]
fn returning_stream_uses_a_fresh_open_at_the_logical_frame() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/loop.ogg", stream_request(true))
        .unwrap();
    h.step();
    let probe = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Probe { playback_id, .. } => playback_id,
        _ => panic!("ожидался Probe"),
    };
    answer_probe_with(
        &mut h,
        probe,
        voice(1),
        "music/loop.ogg",
        StreamMetadata {
            frames: 480_000,
            sample_rate: 48_000,
            channels: 2,
            envelope: vec![u8::MAX],
        },
    );
    let first_open = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open {
            playback_id,
            start_frame: 0,
            ..
        } => playback_id,
        other => panic!("ожидался стартовый Open: {other:?}"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id: first_open,
        voice: voice(1),
        reader: indexed_reader(0, 20_000, 48_000),
    });
    let first_playback = match h.sent().pop().unwrap() {
        MixerCommand::PlayStream {
            playback_id,
            mut stream,
            ..
        } => {
            assert_eq!(stream.pull(), crate::stream::Pull::Frame([0.0; 2]));
            playback_id
        }
        other => panic!("ожидался первый PlayStream: {other:?}"),
    };

    h.advance(Duration::from_millis(70));
    h.handle.set_voice_volume(voice(1), 0.0).unwrap();
    h.step();
    let _ = h.sent();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Virtualize { playback_id }] if *playback_id == first_playback
    ));
    h.core.playback_retired(first_playback);
    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(first_playback));

    h.handle.set_voice_volume(voice(1), 1.0).unwrap();
    h.step();
    let _ = h.sent();
    h.advance(SCHEDULE_PERIOD);
    let resumed_open = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open {
            playback_id,
            start_frame: 4_800,
            ..
        } => playback_id,
        other => panic!("ожидался новый Open с текущим кадром: {other:?}"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id: resumed_open,
        voice: voice(1),
        reader: indexed_reader(4_800, 20_000, 48_000),
    });
    match h.sent().pop().unwrap() {
        MixerCommand::PlayStream { mut stream, .. } => {
            assert_eq!(stream.pull(), crate::stream::Pull::Frame([4_800.0; 2]));
        }
        other => panic!("ожидался возобновлённый PlayStream: {other:?}"),
    }
}

#[test]
fn delayed_stream_ready_seeks_to_the_current_position_instead_of_reopening() {
    let mut h = Harness::new();
    let path = "music/loop.ogg";
    h.core.stream_metadata.insert(
        path.to_owned(),
        VoiceMetadata {
            frames: 480_000,
            sample_rate: 48_000,
            envelope: Arc::from([u8::MAX]),
        },
    );
    h.handle.play(voice(1), path, stream_request(true)).unwrap();
    h.dispatch_commands();
    let first_open = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open {
            playback_id,
            start_frame: 0,
            ..
        } => playback_id,
        other => panic!("ожидался немедленный Open: {other:?}"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id: first_open,
        voice: voice(1),
        reader: indexed_reader(0, 40_000, 48_000),
    });
    let first_playback = match h.sent().pop().unwrap() {
        MixerCommand::PlayStream { playback_id, .. } => playback_id,
        other => panic!("ожидался первый PlayStream: {other:?}"),
    };

    h.handle.set_voice_volume(voice(1), 0.0).unwrap();
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    let commands = h.sent();
    assert!(
        matches!(
            commands.as_slice(),
            [
                MixerCommand::SetVoiceVolume { voice: changed, volume: 0.0 },
                MixerCommand::Virtualize { playback_id },
            ] if *changed == voice(1) && *playback_id == first_playback
        ),
        "{commands:?}"
    );
    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(first_playback));
    h.core.playback_retired(first_playback);

    h.handle.set_voice_volume(voice(1), 1.0).unwrap();
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    let returning_open = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open {
            playback_id,
            start_frame,
            ..
        } => (playback_id, start_frame),
        other => panic!("ожидался Open возврата: {other:?}"),
    };
    h.advance(Duration::from_millis(600));
    let current = h.core.position_frames(&h.core.voices[&voice(1)]).floor() as u64;
    h.core.stream_event(StreamEvent::Ready {
        playback_id: returning_open.0,
        voice: voice(1),
        reader: indexed_reader(returning_open.1 as usize, 20_000, 48_000),
    });

    let commands = h.sent();
    assert!(
        commands
            .iter()
            .all(|command| !matches!(command, MixerCommand::PlayStream { .. })),
        "старый кольцевой буфер не запускается: {commands:?}"
    );
    assert!(matches!(
        h.stream_jobs.try_recv(),
        Ok(StreamJob::Seek {
            previous_playback_id,
            playback_id,
            voice: id,
            start_frame,
            ..
        }) if previous_playback_id == returning_open.0
            && id == voice(1)
            && start_frame == current
            && playback_id != returning_open.0
    ));
}

#[test]
fn core_opens_no_more_than_four_streams_per_scheduler_tick() {
    let mut h = Harness::new();
    h.core.stream_metadata.insert(
        "music/shared.ogg".to_owned(),
        VoiceMetadata {
            frames: 480_000,
            sample_rate: 48_000,
            envelope: Arc::from([u8::MAX]),
        },
    );
    for id in 1..=100 {
        h.handle
            .play(voice(id), "music/shared.ogg", stream_request(true))
            .unwrap();
    }
    h.dispatch_commands();
    h.core.tick(h.now);
    assert_eq!(h.core.stream_openings.len(), MAX_STREAM_OPENS);
    assert_eq!(h.stream_jobs.try_iter().count(), MAX_STREAM_OPENS);
}

#[test]
fn core_waits_for_a_retired_playback_slot_before_starting_another_attempt() {
    let mut h = Harness::new();
    h.cache_clip("loop.wav", 1_000_000, 48_000);
    for id in 0..RETIRED_CAPACITY {
        h.core.playbacks.insert(
            PlaybackId(10_000 + id as u64),
            Playback {
                voice: voice(1000),
                location: PlaybackLocation::Tail,
                ended: true,
                retired: false,
            },
        );
    }
    h.handle.play(voice(1), "loop.wav", request(true)).unwrap();
    h.dispatch_commands();

    h.core.tick(h.now);
    assert!(h.sent().is_empty());
    assert_eq!(h.core.playbacks.len(), RETIRED_CAPACITY);
    assert_eq!(h.core.voices[&voice(1)].status, VoiceStatus::Virtual);

    h.core.playbacks.remove(&PlaybackId(10_000));
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Play { voice: started, start_frame: 720, .. }] if *started == voice(1)
    ));
}

#[test]
fn stop_on_a_full_queue_keeps_the_voice_and_its_lane() {
    let (handle, commands, _events) = AudioHandle::detached();
    handle
        .play(voice(1), "audio/hum.wav", request(true))
        .unwrap();
    for _ in 0..COMMAND_CAPACITY - 1 {
        handle.preload(Vec::new()).unwrap();
    }
    assert_eq!(handle.stop(voice(1)), Err(AudioError::QueueFull));
    assert_eq!(handle.lane_of(voice(1)), Some(0));
    let _: Vec<Command> = commands.try_iter().collect();
    handle.stop(voice(1)).unwrap();
    assert!(matches!(commands.try_recv(), Ok(Command::Stop(id)) if id == voice(1)));
    assert_eq!(
        handle.lane_of(voice(1)),
        Some(0),
        "слот освобождает только VoiceEnded"
    );
}

#[test]
#[cfg(feature = "device")]
fn barrier_returns_after_earlier_commands_have_reported_their_failures() {
    let (engine, handle) = AudioEngine::new(AudioConfig::default());
    let worker = thread::spawn(move || engine.run());
    handle
        .preload(vec!["audio/missing.wav".to_owned()])
        .unwrap();
    handle.barrier().unwrap();
    let events = handle.poll_events();
    assert!(
        events.iter().any(|event| matches!(
            event,
            AudioEvent::Failed(message) if message.contains("audio/missing.wav")
        )),
        "{events:?}"
    );
    handle.shutdown();
    worker.join().unwrap();
}

fn stream_request(looping: bool) -> PlayRequest {
    PlayRequest {
        stream: true,
        ..request(looping)
    }
}

fn ready_reader() -> StreamReader {
    crate::stream::test_reader(&[[0.5; 2]; 20_000], 22_050, true).1
}

fn indexed_reader(start_frame: usize, frames: usize, sample_rate: u32) -> StreamReader {
    let frames: Vec<_> = (start_frame..start_frame + frames)
        .map(|frame| [frame as f32, frame as f32])
        .collect();
    crate::stream::test_reader(&frames, sample_rate, true).1
}

fn probed_metadata() -> StreamMetadata {
    StreamMetadata {
        frames: 220_500,
        sample_rate: 22_050,
        channels: 2,
        envelope: vec![u8::MAX],
    }
}

fn answer_probe(h: &mut Harness, playback_id: PlaybackId, voice: VoiceId, path: &str) {
    answer_probe_with(h, playback_id, voice, path, probed_metadata());
}

fn answer_probe_with(
    h: &mut Harness,
    playback_id: PlaybackId,
    voice: VoiceId,
    path: &str,
    metadata: StreamMetadata,
) {
    h.core.stream_event(StreamEvent::Probed {
        playback_id,
        voice,
        path: path.to_owned(),
        metadata,
    });
}

#[test]
fn stream_play_opens_a_stream_instead_of_reading_the_whole_clip() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/theme.ogg", stream_request(true))
        .unwrap();
    h.step();
    assert_eq!(h.reads(), 0, "файл не читается целиком");
    let job = h.stream_jobs.try_recv().expect("задание потоку стриминга");
    let playback_id = match job {
        StreamJob::Probe {
            playback_id,
            voice: id,
            path,
        } => {
            assert_eq!((id, path.as_str()), (voice(1), "music/theme.ogg"));
            playback_id
        }
        other => panic!("ожидался запрос метаданных: {other:?}"),
    };
    assert!(
        h.sent().is_empty(),
        "до заполнения кольца микшер голос не видит"
    );

    answer_probe(&mut h, playback_id, voice(1), "music/theme.ogg");
    let open_id = match h.stream_jobs.try_recv() {
        Ok(StreamJob::Open {
            playback_id: open_id,
            voice: id,
            looping: true,
            start_frame: 0,
            ..
        }) if open_id != playback_id && id == voice(1) => open_id,
        other => panic!("ожидалось открытие стрима: {other:?}"),
    };

    h.core.stream_event(StreamEvent::Ready {
        playback_id: open_id,
        voice: voice(1),
        reader: ready_reader(),
    });
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::PlayStream { voice: started, emitter: 0, request, .. }]
            if *started == voice(1) && request.stream
    ));
    assert!(h.core.cache.is_empty(), "стрим не попадает в кеш клипов");
}

#[test]
fn a_short_stream_is_not_finished_before_its_first_ring_is_ready() {
    let mut h = Harness::new();
    let path = "music/short.ogg";
    h.core.stream_metadata.insert(
        path.to_owned(),
        VoiceMetadata {
            frames: 2_205,
            sample_rate: 22_050,
            envelope: Arc::from([u8::MAX]),
        },
    );
    h.handle
        .play(voice(1), path, stream_request(false))
        .unwrap();
    h.dispatch_commands();
    let playback_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        other => panic!("ожидался Open: {other:?}"),
    };

    h.advance(Duration::from_secs(1));
    assert_eq!(
        h.core.voices[&voice(1)].status,
        VoiceStatus::Opening(playback_id)
    );
    assert!(h.handle.poll_events().is_empty());

    h.core.stream_event(StreamEvent::Ready {
        playback_id,
        voice: voice(1),
        reader: indexed_reader(0, 20_000, 22_050),
    });
    let commands = h.sent();
    let mut reader = match commands.into_iter().next() {
        Some(MixerCommand::PlayStream {
            voice: started,
            stream,
            ..
        }) if started == voice(1) => stream,
        _ => panic!("ожидался PlayStream"),
    };
    assert!(matches!(
        reader.pull(),
        crate::stream::Pull::Frame([0.0, 0.0])
    ));
}

#[test]
fn stop_before_the_stream_is_ready_ends_the_voice_and_drops_the_late_ring() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/theme.ogg", stream_request(false))
        .unwrap();
    h.step();
    h.handle.stop_fade(voice(1), 2.0).unwrap();
    h.step();
    assert_eq!(h.handle.lane_of(voice(1)), None);
    assert_eq!(
        h.handle.poll_events(),
        vec![AudioEvent::VoiceEnded(voice(1))]
    );
    let _ = h.sent();

    h.core.stream_event(StreamEvent::Ready {
        playback_id: PlaybackId(0),
        voice: voice(1),
        reader: ready_reader(),
    });
    assert!(h.sent().is_empty(), "поздний стрим не запускается");
}

#[test]
fn late_stream_responses_from_an_old_playback_do_not_affect_reused_voice() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/theme.ogg", stream_request(false))
        .unwrap();
    h.step();
    let old_probe = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Probe { playback_id, .. } => playback_id,
        _ => panic!("ожидался Probe старой попытки"),
    };
    answer_probe(&mut h, old_probe, voice(1), "music/theme.ogg");
    h.advance(SCHEDULE_PERIOD);
    let old_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        _ => panic!("ожидался Open старой попытки"),
    };

    h.handle.stop(voice(1)).unwrap();
    h.step();
    let _ = h.handle.poll_events();
    let _ = h.sent();
    h.handle
        .play(voice(1), "music/theme.ogg", stream_request(false))
        .unwrap();
    h.step();
    h.advance(SCHEDULE_PERIOD);
    let new_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        _ => panic!("ожидался Open новой попытки"),
    };
    assert_ne!(old_id, new_id);
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));

    h.core.stream_event(StreamEvent::Ready {
        playback_id: old_id,
        voice: voice(1),
        reader: ready_reader(),
    });
    h.core.stream_event(StreamEvent::OpenFailed {
        playback_id: old_id,
        voice: voice(1),
        path: "music/theme.ogg".into(),
        message: "late failure".into(),
    });
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.handle.poll_events().is_empty());
    assert!(h.sent().is_empty());

    h.core.stream_event(StreamEvent::Ready {
        playback_id: new_id,
        voice: voice(1),
        reader: ready_reader(),
    });
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::PlayStream { voice: started, .. }] if *started == voice(1)
    ));
}

#[test]
fn stream_that_fails_to_open_reports_once_and_later_plays_end_at_once() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/missing.ogg", stream_request(false))
        .unwrap();
    h.step();
    let playback_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Probe { playback_id, .. } => playback_id,
        other => panic!("ожидался Probe: {other:?}"),
    };
    h.core.stream_event(StreamEvent::OpenFailed {
        playback_id,
        voice: voice(1),
        path: "music/missing.ogg".into(),
        message: "нет файла".into(),
    });
    let events = h.handle.poll_events();
    assert!(matches!(&events[0], AudioEvent::Failed(message) if message.contains("нет файла")));
    assert_eq!(events[1], AudioEvent::VoiceEnded(voice(1)));
    assert_eq!(h.handle.lane_of(voice(1)), None);

    h.handle
        .play(voice(2), "music/missing.ogg", stream_request(false))
        .unwrap();
    h.step();
    assert!(h.stream_jobs.try_recv().is_err(), "повторного открытия нет");
    assert_eq!(
        h.handle.poll_events(),
        vec![AudioEvent::VoiceEnded(voice(2))]
    );
}

#[test]
fn probe_failure_ends_waiting_voices_even_if_the_probe_initiator_stopped() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/shared.ogg", stream_request(true))
        .unwrap();
    h.handle
        .play(voice(2), "music/shared.ogg", stream_request(true))
        .unwrap();
    h.dispatch_commands();
    let probe_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Probe { playback_id, .. } => playback_id,
        other => panic!("ожидался Probe: {other:?}"),
    };

    h.handle.stop(voice(1)).unwrap();
    h.dispatch_commands();
    let _ = h.handle.poll_events();
    h.core.stream_event(StreamEvent::OpenFailed {
        playback_id: probe_id,
        voice: voice(1),
        path: "music/shared.ogg".into(),
        message: "нет файла".into(),
    });

    assert_eq!(h.handle.lane_of(voice(2)), None);
    assert!(matches!(
        h.handle.poll_events().as_slice(),
        [AudioEvent::Failed(message), AudioEvent::VoiceEnded(id)]
            if message.contains("нет файла") && *id == voice(2)
    ));
}

#[test]
fn failed_second_stream_open_does_not_poison_a_playing_same_path() {
    let mut h = Harness::new();
    let path = "music/shared.ogg";
    h.core.stream_metadata.insert(
        path.to_owned(),
        VoiceMetadata {
            frames: 480_000,
            sample_rate: 48_000,
            envelope: Arc::from([u8::MAX]),
        },
    );
    h.handle.play(voice(1), path, stream_request(true)).unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    let first_open = match h.stream_jobs.try_iter().find_map(|job| match job {
        StreamJob::Open {
            playback_id,
            voice: id,
            ..
        } if id == voice(1) => Some(playback_id),
        _ => None,
    }) {
        Some(id) => id,
        None => panic!("ожидался Open первого голоса"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id: first_open,
        voice: voice(1),
        reader: indexed_reader(0, 40_000, 48_000),
    });
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::PlayStream { .. }]
    ));

    h.handle.play(voice(2), path, stream_request(true)).unwrap();
    h.dispatch_commands();
    h.advance(SCHEDULE_PERIOD);
    let second_open = match h.stream_jobs.try_iter().find_map(|job| match job {
        StreamJob::Open {
            playback_id,
            voice: id,
            ..
        } if id == voice(2) => Some(playback_id),
        _ => None,
    }) {
        Some(id) => id,
        None => panic!("ожидался Open второго голоса"),
    };
    h.core.stream_event(StreamEvent::OpenFailed {
        playback_id: second_open,
        voice: voice(2),
        path: path.into(),
        message: "ошибка чтения".into(),
    });

    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert_eq!(h.handle.lane_of(voice(2)), None);
    assert!(!h.core.failed.contains(path));
    assert!(
        h.handle
            .poll_events()
            .contains(&AudioEvent::VoiceEnded(voice(2)))
    );
}

#[test]
fn a_dead_stream_thread_only_fails_the_voice_that_needs_an_open() {
    let mut h = Harness::new();
    let path = "music/shared.ogg";
    h.core.stream_metadata.insert(
        path.to_owned(),
        VoiceMetadata {
            frames: 480_000,
            sample_rate: 48_000,
            envelope: Arc::from([u8::MAX]),
        },
    );
    h.handle.play(voice(1), path, stream_request(true)).unwrap();
    h.dispatch_commands();
    let first_open = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        other => panic!("ожидался Open первого голоса: {other:?}"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id: first_open,
        voice: voice(1),
        reader: indexed_reader(0, 40_000, 48_000),
    });
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::PlayStream { voice: started, .. }] if *started == voice(1)
    ));

    let (dead_stream_tx, dead_stream_jobs) = flume::unbounded();
    drop(dead_stream_jobs);
    h.core.stream_tx = Some(dead_stream_tx);
    h.handle.play(voice(2), path, stream_request(true)).unwrap();
    h.dispatch_commands();
    h.core.flush_mixer();

    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.core.voices.contains_key(&voice(1)));
    assert_eq!(h.handle.lane_of(voice(2)), None);
    assert!(!h.core.failed.contains(path));
    let events = h.handle.poll_events();
    assert!(events.contains(&AudioEvent::VoiceEnded(voice(2))));
    assert!(!events.contains(&AudioEvent::VoiceEnded(voice(1))));
}

#[test]
fn terminal_voice_sends_stop_to_a_live_mixer_attempt() {
    let mut h = Harness::new();
    let path = "music/shared.ogg";
    h.core.stream_metadata.insert(
        path.to_owned(),
        VoiceMetadata {
            frames: 480_000,
            sample_rate: 48_000,
            envelope: Arc::from([u8::MAX]),
        },
    );
    h.handle.play(voice(1), path, stream_request(true)).unwrap();
    h.dispatch_commands();
    h.core.tick(h.now);
    let playback_id = match h.stream_jobs.try_iter().find_map(|job| match job {
        StreamJob::Open { playback_id, .. } => Some(playback_id),
        _ => None,
    }) {
        Some(id) => id,
        None => panic!("ожидался Open"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id,
        voice: voice(1),
        reader: indexed_reader(0, 40_000, 48_000),
    });
    h.advance(SCHEDULE_PERIOD);
    let _ = h.sent();

    h.core.fail(path, "ошибка клипа");
    assert!(matches!(
        h.sent().as_slice(),
        [MixerCommand::Stop { playback_id: sent }] if *sent == playback_id
    ));
}

#[test]
fn stream_broken_mid_play_reports_but_does_not_poison_the_clip() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "music/theme.ogg", stream_request(false))
        .unwrap();
    h.step();
    let playback_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Probe { playback_id, .. } => playback_id,
        other => panic!("ожидался Probe: {other:?}"),
    };
    answer_probe(&mut h, playback_id, voice(1), "music/theme.ogg");
    h.advance(SCHEDULE_PERIOD);
    let open_id = match h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        _ => panic!("ожидался Open"),
    };
    h.core.stream_event(StreamEvent::Ready {
        playback_id: open_id,
        voice: voice(1),
        reader: ready_reader(),
    });
    h.advance(SCHEDULE_PERIOD);
    h.core.stream_event(StreamEvent::Broken {
        playback_id: open_id,
        voice: voice(1),
        path: "music/theme.ogg".into(),
        message: "чтение: диск недоступен".into(),
    });
    let events = h.handle.poll_events();
    assert!(
        matches!(events.as_slice(), [AudioEvent::Failed(message)] if message.contains("диск недоступен")),
        "{events:?}"
    );
    assert_eq!(
        h.handle.lane_of(voice(1)),
        Some(0),
        "ожидающий голос того же клипа жив"
    );

    h.handle
        .play(voice(2), "music/theme.ogg", stream_request(false))
        .unwrap();
    h.step();
    assert!(
        matches!(
            h.stream_jobs.try_recv(),
            Ok(StreamJob::Open { voice: id, start_frame: 0, .. }) if id == voice(2)
        ),
        "клип можно запустить снова"
    );
}

#[test]
fn stream_without_output_keeps_a_looping_voice_virtual_after_probe() {
    let mut h = Harness::new();
    h.core.mixer = None;
    h.handle
        .play(voice(1), "music/theme.ogg", stream_request(true))
        .unwrap();
    h.step();
    let playback_id = match h.stream_jobs.try_recv() {
        Ok(StreamJob::Probe {
            playback_id,
            voice: id,
            ..
        }) if id == voice(1) => playback_id,
        other => panic!("ожидался Probe: {other:?}"),
    };
    h.core.stream_event(StreamEvent::Probed {
        playback_id,
        voice: voice(1),
        path: "music/theme.ogg".into(),
        metadata: StreamMetadata {
            frames: 48_000,
            sample_rate: 48_000,
            channels: 2,
            envelope: vec![u8::MAX],
        },
    });
    h.advance(SCHEDULE_PERIOD);
    assert!(
        h.stream_jobs.try_recv().is_err(),
        "без микшера Open не запускается"
    );
    assert_eq!(h.handle.lane_of(voice(1)), Some(0));
    assert!(h.handle.poll_events().is_empty());
}

#[test]
fn fade_out_and_group_effects_reach_the_mixer() {
    let mut h = Harness::new();
    h.handle
        .play(voice(7), "audio/hum.wav", request(true))
        .unwrap();
    h.reads.send(Ok(wav_bytes(220_500))).unwrap();
    h.step();
    let playback_id = match h.sent().as_slice() {
        [
            MixerCommand::Play {
                playback_id,
                voice: id,
                ..
            },
        ] if *id == voice(7) => *playback_id,
        other => panic!("ожидался старт голоса: {other:?}"),
    };
    let effects = AudioGroupEffects {
        lowpass_hz: 800.0,
        ..AudioGroupEffects::default()
    };
    h.handle.stop_fade(voice(7), 1.5).unwrap();
    h.handle
        .set_group_effects(AudioGroup::Music, effects)
        .unwrap();
    h.step();
    h.advance(SCHEDULE_PERIOD);
    assert!(matches!(
        h.sent().as_slice(),
        [
            MixerCommand::SetGroupEffects { group: AudioGroup::Music, effects: sent },
            MixerCommand::FadeOut { playback_id: stopped, seconds },
        ] if *stopped == playback_id && *seconds == 1.5 && *sent == effects
    ));
}

/// Сколько `VoiceEnded` пришло на голос.
#[cfg(feature = "device")]
fn voice_ended_count(events: &[AudioEvent], voice_id: VoiceId) -> usize {
    events
        .iter()
        .filter(|event| **event == AudioEvent::VoiceEnded(voice_id))
        .count()
}

#[cfg(feature = "device")]
fn failed_events(events: &[AudioEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            AudioEvent::Failed(message) => Some(message.clone()),
            AudioEvent::VoiceEnded(_) => None,
        })
        .collect()
}

/// Открытое подставным `open` устройство: концы колец, которыми владеет тест, и сигналы callback-а.
#[cfg(feature = "device")]
struct FakeDevice {
    commands: Consumer<MixerCommand>,
    ended: Producer<crate::mixer::PlaybackEvent>,
    signals: Signals,
}

#[cfg(feature = "device")]
struct ReopenBackend {
    sample_rate: u32,
    generation: u64,
    dropped: std::sync::mpsc::Sender<(u32, u64, thread::ThreadId)>,
}

#[cfg(feature = "device")]
impl Drop for ReopenBackend {
    fn drop(&mut self) {
        let _ = self
            .dropped
            .send((self.sample_rate, self.generation, thread::current().id()));
    }
}

#[cfg(feature = "device")]
impl AcousticBackend for ReopenBackend {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn device_generation(&self) -> u64 {
        self.generation
    }

    fn reset_slot(&mut self, _slot: usize) {}

    fn reset_effect(&mut self, _slot: usize, _spatializer: Spatializer) {}

    fn process_voice(
        &mut self,
        _slot: usize,
        _spatializer: Spatializer,
        _direction: [f32; 3],
        _direct: &crate::acoustic::DirectParams,
        _input: &[f32; crate::acoustic::ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; crate::acoustic::ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        output.fill(0.0);
    }

    fn process_voice_pair(
        &mut self,
        slot: usize,
        previous: Spatializer,
        current: Spatializer,
        direction: [f32; 3],
        direct: &crate::acoustic::DirectParams,
        inputs: (
            &[f32; crate::acoustic::ACOUSTIC_BLOCK_FRAMES],
            &[f32; crate::acoustic::ACOUSTIC_BLOCK_FRAMES],
        ),
        outputs: (
            &mut [f32; crate::acoustic::ACOUSTIC_BLOCK_FRAMES * 2],
            &mut [f32; crate::acoustic::ACOUSTIC_BLOCK_FRAMES * 2],
        ),
    ) {
        let (previous_input, current_input) = inputs;
        let (previous_output, current_output) = outputs;
        self.process_voice(
            slot,
            previous,
            direction,
            direct,
            previous_input,
            previous_output,
        );
        self.process_voice(
            slot,
            current,
            direction,
            direct,
            current_input,
            current_output,
        );
    }
}

#[cfg(feature = "device")]
struct ReopenOutput {
    _mixer: Mixer,
}

/// Поток `rve-audio` с подставным устройством. `script` задаёт исходы открытий по порядку;
/// без записи в нём открытие удаётся. Время — смещения от `base`, сна нет.
#[cfg(feature = "device")]
struct Rig {
    h: Harness,
    device: Device<()>,
    devices: Rc<RefCell<Vec<FakeDevice>>>,
    script: Rc<RefCell<VecDeque<bool>>>,
    base: Instant,
}

#[cfg(feature = "device")]
impl Rig {
    fn new(output: bool) -> Self {
        let mut h = Harness::new();
        h.core.mixer = None;
        let devices = Rc::new(RefCell::new(Vec::new()));
        let script = Rc::new(RefCell::new(VecDeque::new()));
        let (opened, outcomes) = (Rc::clone(&devices), Rc::clone(&script));
        let open: OpenOutput<()> = Box::new(move |channels: Channels, signals: Signals| {
            if outcomes.borrow_mut().pop_front().unwrap_or(true) {
                opened.borrow_mut().push(FakeDevice {
                    commands: channels.commands,
                    ended: channels.ended,
                    signals,
                });
                Ok(())
            } else {
                Err("устройство занято".to_owned())
            }
        });
        let base = h.now;
        let device = Device::new(output.then_some(open), h.core.events.clone(), base);
        Self {
            h,
            device,
            devices,
            script,
            base,
        }
    }

    /// Выполняет очередь потери и открытия в момент `ms` от старта.
    fn poll_at(&mut self, ms: u64) {
        let now = self.base + Duration::from_millis(ms);
        self.h.now = now;
        self.h.core.clock.update(now);
        self.device.poll(now, &mut self.h.core);
    }

    fn fail_next(&self, times: usize) {
        self.script
            .borrow_mut()
            .extend(std::iter::repeat_n(false, times));
    }

    fn opened(&self) -> usize {
        self.devices.borrow().len()
    }

    fn set_alive(&self, index: usize) {
        self.devices.borrow()[index]
            .signals
            .alive
            .store(true, AtomicOrdering::Release);
    }

    fn set_lost(&self, index: usize) {
        self.devices.borrow()[index]
            .signals
            .lost
            .store(true, AtomicOrdering::Release);
    }

    /// Команды, которые устройство `index` получило из кольца, в порядке поступления.
    fn received(&mut self, index: usize) -> Vec<MixerCommand> {
        let mut devices = self.devices.borrow_mut();
        let commands = &mut devices[index].commands;
        std::iter::from_fn(|| commands.pop().ok()).collect()
    }

    /// Голоса, которые устройство `index` получило командой `Play` или `PlayStream`.
    fn played(&mut self, index: usize) -> Vec<VoiceId> {
        self.received(index)
            .iter()
            .filter_map(|command| match command {
                MixerCommand::Play { voice, .. } | MixerCommand::PlayStream { voice, .. } => {
                    Some(*voice)
                }
                _ => None,
            })
            .collect()
    }

    /// Callback устройства `index` сообщает, что голос закончился.
    fn callback_ended(&self, index: usize, voice_id: VoiceId) {
        let playback_id = self
            .h
            .core
            .voices
            .get(&voice_id)
            .and_then(|voice| voice.status.playback())
            .expect("голос имеет попытку микшера");
        self.devices.borrow_mut()[index]
            .ended
            .push(crate::mixer::PlaybackEvent::Ended(playback_id))
            .expect("кольцо завершённых голосов свободно");
    }
}

#[cfg(feature = "device")]
#[test]
fn device_reopen_recreates_backend_and_drops_the_previous_generation_on_core_thread() {
    let mut h = Harness::new();
    h.core.mixer = None;
    let opened = Rc::new(RefCell::new(Vec::new()));
    let open_signals = Rc::new(RefCell::new(Vec::new()));
    let (opened_by, opened_records) = (Rc::clone(&opened), Rc::clone(&open_signals));
    let (drop_tx, drop_rx) = std::sync::mpsc::channel();
    let mut sample_rates = VecDeque::from([48_000, 44_100]);
    let mut generation = 0u64;
    let open: OpenOutput<ReopenOutput> = Box::new(move |channels, signals| {
        generation = generation.wrapping_add(1);
        let sample_rate = sample_rates
            .pop_front()
            .expect("test provides one config for each reopen");
        opened_by.borrow_mut().push((sample_rate, generation));
        opened_records.borrow_mut().push(signals.clone());
        let mixer = Mixer::with_acoustic_backend(
            sample_rate,
            Arc::new(Spatial::new()),
            Spatializer::Hrtf,
            Box::new(ReopenBackend {
                sample_rate,
                generation,
                dropped: drop_tx.clone(),
            }),
        );
        drop(channels);
        Ok(ReopenOutput { _mixer: mixer })
    });
    let now = h.now;
    let mut device = Device::new(Some(open), h.core.events.clone(), now);
    device.poll(now, &mut h.core);
    assert_eq!(opened.borrow().as_slice(), &[(48_000, 1)]);

    open_signals.borrow()[0]
        .lost
        .store(true, AtomicOrdering::Release);
    let lost_at = now + Duration::from_millis(1);
    device.poll(lost_at, &mut h.core);
    device.poll(lost_at + Duration::from_millis(250), &mut h.core);
    assert_eq!(opened.borrow().as_slice(), &[(48_000, 1), (44_100, 2)]);
    assert_eq!(
        drop_rx.try_recv().unwrap(),
        (48_000, 1, thread::current().id()),
        "the previous DSP backend is released by the Core polling thread"
    );
    assert!(drop_rx.try_recv().is_err());

    drop(device);
    assert_eq!(
        drop_rx.try_recv().unwrap(),
        (44_100, 2, thread::current().id())
    );
}

#[cfg(feature = "device")]
#[test]
fn a_failed_start_reports_once_and_retries_a_quarter_second_later() {
    let mut r = Rig::new(true);
    r.fail_next(1);
    r.poll_at(0);
    let failed = failed_events(&r.h.handle.poll_events());
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].starts_with("звук отключён"), "{failed:?}");

    r.poll_at(249);
    assert_eq!(r.opened(), 0, "вторая попытка не раньше 0.25 с");
    r.poll_at(250);
    assert_eq!(r.opened(), 1);
    assert!(failed_events(&r.h.handle.poll_events()).is_empty());

    r.h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    assert_eq!(
        r.played(0),
        vec![voice(1)],
        "после второй попытки звук играет"
    );
}

#[cfg(feature = "device")]
#[test]
fn a_loss_reports_once_and_reopens_at_once_when_the_stream_had_run() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.set_alive(0);
    r.poll_at(10);
    r.set_lost(0);
    r.fail_next(1);
    r.poll_at(20);
    let failed = failed_events(&r.h.handle.poll_events());
    assert_eq!(failed.len(), 1, "одна потеря — одно Failed: {failed:?}");
    assert!(failed[0].contains("потеряно"), "{failed:?}");
    assert_eq!(r.opened(), 1, "первая попытка сразу, но она не удалась");

    r.poll_at(269);
    assert_eq!(r.opened(), 1);
    r.poll_at(270);
    assert_eq!(r.opened(), 2, "следующая попытка через 0.25 с");
    assert!(
        failed_events(&r.h.handle.poll_events()).is_empty(),
        "повторные неудачи не дают новых Failed"
    );
}

#[cfg(feature = "device")]
#[test]
fn a_stream_that_dies_before_its_first_callback_waits_longer_each_time() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.set_lost(0);
    r.poll_at(0);
    assert_eq!(r.opened(), 1, "первая попытка после открытия ждёт 0.25 с");
    r.poll_at(249);
    assert_eq!(r.opened(), 1);
    r.poll_at(250);
    assert_eq!(r.opened(), 2);

    r.set_lost(1);
    r.poll_at(250);
    r.poll_at(749);
    assert_eq!(r.opened(), 2, "после второго сбоя без callback ждём 0.5 с");
    r.poll_at(750);
    assert_eq!(r.opened(), 3);
}

#[cfg(feature = "device")]
#[test]
fn without_output_the_device_never_tries_to_open() {
    let mut r = Rig::new(false);
    for ms in (0..10_000).step_by(100) {
        r.poll_at(ms);
    }
    assert_eq!(r.opened(), 0);
    assert_eq!(r.device.retry_in(r.base), None);
    assert!(r.h.handle.poll_events().is_empty());
}

#[cfg(feature = "device")]
#[test]
fn a_loss_is_handled_before_the_commands_of_the_same_wakeup_and_preserves_old_voices() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "audio/hum.wav", request(true))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    assert_eq!(
        r.played(0),
        vec![voice(1)],
        "голос 1 звучит на первом устройстве"
    );

    r.set_alive(0);
    r.poll_at(1);
    r.set_lost(0);
    r.h.handle
        .play(voice(2), "audio/hum.wav", request(true))
        .unwrap();
    r.poll_at(15);
    r.h.step();

    let events = r.h.handle.poll_events();
    assert_eq!(voice_ended_count(&events, voice(1)), 0);
    assert_eq!(voice_ended_count(&events, voice(2)), 0);
    let commands = r.received(1);
    let mut started: Vec<_> = commands
        .iter()
        .filter_map(|command| match command {
            MixerCommand::Play {
                voice, start_frame, ..
            } => Some((*voice, *start_frame)),
            _ => None,
        })
        .collect();
    started.sort_by_key(|(voice, _)| voice.get());
    assert_eq!(started, vec![(voice(1), 330), (voice(2), 0)]);
}

#[cfg(feature = "device")]
#[test]
fn a_voice_ending_at_device_loss_emits_one_terminal_event() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "audio/short.wav", request(false))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    let playback_id = r.h.core.voices[&voice(1)].status.playback().unwrap();
    let _ = r.received(0);

    r.poll_at(100);
    r.set_lost(0);
    r.poll_at(100);
    r.h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));

    let events = r.h.handle.poll_events();
    assert_eq!(voice_ended_count(&events, voice(1)), 1, "{events:?}");
    assert_eq!(r.h.handle.lane_of(voice(1)), None);
}

#[test]
fn device_loss_releases_a_stopped_event_child_and_its_parent_lane() {
    let mut h = Harness::new();
    h.cache_clip("audio/stopped.wav", 48_000, 48_000);
    let event = sound_event("root = { clip = { path = \"/audio/stopped.wav\" } }");
    let parent = voice(50);
    h.handle
        .play_event(
            parent,
            "events/device-loss.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            None,
        )
        .unwrap();
    h.step();
    let child = *h.core.event_voices[&parent].children.iter().next().unwrap();
    let playback_id = h.core.voices[&child].status.playback().unwrap();

    h.handle.stop(parent).unwrap();
    h.step();
    h.core.playbacks.get_mut(&playback_id).unwrap().retired = false;
    h.core
        .playback_event(crate::mixer::PlaybackEvent::Ended(playback_id));
    assert!(h.core.event_children.contains_key(&child));
    assert_eq!(h.handle.lane_of(parent), Some(0));

    h.core.device_lost();

    assert!(!h.core.event_children.contains_key(&child));
    assert_eq!(h.handle.lane_of(parent), None);
    assert_eq!(
        h.handle
            .poll_events()
            .iter()
            .filter(|event| **event == AudioEvent::VoiceEnded(parent))
            .count(),
        1
    );
    for raw in 10_000..10_000 + MAX_VIRTUAL_VOICES as u64 {
        h.handle
            .play(voice(raw), "audio/unused.wav", request(true))
            .unwrap();
    }
}

#[cfg(feature = "device")]
#[test]
fn a_voice_in_the_mixer_ends_once_when_the_device_is_lost() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    let _ = r.received(0);
    r.callback_ended(0, voice(1));
    r.set_alive(0);
    r.poll_at(1);
    r.set_lost(0);
    r.poll_at(2);

    let events = r.h.handle.poll_events();
    assert_eq!(voice_ended_count(&events, voice(1)), 1, "{events:?}");
    assert_eq!(r.h.handle.lane_of(voice(1)), None);
    assert_eq!(r.opened(), 2, "открыто заново");
}

#[cfg(feature = "device")]
#[test]
fn a_voice_the_old_ring_still_holds_ends_once() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    r.callback_ended(0, voice(1));
    r.set_lost(0);
    r.poll_at(0);
    r.h.complete_voice(voice(1));

    let events = r.h.handle.poll_events();
    assert_eq!(voice_ended_count(&events, voice(1)), 1, "{events:?}");
}

#[cfg(feature = "device")]
#[test]
fn a_voice_queued_in_a_full_ring_survives_device_loss() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(100), "audio/hum.wav", request(false))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    for index in 0..MIXER_CAPACITY {
        r.h.core.send_mixer(MixerCommand::SetGroupVolume {
            group: AudioGroup::Music,
            volume: index as f32,
        });
    }
    r.h.handle
        .play(voice(9), "audio/hum.wav", request(false))
        .unwrap();
    r.h.step();
    r.poll_at(15);
    r.h.step();
    assert!(!r.h.core.outbox.is_empty(), "команда ждёт места в кольце");

    r.set_lost(0);
    r.poll_at(16);
    assert!(
        r.h.core
            .outbox
            .iter()
            .all(|command| !matches!(command, MixerCommand::Play { .. }))
    );
    let events = r.h.handle.poll_events();
    assert_eq!(voice_ended_count(&events, voice(9)), 0, "{events:?}");
    assert_eq!(voice_ended_count(&events, voice(100)), 0, "{events:?}");
    assert_eq!(r.h.handle.lane_of(voice(9)), Some(1));
    assert_eq!(r.h.handle.lane_of(voice(100)), Some(0));
}

#[cfg(feature = "device")]
#[test]
fn one_shot_without_device_remains_virtual_and_a_later_voice_plays_after_reopen() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.h.step();
    r.set_alive(0);
    r.poll_at(1);
    r.set_lost(0);
    r.fail_next(1);
    r.poll_at(2);
    let _ = r.h.handle.poll_events();

    r.h.handle
        .play(voice(2), "audio/hum.wav", request(false))
        .unwrap();
    r.h.step();
    assert_eq!(voice_ended_count(&r.h.handle.poll_events(), voice(2)), 0);

    r.poll_at(252);
    r.h.handle
        .play(voice(3), "audio/hum.wav", request(false))
        .unwrap();
    r.h.step();
    let mut played = r.played(1);
    played.sort_by_key(|id| id.get());
    assert_eq!(
        played,
        vec![voice(2), voice(3)],
        "до возврата устройства короткий one-shot сохранился и тоже начал звучать"
    );
}

#[cfg(feature = "device")]
#[test]
fn a_loaded_voice_waiting_for_its_clip_keeps_its_lane_and_plays_on_the_new_device() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "audio/new.wav", request(false))
        .unwrap();
    r.h.step();
    assert_eq!(r.h.handle.lane_of(voice(1)), Some(0));

    r.set_alive(0);
    r.poll_at(1);
    r.set_lost(0);
    r.poll_at(1);
    assert_eq!(r.h.handle.lane_of(voice(1)), Some(0), "полоса сохранена");
    assert_eq!(voice_ended_count(&r.h.handle.poll_events(), voice(1)), 0);

    r.h.reads.send(Ok(wav_bytes(2205))).unwrap();
    r.poll_at(16);
    r.h.step();
    assert_eq!(
        r.played(1),
        vec![voice(1)],
        "после декодирования голос уходит в новое устройство"
    );
}

#[cfg(feature = "device")]
#[test]
fn a_stream_waiting_for_its_ring_survives_the_loss_and_starts_on_the_new_device() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    r.h.handle
        .play(voice(1), "music/theme.ogg", stream_request(true))
        .unwrap();
    r.h.step();
    let playback_id = match r.h.stream_jobs.try_recv().unwrap() {
        StreamJob::Probe { playback_id, .. } => playback_id,
        _ => panic!("ожидался Probe"),
    };
    answer_probe(&mut r.h, playback_id, voice(1), "music/theme.ogg");
    r.poll_at(15);
    r.h.step();
    let old_open = match r.h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        _ => panic!("ожидался Open"),
    };

    r.set_alive(0);
    r.poll_at(16);
    r.set_lost(0);
    r.poll_at(16);
    assert_eq!(voice_ended_count(&r.h.handle.poll_events(), voice(1)), 0);

    r.h.core.stream_event(StreamEvent::Ready {
        playback_id: old_open,
        voice: voice(1),
        reader: ready_reader(),
    });
    r.poll_at(30);
    r.h.step();
    let new_open = match r.h.stream_jobs.try_recv().unwrap() {
        StreamJob::Open { playback_id, .. } => playback_id,
        _ => panic!("ожидался повторный Open после потери устройства"),
    };
    r.h.core.stream_event(StreamEvent::Ready {
        playback_id: new_open,
        voice: voice(1),
        reader: ready_reader(),
    });
    r.poll_at(45);
    r.h.step();
    assert_eq!(
        r.played(1),
        vec![voice(1)],
        "готовый стрим уходит в новое устройство"
    );
}

#[cfg(feature = "device")]
#[test]
fn mixer_settings_are_restored_first_on_the_new_device() {
    let mut r = Rig::new(true);
    r.poll_at(0);
    let effects = AudioGroupEffects {
        lowpass_hz: 800.0,
        ..AudioGroupEffects::default()
    };
    r.h.handle.set_paused(true).unwrap();
    r.h.handle.set_mono_output(true).unwrap();
    r.h.handle.set_group_volume(AudioGroup::Music, 0.5).unwrap();
    r.h.handle
        .set_group_effects(AudioGroup::Music, effects)
        .unwrap();
    r.h.step();
    let _ = r.received(0);

    r.set_alive(0);
    r.poll_at(1);
    r.set_lost(0);
    r.poll_at(1);
    let restored = r.received(1);
    assert!(
        matches!(
            restored.as_slice(),
            [
                MixerCommand::SetPaused(true),
                MixerCommand::SetMonoOutput(true),
                MixerCommand::SetSpatializer(Spatializer::Hrtf),
                MixerCommand::SetGroupVolumeImmediate { group: AudioGroup::Music, volume },
                MixerCommand::SetGroupEffects { group: AudioGroup::Music, effects: restored_effects },
            ] if *volume == 0.5 && *restored_effects == effects
        ),
        "{restored:?}"
    );
}

#[cfg(feature = "device")]
#[test]
fn a_loss_keeps_logical_voices_and_ignores_late_reports() {
    let mut h = Harness::new();
    h.handle
        .play(voice(1), "audio/hum.wav", request(false))
        .unwrap();
    h.reads.send(Ok(wav_bytes(2205))).unwrap();
    h.step();
    for id in 2..=VOICE_SLOTS as u64 {
        h.handle
            .play(voice(id), "audio/hum.wav", request(false))
            .unwrap();
    }
    h.handle
        .play(
            voice(VOICE_SLOTS as u64 + 1),
            "audio/hum.wav",
            request(false),
        )
        .unwrap();
    h.step();

    h.core.device_lost();
    h.complete_voice(voice(1));
    let events = h.handle.poll_events();
    for id in 1..=VOICE_SLOTS as u64 + 1 {
        assert_eq!(voice_ended_count(&events, voice(id)), 0, "голос {id}");
        assert!(h.handle.lane_of(voice(id)).is_some(), "голос {id} жив");
    }
}

/// Simulator that blocks every direct path completely, like a solid wall.
struct WallSimulator;

impl acoustics::AcousticSimulator for WallSimulator {
    fn device_generation(&self) -> u64 {
        1
    }

    fn add_mesh(&mut self, _mesh: &acoustic_scene::MeshData) -> Result<u64, String> {
        Ok(1)
    }

    fn remove_mesh(&mut self, _mesh: u64) {}

    fn set_sources(&mut self, _lanes: &[usize]) -> Result<(), String> {
        Ok(())
    }

    fn commit(&mut self) {}

    fn run_direct(
        &mut self,
        _listener: mixer::Listener,
        sources: &[(usize, [f32; 3])],
        results: &mut Vec<(usize, acoustic::DirectParams)>,
    ) {
        for &(lane, _) in sources {
            results.push((
                lane,
                acoustic::DirectParams {
                    occlusion: 0.0,
                    transmission: [0.0; 3],
                    air_absorption: [1.0; 3],
                },
            ));
        }
    }

    fn run_reflections(&mut self, _listener: mixer::Listener) -> Option<(usize, i32, i32)> {
        None
    }
}

#[test]
fn sound_event_behind_a_wall_is_occluded_through_its_parent_lane() {
    let mut h = Harness::new();
    h.cache_clip("audio/wall.wav", 48_000, 48_000);
    let parent = voice(512);
    let event =
        sound_event("spatial_blend = 1.0\nroot = { clip = { path = \"/audio/wall.wav\" } }");
    h.handle
        .play_event(
            parent,
            "events/wall.rvesound",
            Some(event),
            1.0,
            0.0,
            BTreeMap::new(),
            Some([0.0, 0.0, -3.0]),
        )
        .unwrap();
    h.step();
    let spatial = Arc::clone(&h.handle.spatial);
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let (backend, _, _, _) = acoustic::TestAcousticBackend::new(48_000, 1);
    let mut mixer = mixer::Mixer::with_acoustic_backend(
        48_000,
        Arc::clone(&spatial),
        Spatializer::Hrtf,
        Box::new(backend),
    );
    for command in h.sent() {
        mixer.apply(command);
    }
    let mut render = |blocks: usize| {
        let mut out = vec![0.0; acoustic::ACOUSTIC_BLOCK_FRAMES * 2 * blocks];
        mixer.render(&mut out, 2);
        out.iter().map(|sample| sample.abs()).fold(0.0, f32::max)
    };
    let open = render(4);
    assert!(open > 0.05, "the event plays before simulation: {open}");

    let mut simulation = acoustics::Simulation::new(
        2.0,
        Box::new(|_, _| Ok(Box::new(WallSimulator) as Box<dyn acoustics::AcousticSimulator>)),
        Box::new(|_| Ok(engine_scene::AcousticMaterialAsset::default())),
        Arc::clone(&spatial),
        Arc::clone(&h.handle.lanes),
        Instant::now(),
    );
    simulation.apply(acoustics::AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    simulation.step(Instant::now());
    let _ = render(2);
    let walled = render(4);
    assert!(
        walled < open * 0.01,
        "the event's clip takes the lane owner's occlusion: {walled} vs {open}"
    );
}

#[cfg(feature = "device")]
#[test]
#[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
fn steam_audio_sound_event_behind_a_wall_is_occluded() {
    let _test_guard = crate::steam_audio_test_guard();
    let path = std::env::var_os("RVE_STEAM_AUDIO_LIB")
        .expect("set RVE_STEAM_AUDIO_LIB to the official Steam Audio 4.8.1 library");
    let api = Arc::new(steam::loader::SteamApi::load(std::path::Path::new(&path)).unwrap());
    let context = Arc::new(steam::backend::SteamContext::new(api).unwrap());

    let level = |wall: bool| {
        let mut h = Harness::new();
        h.cache_clip("audio/wall.wav", 96_000, 48_000);
        let event = sound_event(
            "spatial_blend = 1.0\nreverb_send = 0.0\nroot = { clip = { path = \"/audio/wall.wav\" } }",
        );
        h.handle
            .play_event(
                voice(513),
                "events/wall.rvesound",
                Some(event),
                1.0,
                0.0,
                BTreeMap::new(),
                Some([0.0, 0.0, -6.0]),
            )
            .unwrap();
        h.step();
        let spatial = Arc::clone(&h.handle.spatial);
        spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        let backend = steam::backend::SteamBackend::new(Arc::clone(&context), 48_000, 1).unwrap();
        let mut mixer = mixer::Mixer::with_acoustic_backend(
            48_000,
            Arc::clone(&spatial),
            Spatializer::Hrtf,
            Box::new(backend),
        );
        for command in h.sent() {
            mixer.apply(command);
        }
        let mut simulation = acoustics::Simulation::new(
            2.0,
            steam_simulator_factory(Arc::clone(&context)),
            Box::new(|_| Ok(engine_scene::AcousticMaterialPreset::Concrete.properties())),
            Arc::clone(&spatial),
            Arc::clone(&h.handle.lanes),
            Instant::now(),
        );
        simulation.apply(acoustics::AcousticCommand::Device {
            sample_rate: 48_000,
            generation: 1,
        });
        if wall {
            let mut transform = [0.0; 16];
            transform[0] = 1.0;
            transform[5] = 1.0;
            transform[10] = 1.0;
            transform[15] = 1.0;
            transform[14] = -3.0;
            simulation.apply(acoustics::AcousticCommand::Shapes(vec![
                AcousticShapeInstance {
                    object: engine_scene::ObjectHandle::from_abi(1).unwrap(),
                    instance: None,
                    shape: engine_scene::AcousticShapeComponent {
                        half_extents: [5.0, 5.0, 0.2],
                        ..engine_scene::AcousticShapeComponent::default()
                    },
                    transform,
                },
            ]));
        }
        simulation.step(Instant::now());
        let mut out = vec![0.0; acoustic::ACOUSTIC_BLOCK_FRAMES * 2 * 8];
        mixer.render(&mut out, 2);
        let tail = &out[out.len() / 2..];
        (tail.iter().map(|sample| sample * sample).sum::<f32>() / tail.len() as f32).sqrt()
    };
    let open = level(false);
    let walled = level(true);
    eprintln!("event level: open {open}, behind a wall {walled}");
    assert!(open > 0.0);
    assert!(walled < open * 0.1, "open {open}, walled {walled}");
}
