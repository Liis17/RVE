use super::*;
use crate::{AudioHandle, Command};
use engine_files::VirtualPath;
use engine_pak::{ArchiveWriter, WriterOptions};
use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
use engine_scene::{AudioGroup, ClipParams, SceneDocument, VoiceId, World};
use flume::{Receiver, Sender};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SCENE: &str = r#"
[[assets]]
path = "/audio/hum.wav"
[[assets]]
path = "/audio/shot.wav"

[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "speaker"
[objects.transform]
position = [3.0, 0.0, 0.0]
[objects.audio_source]
clip = "/audio/hum.wav"
group = "ambient"
looping = true
play_on_start = true
spatial = true

[[objects]]
id = "shot"
[objects.audio_source]
clip = "/audio/shot.wav"
"#;

const ZONE_SCENE: &str = r#"
[[assets]]
path = "/audio/wind.wav"
[[assets]]
path = "/audio/birds.rvesound"

[[objects]]
id = "camera"
[objects.transform]
position = [0.0, 0.0, 0.0]
[objects.camera]

[[objects]]
id = "zone"
[objects.transform]
position = [2.0, 0.0, 0.0]
[objects.audio_zone]
shape = { kind = "box", half_extents = [1.0, 1.0, 1.0] }
margin = 1.0
loop = "/audio/wind.wav"
rules = [{ event = "/audio/birds.rvesound", per_minute = 60.0, burst = 2, height = 0.5 }]
"#;

fn world(text: &str) -> World {
    let document = SceneDocument::parse("scenes/test.rvescene", text).unwrap();
    World::from_document(&document).unwrap()
}

static NEXT_BAKE_RESOURCE_ROOT: AtomicU64 = AtomicU64::new(0);

fn voice(id: u64) -> VoiceId {
    VoiceId::from_raw(id).expect("тестовый id ненулевой")
}

struct Rig {
    bridge: AudioBridge,
    handle: AudioHandle,
    commands: Receiver<Command>,
    events: Sender<AudioEvent>,
    sent: RefCell<Vec<Command>>,
}

impl Rig {
    fn new() -> Self {
        Self::new_with_seed(1)
    }

    fn new_with_seed(seed: u64) -> Self {
        let (handle, commands, events) = AudioHandle::detached();
        Self {
            bridge: AudioBridge::new_with_seed(handle.clone(), seed),
            handle,
            commands,
            events,
            sent: RefCell::new(Vec::new()),
        }
    }

    /// Забирает команды, которые бридж отправил в хендл.
    fn take(&self) -> Vec<Command> {
        let mut sent = self.sent.borrow_mut();
        sent.extend(self.commands.try_iter());
        std::mem::take(&mut *sent)
    }
}

fn play_source(object: ObjectHandle, voice: VoiceId) -> AudioRequest {
    AudioRequest::PlaySource { object, voice }
}

#[test]
fn dropping_bridge_clears_manual_mixes_in_one_command() {
    let (handle, commands, _) = AudioHandle::detached();
    let mut bridge = AudioBridge::new(handle.clone());
    let first = handle.push_mix("mixes/first.rvemix").unwrap();
    let second = handle.push_mix("mixes/second.rvemix").unwrap();
    bridge.mixes.insert(1, first);
    bridge.mixes.insert(2, second);
    let _ = commands.try_iter().collect::<Vec<_>>();

    drop(bridge);

    let commands: Vec<_> = commands.try_iter().collect();
    assert_eq!(commands.len(), 1);
    assert!(matches!(commands[0], Command::ClearBridgeMixes));
}

#[test]
fn start_preloads_clips_and_plays_on_start_sources() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    rig.bridge.start(&world, &SoundEventCatalog::default());
    let sent = rig.take();
    assert!(
        matches!(&sent[0], Command::Preload(paths)
            if paths == &["audio/hum.wav".to_owned(), "audio/shot.wav".to_owned()]),
        "{sent:?}"
    );
    match &sent[1] {
        Command::Play { path, request, .. } => {
            assert_eq!(path, "audio/hum.wav");
            assert_eq!(request.group, AudioGroup::Ambient);
            assert!(request.looping);
            assert_eq!(request.reverb_send, 1.0);
            assert_eq!(
                request.spatial,
                Some(Distances {
                    min: 1.0,
                    max: 30.0
                })
            );
        }
        other => panic!("ожидался Play: {other:?}"),
    }
    assert_eq!(
        sent.len(),
        2,
        "one-shot без play_on_start не запускается: {sent:?}"
    );
    assert!(
        rig.bridge
            .sources
            .contains_key(&world.handle("speaker").unwrap())
    );
}

#[test]
fn heavy_prefab_registration_adds_events_and_preloads_component_clips() {
    let path = engine_files::VirtualPath::parse("/prefabs/audio.rveprefab").unwrap();
    let template = engine_scene::PrefabTemplate::load(&path, &mut |_| {
        Ok("[[assets]]\npath = \"/audio/hum.wav\"\n[[assets]]\npath = \"/audio/wind.ogg\"\n[[assets]]\npath = \"/audio/birds.rvesound\"\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/hum.wav\"\n[[objects]]\nid = \"event_source\"\nparent = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/birds.rvesound\"\n[[objects]]\nid = \"zone\"\nparent = \"speaker\"\n[objects.audio_zone]\nloop = \"/audio/wind.ogg\"\nrules = [{ event = \"/audio/birds.rvesound\", per_minute = 2.0, burst = 1, height = 0.0 }]\n".to_owned())
    })
    .unwrap();
    let mut events = SoundEventCatalog::default();
    events
        .parse_and_insert(
            "audio/birds.rvesound",
            "group = \"ambient\"\nroot = { clip = { path = \"/audio/bird.wav\" } }",
        )
        .unwrap();
    let mut rig = Rig::new();

    rig.bridge.register_prefab_sounds(&template, &events);

    assert!(
        rig.bridge
            .sound_events
            .get("audio/birds.rvesound")
            .is_some()
    );
    assert!(rig.bridge.declared.contains("audio/birds.rvesound"));
    assert!(matches!(
        rig.take().as_slice(),
        [Command::Preload(paths)]
            if paths == &["audio/bird.wav".to_owned(), "audio/hum.wav".to_owned(), "audio/wind.ogg".to_owned()]
    ));
}

#[test]
fn scene_replaced_preloads_new_clips_and_keeps_persistent_sources_playing() {
    let mut rig = Rig::new();
    let before = world(SCENE);
    rig.bridge.start(&before, &SoundEventCatalog::default());
    rig.take();
    let speaker = before.handle("speaker").unwrap();

    let next = world(&format!(
        "{SCENE}
[[assets]]
path = \"/audio/boom.wav\"
[[objects]]
id = \"boom\"
[objects.audio_source]
clip = \"/audio/boom.wav\"
"
    ));
    assert_eq!(next.handle("speaker"), Some(speaker));
    rig.bridge
        .scene_replaced(&next, &SoundEventCatalog::default());
    let sent = rig.take();
    assert!(
        matches!(&sent[..], [Command::Preload(paths)]
            if paths.contains(&"audio/boom.wav".to_owned())),
        "только предзагрузка, без повторного запуска постоянного источника: {sent:?}"
    );
    assert!(
        rig.bridge.sources.contains_key(&speaker),
        "постоянный источник не потерян"
    );
}

#[test]
fn looping_source_is_not_started_twice() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    rig.bridge.start(&world, &SoundEventCatalog::default());
    rig.take();
    let speaker = world.handle("speaker").unwrap();
    rig.bridge.apply([play_source(speaker, voice(50))], &world);
    assert!(rig.take().is_empty());
}

#[test]
fn one_shot_source_replays_after_its_voice_ends_and_restarts_while_playing() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let shot = world.handle("shot").unwrap();

    rig.bridge.apply([play_source(shot, voice(1))], &world);
    let first = rig.take();
    assert!(
        matches!(first.as_slice(), [Command::Play { voice: v, request, .. }]
        if *v == voice(1) && request.spatial.is_none() && request.reverb_send == 0.0)
    );

    // Повторный запуск во время игры перезапускает голос.
    rig.bridge.apply([play_source(shot, voice(2))], &world);
    let restart = rig.take();
    assert!(
        matches!(restart.as_slice(), [Command::Stop(old), Command::Play { voice: new, .. }]
            if *old == voice(1) && *new == voice(2)),
        "{restart:?}"
    );

    rig.events.send(AudioEvent::VoiceEnded(voice(2))).unwrap();
    rig.bridge.apply([play_source(shot, voice(3))], &world);
    assert!(matches!(rig.take().as_slice(), [Command::Play { voice: v, .. }] if *v == voice(3)));
}

#[test]
fn emitter_follows_the_world_matrix_of_the_source() {
    let mut rig = Rig::new();
    let first = world(SCENE);
    rig.bridge.start(&first, &SoundEventCatalog::default());
    let speaker = first.handle("speaker").unwrap();
    let speaker_voice = rig.bridge.sources[&speaker];
    rig.bridge.sync_positions(&first);
    let lane = rig.handle.lane_of(speaker_voice).unwrap();
    assert_eq!(rig.handle.spatial().emitter(lane), Some([3.0, 0.0, 0.0]));

    let moved = world(&SCENE.replace("position = [3.0, 0.0, 0.0]", "position = [5.0, 0.0, 0.0]"));
    rig.bridge.sync_positions(&moved);
    assert_eq!(rig.handle.spatial().emitter(lane), Some([5.0, 0.0, 0.0]));
    assert_eq!(rig.bridge.emitter_of(speaker), Some([5.0, 0.0, 0.0]));
}

#[test]
fn new_spatial_voice_has_its_position_before_the_first_sync() {
    let mut rig = Rig::new();
    let mut world = world(SCENE);
    world.recalculate_world_matrices();
    let speaker = world.handle("speaker").unwrap();
    rig.bridge.apply([play_source(speaker, voice(7))], &world);
    let lane = rig.handle.lane_of(voice(7)).unwrap();
    assert_eq!(rig.handle.spatial().emitter(lane), Some([3.0, 0.0, 0.0]));
}

#[test]
fn removed_source_stops_its_voice() {
    let mut rig = Rig::new();
    let first = world(SCENE);
    rig.bridge.start(&first, &SoundEventCatalog::default());
    rig.take();
    let speaker = first.handle("speaker").unwrap();
    let speaker_voice = rig.bridge.sources[&speaker];

    let speaker_source = "[objects.audio_source]\nclip = \"/audio/hum.wav\"\ngroup = \"ambient\"\nlooping = true\nplay_on_start = true\nspatial = true\n";
    let without_audio = world(&SCENE.replace(speaker_source, ""));
    rig.bridge.sync_positions(&without_audio);
    let sent = rig.take();
    assert!(
        matches!(sent.as_slice(), [Command::Stop(stopped)] if *stopped == speaker_voice),
        "{sent:?}"
    );
    assert!(rig.bridge.sources.is_empty());
}

#[test]
fn clip_outside_assets_still_plays_at_its_position() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let clip = VoiceId::allocate();
    rig.bridge.apply(
        [AudioRequest::PlayClip {
            voice: clip,
            path: engine_files::VirtualPath::parse("audio/undeclared.wav").unwrap(),
            params: ClipParams {
                position: Some([1.0, 2.0, 3.0].into()),
                ..ClipParams::default()
            },
            event_params: Default::default(),
        }],
        &world,
    );
    let sent = rig.take();
    let Some(Command::Play {
        emitter: lane,
        request,
        ..
    }) = sent.first()
    else {
        panic!("ожидался Play: {sent:?}");
    };
    assert_eq!(request.spatial, Some(SCRIPT_DISTANCES));
    assert_eq!(rig.handle.spatial().emitter(*lane), Some([1.0, 2.0, 3.0]));
}

#[test]
fn undeclared_sound_event_keeps_the_position_and_uses_the_event_command() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    rig.bridge.start(&world, &SoundEventCatalog::default());
    rig.take();
    let event_voice = VoiceId::allocate();
    rig.bridge.apply(
        [clip_with_voice(
            event_voice,
            "audio/undeclared.RVESOUND",
            ClipParams {
                position: Some([1.0, 2.0, 3.0].into()),
                ..ClipParams::default()
            },
        )],
        &world,
    );
    let sent = rig.take();
    let Some(Command::PlayEvent {
        voice: sent_voice,
        emitter,
        event: None,
        has_position: true,
        ..
    }) = sent.first()
    else {
        panic!("ожидался запуск события с позицией: {sent:?}");
    };
    assert_eq!(*sent_voice, event_voice);
    assert_eq!(
        rig.handle.spatial().emitter(*emitter),
        Some([1.0, 2.0, 3.0])
    );
    assert!(
        rig.bridge
            .undeclared_warned
            .contains("audio/undeclared.RVESOUND")
    );
    assert!(rig.handle.lane_of(*sent_voice).is_some());
}

#[test]
fn undeclared_sound_event_source_uses_its_spatial_component() {
    let mut rig = Rig::new();
    let scene_text = SCENE.replace("/audio/hum.wav", "/audio/undeclared.rvesound");
    let mut scene = world(&scene_text);
    scene.recalculate_world_matrices();
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    let sent = rig.take();
    let Some(Command::PlayEvent {
        voice,
        emitter,
        event: None,
        has_position: true,
        ..
    }) = sent
        .iter()
        .find(|command| matches!(command, Command::PlayEvent { .. }))
    else {
        panic!("ожидался запуск события с позицией: {sent:?}");
    };
    let source = scene.handle("speaker").unwrap();
    assert_eq!(rig.bridge.sources.get(&source), Some(voice));
    assert_eq!(
        rig.handle.spatial().emitter(*emitter),
        Some([3.0, 0.0, 0.0])
    );

    let moved_text = scene_text.replace("position = [3.0, 0.0, 0.0]", "position = [5.0, 0.0, 0.0]");
    let mut moved = world(&moved_text);
    moved.recalculate_world_matrices();
    rig.bridge.sync_positions(&moved);
    assert_eq!(
        rig.handle.spatial().emitter(*emitter),
        Some([5.0, 0.0, 0.0])
    );
}

#[test]
fn volume_override_applies_to_the_current_voice_and_the_next_start() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let shot = world.handle("shot").unwrap();
    rig.bridge.apply([play_source(shot, voice(1))], &world);
    rig.take();

    rig.bridge.apply(
        [AudioRequest::SetSourceVolume {
            object: shot,
            volume: 0.25,
        }],
        &world,
    );
    assert!(matches!(
        rig.take().as_slice(),
        [Command::SetVoiceVolume { voice: v, volume }] if *v == voice(1) && *volume == 0.25
    ));

    rig.events.send(AudioEvent::VoiceEnded(voice(1))).unwrap();
    rig.bridge.apply([play_source(shot, voice(2))], &world);
    match rig.take().as_slice() {
        [Command::Play { request, .. }] => assert_eq!(request.volume, 0.25),
        other => panic!("ожидался Play: {other:?}"),
    }
}

#[test]
fn stop_source_and_group_volume_reach_the_handle() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let shot = world.handle("shot").unwrap();
    rig.bridge.apply([play_source(shot, voice(1))], &world);
    rig.take();
    rig.bridge.apply(
        [
            AudioRequest::StopSource {
                object: shot,
                fade: 0.0,
            },
            AudioRequest::SetGroupVolume {
                group: AudioGroup::Music,
                volume: 0.5,
            },
        ],
        &world,
    );
    let sent = rig.take();
    assert!(
        matches!(sent.as_slice(), [Command::Stop(stopped), Command::SetGroupVolume { group: AudioGroup::Music, volume }]
            if *stopped == voice(1) && *volume == 0.5),
        "{sent:?}"
    );
    assert!(rig.bridge.sources.is_empty());
}

#[test]
fn rejected_stop_keeps_the_source_tracked_so_a_later_stop_reaches_its_voice() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let shot = world.handle("shot").unwrap();
    rig.bridge.apply([play_source(shot, voice(1))], &world);
    rig.take();

    for _ in 0..crate::COMMAND_CAPACITY {
        rig.handle.preload(Vec::new()).unwrap();
    }
    rig.bridge.apply(
        [AudioRequest::StopSource {
            object: shot,
            fade: 0.0,
        }],
        &world,
    );
    assert_eq!(rig.bridge.sources.get(&shot), Some(&voice(1)));
    assert!(
        rig.handle.lane_of(voice(1)).is_some(),
        "голос продолжает занимать слот"
    );

    rig.take();
    rig.bridge.apply(
        [AudioRequest::StopSource {
            object: shot,
            fade: 0.0,
        }],
        &world,
    );
    assert!(matches!(rig.take().as_slice(), [Command::Stop(stopped)] if *stopped == voice(1)));
    assert!(rig.bridge.sources.is_empty());
}

#[test]
fn looping_source_plays_again_after_its_voice_is_reported_ended() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let speaker = world.handle("speaker").unwrap();
    rig.bridge.apply([play_source(speaker, voice(1))], &world);
    rig.take();
    rig.events.send(AudioEvent::VoiceEnded(voice(1))).unwrap();

    rig.bridge.apply([play_source(speaker, voice(2))], &world);
    assert!(matches!(rig.take().as_slice(), [Command::Play { voice: v, .. }] if *v == voice(2)));
}

#[test]
fn failures_reported_by_the_thread_are_kept_for_the_owner_once() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    rig.events
        .send(AudioEvent::Failed("аудиоклип /audio/x.wav: нет".to_owned()))
        .unwrap();
    rig.bridge.sync_positions(&world);
    assert_eq!(
        rig.bridge.take_warnings(),
        vec!["аудиоклип /audio/x.wav: нет".to_owned()]
    );
    assert!(rig.bridge.take_warnings().is_empty());
}

fn clip(path: &str, params: ClipParams) -> AudioRequest {
    clip_with_voice(voice(7), path, params)
}

fn clip_with_voice(voice: VoiceId, path: &str, params: ClipParams) -> AudioRequest {
    AudioRequest::PlayClip {
        voice,
        path: engine_files::VirtualPath::parse(path).unwrap(),
        params,
        event_params: Default::default(),
    }
}

#[test]
fn clip_without_position_or_follow_is_two_dimensional() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    rig.bridge
        .apply([clip("audio/shot.wav", ClipParams::default())], &world);
    let sent = rig.take();
    let Some(Command::Play { request, .. }) = sent.first() else {
        panic!("ожидался Play: {sent:?}");
    };
    assert_eq!(
        request.spatial, None,
        "без позиции клип не пространственный"
    );
    assert_eq!(request.reverb_send, 0.0);
}

#[test]
fn follow_moves_the_emitter_and_stops_when_the_object_is_deactivated() {
    let mut rig = Rig::new();
    let scene = world(SCENE);
    let speaker = scene.handle("speaker").unwrap();
    rig.bridge.apply(
        [clip(
            "audio/shot.wav",
            ClipParams {
                follow: Some(speaker),
                ..ClipParams::default()
            },
        )],
        &scene,
    );
    let sent = rig.take();
    let Some(Command::Play {
        emitter: lane,
        request,
        ..
    }) = sent.first()
    else {
        panic!("ожидался Play: {sent:?}");
    };
    assert_eq!(request.spatial, Some(SCRIPT_DISTANCES));
    assert_eq!(request.reverb_send, 1.0);
    assert_eq!(rig.handle.spatial().emitter(*lane), Some([3.0, 0.0, 0.0]));

    let moved = world(&SCENE.replace("position = [3.0, 0.0, 0.0]", "position = [5.0, 0.0, 0.0]"));
    rig.bridge.sync_positions(&moved);
    assert_eq!(rig.handle.spatial().emitter(*lane), Some([5.0, 0.0, 0.0]));

    let hidden = world(&SCENE.replace("id = \"speaker\"\n", "id = \"speaker\"\nactive = false\n"));
    rig.bridge.sync_positions(&hidden);
    assert!(
        rig.take()
            .iter()
            .any(|command| matches!(command, Command::Stop(_))),
        "неактивный объект останавливает голос скрипта"
    );
}

#[test]
fn set_voice_position_detaches_the_follow_object() {
    let mut rig = Rig::new();
    let scene = world(SCENE);
    let speaker = scene.handle("speaker").unwrap();
    rig.bridge.apply(
        [clip(
            "audio/shot.wav",
            ClipParams {
                follow: Some(speaker),
                ..ClipParams::default()
            },
        )],
        &scene,
    );
    let lane = match rig.take().first() {
        Some(Command::Play { emitter, .. }) => *emitter,
        other => panic!("ожидался Play: {other:?}"),
    };
    rig.bridge.apply(
        [AudioRequest::SetVoicePosition {
            voice: voice(7),
            position: [9.0, 9.0, 9.0].into(),
        }],
        &scene,
    );
    let moved = world(&SCENE.replace("position = [3.0, 0.0, 0.0]", "position = [-4.0, 0.0, 0.0]"));
    rig.bridge.sync_positions(&moved);
    assert_eq!(rig.handle.spatial().emitter(lane), Some([9.0, 9.0, 9.0]));
}

const STREAM_SCENE: &str = r#"
[[assets]]
path = "/audio/hum.wav"
[[assets]]
path = "/music/theme.ogg"

[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "music"
[objects.audio_source]
clip = "/music/theme.ogg"
group = "music"
looping = true
stream = true
fade_in = 2.0

[[objects]]
id = "hum"
[objects.audio_source]
clip = "/audio/hum.wav"
"#;

const EVENT_SCENE: &str = r#"
[[assets]]
path = "/audio/step.rvesound"

[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "source"
[objects.transform]
position = [3.0, 0.0, 0.0]
[objects.audio_source]
clip = "/audio/step.rvesound"
play_on_start = true
"#;

fn event_catalog(looping: bool) -> SoundEventCatalog {
    let mut catalog = SoundEventCatalog::default();
    catalog
        .parse_and_insert(
            "audio/step.rvesound",
            &format!(
                "group = \"effects\"\nlooping = {looping}\nspatial_blend = 1.0\nroot = {{ clip = {{ path = \"/audio/step.wav\" }} }}"
            ),
        )
        .unwrap();
    catalog
}

#[test]
fn sound_event_source_uses_catalog_looping_and_tracks_position() {
    let mut rig = Rig::new();
    let mut scene = world(EVENT_SCENE);
    scene.recalculate_world_matrices();
    let catalog = event_catalog(true);
    rig.bridge.start(&scene, &catalog);
    let source = scene.handle("source").unwrap();
    let current = rig.bridge.sources[&source];
    let sent = rig.take();
    assert!(
        matches!(
            sent.as_slice(),
            [Command::Preload(paths), Command::PlayEvent { voice, has_position: true, .. }]
                if paths == &["audio/step.wav".to_owned()] && *voice == current
        ),
        "{sent:?}"
    );
    let lane = rig.handle.lane_of(current).unwrap();
    assert_eq!(rig.handle.spatial().emitter(lane), Some([3.0, 0.0, 0.0]));

    rig.bridge.apply([play_source(source, voice(91))], &scene);
    assert!(rig.take().is_empty(), "looping event is not restarted");

    let mut moved =
        world(&EVENT_SCENE.replace("position = [3.0, 0.0, 0.0]", "position = [5.0, 0.0, 0.0]"));
    moved.recalculate_world_matrices();
    rig.bridge.sync_positions(&moved);
    assert_eq!(rig.handle.spatial().emitter(lane), Some([5.0, 0.0, 0.0]));
}

#[test]
fn sound_event_requests_forward_initial_and_live_source_parameters() {
    let mut rig = Rig::new();
    let mut scene = world(EVENT_SCENE);
    scene.recalculate_world_matrices();
    rig.bridge.start(&scene, &event_catalog(true));
    let source = scene.handle("source").unwrap();
    let source_voice = rig.bridge.sources[&source];
    rig.take();

    rig.bridge.apply(
        [
            AudioRequest::SetSourceParam {
                object: source,
                name: "gain".to_owned(),
                value: 0.5,
            },
            AudioRequest::SetParam {
                voice: voice(92),
                name: "gain".to_owned(),
                value: 0.75,
            },
            AudioRequest::PlayClip {
                voice: voice(93),
                path: engine_files::VirtualPath::parse("audio/step.rvesound").unwrap(),
                params: ClipParams::default(),
                event_params: BTreeMap::from([("gain".to_owned(), 0.25)]),
            },
        ],
        &scene,
    );
    let commands = rig.take();
    assert!(
        matches!(
            commands.as_slice(),
            [
                Command::SetParam { voice: source_param, name: source_name, value: 0.5 },
                Command::SetParam { voice: explicit_param, name: explicit_name, value: 0.75 },
                Command::PlayEvent { voice: played, params, .. }
            ] if *source_param == source_voice
                && source_name == "gain"
                && *explicit_param == voice(92)
                && explicit_name == "gain"
                && *played == voice(93)
                && params == &BTreeMap::from([("gain".to_owned(), 0.25)])
        ),
        "{commands:?}"
    );
}

#[test]
fn stream_sources_are_not_preloaded_and_play_with_stream_and_fade_in() {
    let mut rig = Rig::new();
    let world = world(STREAM_SCENE);
    rig.bridge.start(&world, &SoundEventCatalog::default());
    match rig.take().as_slice() {
        [Command::Preload(paths)] => assert_eq!(paths, &["audio/hum.wav".to_owned()]),
        other => panic!("ожидался Preload: {other:?}"),
    }
    let music = world.handle("music").unwrap();
    rig.bridge.apply([play_source(music, voice(1))], &world);
    match rig.take().as_slice() {
        [Command::Play { path, request, .. }] => {
            assert_eq!(path, "music/theme.ogg");
            assert!(request.stream);
            assert_eq!(request.fade_in, 2.0);
        }
        other => panic!("ожидался Play: {other:?}"),
    }
}

#[test]
fn stops_with_a_fade_and_group_effects_reach_the_handle() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let shot = world.handle("shot").unwrap();
    rig.bridge.apply([play_source(shot, voice(1))], &world);
    rig.bridge.apply(
        [AudioRequest::PlayClip {
            voice: voice(2),
            path: engine_files::VirtualPath::parse("audio/hum.wav").unwrap(),
            params: ClipParams {
                stream: true,
                fade_in: 0.5,
                ..ClipParams::default()
            },
            event_params: Default::default(),
        }],
        &world,
    );
    match rig.take().as_slice() {
        [_, Command::Play { request, .. }] => {
            assert!(request.stream);
            assert_eq!(request.fade_in, 0.5);
        }
        other => panic!("ожидались два Play: {other:?}"),
    }
    let effects = engine_scene::AudioGroupEffects {
        highpass_hz: 200.0,
        ..engine_scene::AudioGroupEffects::default()
    };
    rig.bridge.apply(
        [
            AudioRequest::StopSource {
                object: shot,
                fade: 1.5,
            },
            AudioRequest::StopVoice {
                voice: voice(2),
                fade: 3.0,
            },
            AudioRequest::SetGroupEffects {
                group: AudioGroup::Effects,
                effects,
            },
        ],
        &world,
    );
    let sent = rig.take();
    assert!(
        matches!(
            sent.as_slice(),
            [
                Command::FadeOut { voice: source, seconds: 1.5 },
                Command::FadeOut { voice: clip, seconds: 3.0 },
                Command::SetGroupEffects { group: AudioGroup::Effects, effects: sent_effects },
            ] if *source == voice(1) && *clip == voice(2) && *sent_effects == effects
        ),
        "{sent:?}"
    );
    assert!(rig.bridge.sources.is_empty());
}

#[test]
fn popping_an_unknown_script_mix_id_is_a_safe_no_op() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    rig.bridge
        .apply([AudioRequest::PopMix { id: 999999 }], &world);
    assert!(rig.take().is_empty());
    assert!(rig.bridge.take_warnings().is_empty());
}

#[test]
fn zone_loop_activates_at_the_inclusive_margin_and_uses_the_nearest_point() {
    let mut rig = Rig::new();
    let scene = world(ZONE_SCENE);
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();

    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    let sent = rig.take();
    let [
        Command::Play {
            emitter,
            path,
            request,
            ..
        },
    ] = sent.as_slice()
    else {
        panic!("ожидался только loop зоны: {sent:?}");
    };
    assert_eq!(path, "audio/wind.wav");
    assert!(request.looping);
    assert_eq!(request.spatial_blend, 1.0);
    assert_eq!(
        rig.handle.spatial().emitter(*emitter),
        Some([1.0, 0.0, 0.0])
    );

    let inside =
        world(&ZONE_SCENE.replace("position = [0.0, 0.0, 0.0]", "position = [2.0, 0.0, 0.0]"));
    let mut inside_rig = Rig::new();
    inside_rig
        .bridge
        .start(&inside, &SoundEventCatalog::default());
    inside_rig.take();
    inside_rig.bridge.sync_positions_at(&inside, Duration::ZERO);
    let sent = inside_rig.take();
    let [Command::Play { emitter, .. }] = sent.as_slice() else {
        panic!("ожидался loop внутри зоны: {sent:?}");
    };
    assert_eq!(
        inside_rig.handle.spatial().emitter(*emitter),
        Some([2.0, 0.0, 0.0]),
        "внутри зоны излучатель совпадает со слушателем"
    );

    let outside = world(&ZONE_SCENE.replace("margin = 1.0", "margin = 0.9"));
    let mut outside_rig = Rig::new();
    outside_rig
        .bridge
        .start(&outside, &SoundEventCatalog::default());
    outside_rig.take();
    outside_rig
        .bridge
        .sync_positions_at(&outside, Duration::ZERO);
    assert!(
        outside_rig.take().is_empty(),
        "вне margin loop не запускается"
    );
}

#[test]
fn zone_loop_forces_a_catalog_event_to_loop_and_spatialize() {
    let scene_text = ZONE_SCENE.replace(
        "loop = \"/audio/wind.wav\"",
        "loop = \"/audio/birds.rvesound\"",
    );
    let scene = world(&scene_text);
    let mut catalog = SoundEventCatalog::default();
    catalog
        .parse_and_insert(
            "audio/birds.rvesound",
            "group = \"effects\"\nlooping = false\nspatial_blend = 0.0\nreverb_send = 0.0\nroot = { clip = { path = \"/audio/wind.wav\" } }",
        )
        .unwrap();
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &catalog);
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);

    let commands = rig.take();
    let [
        Command::PlayEvent {
            path,
            event: Some(event),
            has_position: true,
            emitter,
            ..
        },
    ] = commands.as_slice()
    else {
        panic!("expected one spatial zone event: {commands:?}");
    };
    assert_eq!(path, "audio/birds.rvesound");
    assert!(
        event.looping,
        "zone loop overrides the event's looping flag"
    );
    assert_eq!(event.spatial_blend, 1.0);
    assert_eq!(event.reverb_send, Some(0.0));
    assert_eq!(
        rig.handle.spatial().emitter(*emitter),
        Some([1.0, 0.0, 0.0])
    );
}

#[test]
fn zone_loop_defaults_an_unset_reverb_send_after_forcing_spatial_blend() {
    let scene = world(&ZONE_SCENE.replace(
        "loop = \"/audio/wind.wav\"",
        "loop = \"/audio/birds.rvesound\"",
    ));
    let mut catalog = SoundEventCatalog::default();
    catalog
        .parse_and_insert(
            "audio/birds.rvesound",
            "group = \"effects\"\nlooping = false\nspatial_blend = 0.0\nroot = { clip = { path = \"/audio/wind.wav\" } }",
        )
        .unwrap();
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &catalog);
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);

    let commands = rig.take();
    let [
        Command::PlayEvent {
            event: Some(event), ..
        },
    ] = commands.as_slice()
    else {
        panic!("expected one spatial zone event");
    };
    assert_eq!(event.spatial_blend, 1.0);
    assert_eq!(event.reverb_send, Some(1.0));
}

#[test]
fn zone_rule_plays_the_loaded_sound_event_in_play() {
    let scene = world(&ZONE_SCENE.replace("per_minute = 60.0", "per_minute = 600.0"));
    let mut catalog = SoundEventCatalog::default();
    catalog
        .parse_and_insert(
            "audio/birds.rvesound",
            "group = \"effects\"\nlooping = true\nspatial_blend = 0.0\nroot = { clip = { path = \"/audio/bird.wav\" } }",
        )
        .unwrap();
    let mut rig = Rig::new_with_seed(1);
    rig.bridge.start(&scene, &catalog);
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    rig.take();
    let event = (1..=300).find_map(|tick| {
        rig.bridge
            .sync_positions_at(&scene, Duration::from_millis(tick * 100));
        rig.take().into_iter().find_map(|command| match command {
            Command::PlayEvent {
                path,
                event: Some(event),
                has_position: true,
                ..
            } if path == "audio/birds.rvesound" => Some(event),
            _ => None,
        })
    });
    let Some(event) = event else {
        panic!("zone rule must resolve its loaded event");
    };
    assert!(!event.looping, "a scatter event is one-shot");
    assert_eq!(event.spatial_blend, 1.0);
}

#[test]
fn zone_loop_uses_exit_hysteresis_to_ignore_boundary_drift() {
    let quiet = ZONE_SCENE.replace(
        "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 60.0, burst = 2, height = 0.5 }]",
        "rules = []",
    );
    let scene = world(&quiet);
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    assert!(matches!(rig.take().as_slice(), [Command::Play { .. }]));

    let drifted = world(&quiet.replace("position = [2.0, 0.0, 0.0]", "position = [2.4, 0.0, 0.0]"));
    rig.bridge
        .sync_positions_at(&drifted, Duration::from_millis(100));
    assert!(rig.take().is_empty(), "small boundary drift keeps the loop");

    let outside = world(&quiet.replace("position = [2.0, 0.0, 0.0]", "position = [2.6, 0.0, 0.0]"));
    rig.bridge
        .sync_positions_at(&outside, Duration::from_millis(200));
    assert!(matches!(rig.take().as_slice(), [Command::Stop(_)]));
}

#[test]
fn ended_zone_loop_is_not_restarted_until_the_listener_leaves() {
    let quiet = ZONE_SCENE.replace(
        "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 60.0, burst = 2, height = 0.5 }]",
        "rules = []",
    );
    let scene = world(&quiet);
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    let loop_voice = match rig.take().as_slice() {
        [Command::Play { voice, .. }] => *voice,
        other => panic!("ожидался loop зоны: {other:?}"),
    };

    rig.events.send(AudioEvent::VoiceEnded(loop_voice)).unwrap();
    rig.bridge
        .sync_positions_at(&scene, Duration::from_millis(100));
    assert!(rig.take().is_empty());
    let state = &rig.bridge.zones[&scene.handle("zone").unwrap()];
    assert!(state.loop_failed);
    assert_eq!(state.loop_voice, None);

    let outside =
        world(&quiet.replace("position = [0.0, 0.0, 0.0]", "position = [-2.0, 0.0, 0.0]"));
    rig.bridge
        .sync_positions_at(&outside, Duration::from_millis(200));
    rig.take();
    rig.bridge
        .sync_positions_at(&scene, Duration::from_millis(300));
    assert!(matches!(rig.take().as_slice(), [Command::Play { .. }]));
}

#[test]
fn zone_rules_drop_long_clock_gaps_instead_of_replaying_old_arrivals() {
    let scene = world(ZONE_SCENE);
    let mut rig = Rig::new_with_seed(1);
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    rig.take();

    rig.bridge
        .sync_positions_at(&scene, Duration::from_secs(30));
    let commands = rig.take();
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, Command::PlayEvent { .. })),
        "long pause must not replay old zone arrivals: {commands:?}"
    );
}

#[test]
fn zone_loop_retries_no_free_voice_after_backoff_and_warns_once() {
    let quiet = ZONE_SCENE.replace(
        "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 60.0, burst = 2, height = 0.5 }]",
        "rules = []",
    );
    let scene = world(&quiet);
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    for _ in 0..crate::MAX_VIRTUAL_VOICES {
        rig.handle
            .play(
                VoiceId::allocate(),
                "audio/fill.wav",
                PlayRequest {
                    group: AudioGroup::Ambient,
                    volume: 1.0,
                    looping: false,
                    spatial: None,
                    spatial_blend: 0.0,
                    reverb_send: 0.0,
                    rolloff: Rolloff::Inverse,
                    pitch: 1.0,
                    force_mono: false,
                    fade_in: 0.0,
                    stream: false,
                },
            )
            .unwrap();
    }
    rig.take();

    let zone = scene.handle("zone").unwrap();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    assert_eq!(
        rig.bridge.zones[&zone].loop_retry_at,
        Duration::from_secs(1)
    );
    assert_eq!(rig.bridge.take_warnings().len(), 1);

    rig.bridge
        .sync_positions_at(&scene, Duration::from_millis(100));
    assert_eq!(
        rig.bridge.zones[&zone].loop_retry_at,
        Duration::from_secs(1)
    );
    assert!(rig.bridge.take_warnings().is_empty());

    rig.bridge.sync_positions_at(&scene, Duration::from_secs(1));
    assert_eq!(
        rig.bridge.zones[&zone].loop_retry_at,
        Duration::from_secs(2)
    );
    assert!(rig.bridge.take_warnings().is_empty());
}

#[test]
fn scene_replacement_restarts_nonpersistent_zone_loops_and_keeps_persistent_ones() {
    let quiet = ZONE_SCENE.replace(
        "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 60.0, burst = 2, height = 0.5 }]",
        "rules = []",
    );
    let initial = format!(
        "{quiet}\n[[assets]]\npath = \"/audio/keep.wav\"\n\
         [[objects]]\nid = \"keep_zone\"\nkeep_on_load = true\n\
         [objects.transform]\nposition = [2.0, 0.0, 0.0]\n\
         [objects.audio_zone]\nshape = {{ kind = \"box\", half_extents = [1.0, 1.0, 1.0] }}\n\
         margin = 1.0\nloop = \"/audio/keep.wav\"\nrules = []\n"
    );
    let mut scene = world(&initial);
    let persistent_zone = scene.handle("keep_zone").unwrap();
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    let started = rig.take();
    let original = started
        .iter()
        .find_map(|command| match command {
            Command::Play { voice, path, .. } if path == "audio/wind.wav" => Some(*voice),
            _ => None,
        })
        .expect("ожидалась петля непостоянной зоны");
    let persistent = started
        .iter()
        .find_map(|command| match command {
            Command::Play { voice, path, .. } if path == "audio/keep.wav" => Some(*voice),
            _ => None,
        })
        .expect("ожидалась петля сохраняемой зоны");

    let next = world(&quiet);
    scene.replace_nonpersistent(next).unwrap();
    let replacement_zone = scene.handle("zone").unwrap();
    assert_ne!(replacement_zone, scene.handle("keep_zone").unwrap());
    assert_eq!(scene.handle("keep_zone"), Some(persistent_zone));
    rig.bridge
        .scene_replaced(&scene, &SoundEventCatalog::default());
    let commands = rig.take();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, Command::Stop(voice) if *voice == original)),
        "nonpersistent zone loop {original:?} must stop: {commands:?}"
    );
    let restarted = commands
        .iter()
        .find_map(|command| match command {
            Command::Play { voice, path, .. } if path == "audio/wind.wav" => Some(*voice),
            _ => None,
        })
        .expect("ожидался новый loop непостоянной зоны");
    assert_ne!(restarted, original);
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, Command::Stop(voice) if *voice == persistent)),
        "persistent zone loop must survive replacement: {commands:?}"
    );
    assert_eq!(
        rig.bridge.zones[&replacement_zone].loop_voice,
        Some(restarted)
    );
    assert_eq!(
        rig.bridge.zones[&persistent_zone].loop_voice,
        Some(persistent)
    );
}

#[test]
fn changing_zone_component_preserves_hysteresis_activation() {
    let quiet = ZONE_SCENE.replace(
        "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 60.0, burst = 2, height = 0.5 }]",
        "rules = []",
    );
    let mut scene = world(&quiet);
    let zone = scene.handle("zone").unwrap();
    let mut rig = Rig::new();
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    let voice = match rig.take().as_slice() {
        [Command::Play { voice, .. }] => *voice,
        other => panic!("ожидался loop зоны: {other:?}"),
    };

    let mut transform = *scene.local_transform(zone).unwrap();
    transform.position.x = 2.25;
    scene.set_local_transform(zone, transform).unwrap();
    scene.recalculate_world_matrices();
    rig.bridge.zones.get_mut(&zone).unwrap().component.margin = 0.75;

    rig.bridge
        .sync_positions_at(&scene, Duration::from_millis(100));
    let commands = rig.take();
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, Command::Stop(stopped) if *stopped == voice)),
        "component update must keep the listener inside the active hysteresis band: {commands:?}"
    );
    assert!(rig.bridge.zones[&zone].was_active);
    assert_eq!(rig.bridge.zones[&zone].loop_voice, Some(voice));
}

#[test]
fn zones_stop_when_inactive_or_removed_by_scene_replacement() {
    let mut rig = Rig::new();
    let mut scene = world(ZONE_SCENE);
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    rig.bridge.sync_positions_at(&scene, Duration::ZERO);
    let voice = match rig.take().as_slice() {
        [Command::Play { voice, .. }] => *voice,
        other => panic!("ожидался loop зоны: {other:?}"),
    };

    scene
        .set_active(scene.handle("zone").unwrap(), false)
        .unwrap();
    rig.bridge
        .sync_positions_at(&scene, Duration::from_millis(100));
    assert!(matches!(rig.take().as_slice(), [Command::Stop(stopped)] if *stopped == voice));

    rig.bridge.sync_positions_at(&scene, Duration::from_secs(5));
    assert!(
        rig.take().is_empty(),
        "inactive zone emits no scattered events"
    );

    scene
        .set_active(scene.handle("zone").unwrap(), true)
        .unwrap();
    rig.bridge.sync_positions_at(&scene, Duration::from_secs(6));
    let old_voice = match rig.take().as_slice() {
        [Command::Play { voice, .. }] => *voice,
        other => panic!("ожидался повторный loop зоны: {other:?}"),
    };

    let replacement = world("[[objects]]\nid = \"camera\"\n[objects.camera]\n");
    rig.bridge
        .scene_replaced(&replacement, &SoundEventCatalog::default());
    let commands = rig.take();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, Command::Stop(stopped) if *stopped == old_voice)),
        "scene replacement commands: {commands:?}; expected stop for {old_voice:?}"
    );
}

fn scattered_positions(seed: u64) -> Vec<[f32; 3]> {
    let mut rig = Rig::new_with_seed(seed);
    let scene = world(ZONE_SCENE);
    rig.bridge.start(&scene, &SoundEventCatalog::default());
    rig.take();
    let mut positions = Vec::new();
    for tick in 0..=3000 {
        rig.bridge
            .sync_positions_at(&scene, Duration::from_millis(tick * 100));
        for command in rig.take() {
            if let Command::PlayEvent {
                path: event,
                emitter,
                ..
            } = command
                && event == "audio/birds.rvesound"
            {
                positions.push(
                    rig.handle
                        .spatial()
                        .emitter(emitter)
                        .expect("zone event has a position"),
                );
            }
        }
    }
    positions
}

#[test]
fn seeded_poisson_scatter_is_repeatable_and_has_the_configured_rate() {
    let first = scattered_positions(0x1234);
    let second = scattered_positions(0x1234);
    assert_eq!(first, second);
    assert!((500..=700).contains(&first.len()), "{} voices", first.len());
    assert_eq!(first.len() % 2, 0, "burst emits two events per arrival");
    assert!(first.iter().all(|position| {
        (1.0..=3.0).contains(&position[0])
            && (-0.5..=1.5).contains(&position[1])
            && (-1.0..=1.0).contains(&position[2])
    }));
}

const ACOUSTIC_SCENE: &str = r#"
[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "wall"
[objects.transform]
position = [0.0, 0.0, -2.0]
[objects.acoustic_shape]
half_extents = [2.0, 2.0, 0.1]
group = "house"
role = "detail"
"#;

fn acoustic_snapshots(
    commands: &Receiver<crate::acoustics::AcousticCommand>,
) -> Vec<Vec<crate::AcousticShapeInstance>> {
    commands
        .try_iter()
        .filter_map(|command| match command {
            crate::acoustics::AcousticCommand::Shapes(shapes) => Some(shapes),
            crate::acoustics::AcousticCommand::Geometry { shapes, .. } => Some(shapes),
            _ => None,
        })
        .collect()
}

#[test]
fn acoustic_shapes_follow_moves_deactivation_and_bridge_drop() {
    let (handle, commands) = AudioHandle::detached_acoustics();
    let mut bridge = AudioBridge::new_with_seed(handle, 1);
    let mut world = world(ACOUSTIC_SCENE);
    let wall = world.handle("wall").unwrap();

    bridge.sync_positions(&world);
    let snapshots = acoustic_snapshots(&commands);
    assert_eq!(snapshots.len(), 1);
    let shape = &snapshots[0][0];
    assert_eq!(shape.object, wall);
    assert_eq!(shape.instance, None);
    assert_eq!(shape.shape.group, "house");
    assert_eq!(shape.placement.position.to_meters(), [0.0, 0.0, -2.0]);

    // An unchanged world sends nothing; a move sends the new transform.
    bridge.sync_positions(&world);
    assert!(acoustic_snapshots(&commands).is_empty());
    let mut transform = world.object(wall).unwrap().transform;
    transform.position.x = 1.0;
    world.set_local_transform(wall, transform).unwrap();
    world.recalculate_world_matrices();
    bridge.sync_positions(&world);
    let snapshots = acoustic_snapshots(&commands);
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0][0].placement.position.to_meters()[0], 1.0);

    world.set_active(wall, false).unwrap();
    bridge.sync_positions(&world);
    assert_eq!(acoustic_snapshots(&commands), [Vec::new()]);

    world.set_active(wall, true).unwrap();
    bridge.sync_positions(&world);
    assert_eq!(acoustic_snapshots(&commands).len(), 1);
    drop(bridge);
    assert_eq!(acoustic_snapshots(&commands), [Vec::new()]);
}

#[test]
fn bridge_sends_probe_volumes_after_replacing_the_world() {
    let (handle, commands) = AudioHandle::detached_acoustics();
    let mut bridge = AudioBridge::new_with_seed(handle, 1);
    let world = world(
        "[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"probes\"\n[objects.acoustic_probes]\nhalf_extents = [2.0, 1.0, 2.0]\nspacing = 1.0\nheight = 1.5\n",
    );
    bridge.start(&world, &SoundEventCatalog::default());
    bridge.sync_positions(&world);

    let messages = commands.try_iter().collect::<Vec<_>>();
    assert!(matches!(
        messages.as_slice(),
        [
            crate::acoustics::AcousticCommand::WorldReplaced(1),
            crate::acoustics::AcousticCommand::Geometry { shapes, probes }
        ] if shapes.is_empty()
            && probes.len() == 1
            && probes[0].component.spacing == 1.0
    ));
}

/// Runs frames until the bridge sends a matching acoustic command.
fn poll_until<T>(
    bridge: &mut AudioBridge,
    world: &World,
    commands: &Receiver<crate::acoustics::AcousticCommand>,
    mut find: impl FnMut(crate::acoustics::AcousticCommand) -> Option<T>,
) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        bridge.sync_positions(world);
        if let Some(found) = commands.try_iter().find_map(&mut find) {
            return Some(found);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    None
}

#[test]
fn play_bridge_reads_sidecars_from_loose_and_packed_project_resources() {
    const SOURCE: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
    let bytes = [9, 8, 7, 6, 5];
    for packed in [false, true] {
        let root = std::env::temp_dir().join(format!(
            "rve-audio-bake-resource-{}-{}",
            std::process::id(),
            NEXT_BAKE_RESOURCE_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("scenes")).unwrap();
        if packed {
            let mut archive = ArchiveWriter::new(
                File::create(root.join("assets.rvepak")).unwrap(),
                WriterOptions::default(),
            )
            .unwrap();
            archive
                .add_local(
                    VirtualPath::parse("scenes/test.rveacoustics").unwrap(),
                    bytes.as_slice(),
                    None,
                )
                .unwrap();
            archive.finish().unwrap();
        } else {
            fs::write(root.join("scenes/test.rveacoustics"), bytes).unwrap();
        }
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: if packed {
                SourceMode::Auto
            } else {
                SourceMode::Loose
            },
            worker_count: 1,
            ..ResourceConfig::default()
        })
        .unwrap();
        let (handle, commands) = AudioHandle::detached_acoustics();
        let mut bridge = AudioBridge::new_with_seed(handle, 1).with_resources(resources.handle());
        let world = world(SOURCE);
        bridge.start(&world, &SoundEventCatalog::default());
        let loaded = poll_until(&mut bridge, &world, &commands, |command| match command {
            crate::acoustics::AcousticCommand::BakedData(bytes) => Some(bytes),
            _ => None,
        });
        assert_eq!(loaded.as_deref(), Some(bytes.as_slice()));
        drop(bridge);
        resources.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

fn loose_resources(root: &std::path::Path) -> ResourceSystem {
    ResourceSystem::start(ResourceConfig {
        root: root.to_owned(),
        source_mode: SourceMode::Loose,
        worker_count: 1,
        ..ResourceConfig::default()
    })
    .unwrap()
}

#[test]
fn a_failed_sidecar_read_is_reported_once_and_repeated_later() {
    let root = std::env::temp_dir().join(format!(
        "rve-audio-bake-retry-{}-{}",
        std::process::id(),
        NEXT_BAKE_RESOURCE_ROOT.fetch_add(1, Ordering::Relaxed)
    ));
    let sidecar = root.join("scenes/test.rveacoustics");
    // A directory in place of the file fails every read.
    fs::create_dir_all(&sidecar).unwrap();
    let mut resources = loose_resources(&root);
    let (handle, commands) = AudioHandle::detached_acoustics();
    let mut bridge = AudioBridge::new_with_seed(handle, 1).with_resources(resources.handle());
    let world = world("[[objects]]\nid = \"camera\"\n[objects.camera]\n");
    bridge.start(&world, &SoundEventCatalog::default());
    let frames = |bridge: &mut AudioBridge, seconds: u64| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            bridge.sync_positions_at(&world, Duration::from_secs(seconds));
            let attempts = bridge.sidecar.as_ref().map_or(0, SidecarLoad::attempts);
            let baked = commands.try_iter().find_map(|command| match command {
                crate::acoustics::AcousticCommand::BakedData(bytes) => Some(bytes),
                _ => None,
            });
            if baked.is_some() || attempts as u64 > seconds {
                return (baked, attempts);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the sidecar read did not finish");
    };
    assert_eq!(frames(&mut bridge, 0), (None, 1));
    assert_eq!(frames(&mut bridge, 1), (None, 2));
    assert_eq!(bridge.take_warnings().len(), 1);
    fs::remove_dir(&sidecar).unwrap();
    fs::write(&sidecar, [1, 2, 3]).unwrap();
    // The next attempt is due two seconds after the second failure.
    bridge.sync_positions_at(&world, Duration::from_secs(2));
    assert!(bridge.sidecar.is_some());
    assert_eq!(frames(&mut bridge, 3).0, Some(vec![1, 2, 3]));
    drop(bridge);
    resources.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_sidecar_answer_for_the_previous_world_is_dropped() {
    let root = std::env::temp_dir().join(format!(
        "rve-audio-bake-late-{}-{}",
        std::process::id(),
        NEXT_BAKE_RESOURCE_ROOT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("scenes")).unwrap();
    fs::write(root.join("scenes/first.rveacoustics"), [1]).unwrap();
    fs::write(root.join("scenes/second.rveacoustics"), [2]).unwrap();
    let mut resources = loose_resources(&root);
    let (handle, commands) = AudioHandle::detached_acoustics();
    // The first world's read is held until the world is replaced.
    let (release, held) = flume::bounded::<()>(0);
    let hook_resources = resources.handle().with_job_hook(Arc::new(move |path, _| {
        if path.contains("first") {
            let _ = held.recv();
        }
    }));
    let mut bridge = AudioBridge::new_with_seed(handle, 1).with_resources(hook_resources);
    let named = |name: &str| {
        let document = SceneDocument::parse(
            format!("scenes/{name}.rvescene"),
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        World::from_document(&document).unwrap()
    };
    bridge.start(&named("first"), &SoundEventCatalog::default());
    let second = named("second");
    bridge.scene_replaced(&second, &SoundEventCatalog::default());
    drop(release);
    let baked = poll_until(&mut bridge, &second, &commands, |command| match command {
        crate::acoustics::AcousticCommand::BakedData(bytes) => Some(bytes),
        _ => None,
    });
    assert_eq!(baked, Some(vec![2]));
    drop(bridge);
    resources.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Positions of the listener and of everything the bridge sends, relative to the listener.
#[test]
fn sources_and_zones_keep_exact_offsets_ten_thousand_kilometers_away() {
    const SCENE: &str = r#"
[[assets]]
path = "/audio/hum.wav"
[[objects]]
id = "camera"
parent = "ship"
[objects.camera]
[[objects]]
id = "ship"
[objects.transform]
position_parts = { sector = [SECTOR, 0, SECTOR], offset = [511.95, 0.0, 0.0] }
[[objects]]
id = "radio"
parent = "ship"
[objects.transform]
position = [0.01, 0.0, -2.0]
[objects.audio_source]
clip = "/audio/hum.wav"
play_on_start = true
spatial_blend = 1.0
looping = true
[[objects]]
id = "wind"
parent = "ship"
[objects.transform]
position = [2.01, 0.0, 0.0]
[objects.audio_zone]
shape = { kind = "box", half_extents = [1.0, 1.0, 1.0] }
margin = 2.0
loop = "/audio/hum.wav"
"#;
    for sector in [0, 9_765, -9_766] {
        let mut scene = world(&SCENE.replace("SECTOR", &sector.to_string()));
        let mut rig = Rig::new();
        rig.bridge.start(&scene, &SoundEventCatalog::default());
        let ship = scene.handle("ship").unwrap();
        for step in 0..8 {
            // The whole group crosses the sector border.
            let next = scene
                .exact_world_position(ship)
                .unwrap()
                .translated([0.01, 0.0, 0.0])
                .unwrap();
            scene.set_exact_world_position(ship, next).unwrap();
            scene.recalculate_world_matrices();
            rig.bridge
                .sync_positions_at(&scene, Duration::from_millis(step * 16));
        }
        let lanes: Vec<_> = rig
            .take()
            .into_iter()
            .filter_map(|command| match command {
                Command::Play { emitter, .. } => Some(emitter),
                _ => None,
            })
            .collect();
        let spatial = rig.handle.spatial();
        let listener = spatial.listener().unwrap();
        assert_eq!(listener.position.parts().0[0], sector + 1);
        let offsets: Vec<_> = lanes
            .iter()
            .map(|lane| listener.offset_to(spatial.emitter_at(*lane).unwrap()))
            .collect();
        assert_eq!(offsets.len(), 2, "sector {sector}");
        for (offset, expected) in offsets.iter().zip([[0.01, 0.0, -2.0], [1.01, 0.0, 0.0]]) {
            for axis in 0..3 {
                assert!(
                    (offset[axis] - expected[axis]).abs() < 1e-3,
                    "sector {sector}: {offsets:?}"
                );
            }
        }
    }
}

#[test]
fn script_spatializer_and_acoustic_group_requests_reach_the_audio_handle() {
    let mut rig = Rig::new();
    let scene = world(SCENE);
    rig.bridge.apply(
        [AudioRequest::SetSpatializer {
            spatializer: engine_scene::AudioSpatializer::Panning,
        }],
        &scene,
    );
    let sent = rig.take();
    assert!(
        matches!(
            sent.as_slice(),
            [Command::SetSpatializer(crate::Spatializer::Panning)]
        ),
        "{sent:?}"
    );

    let (handle, commands) = AudioHandle::detached_acoustics();
    let mut bridge = AudioBridge::new_with_seed(handle, 1);
    let world = world(ACOUSTIC_SCENE);
    let wall = world.handle("wall").unwrap();
    bridge.apply(
        [
            AudioRequest::SetAcousticGroup {
                instance: None,
                name: "house".to_owned(),
                mode: engine_scene::AcousticGroupMode::Proxy,
            },
            AudioRequest::SetAcousticGroup {
                instance: Some(wall),
                name: "house".to_owned(),
                mode: engine_scene::AcousticGroupMode::Off,
            },
        ],
        &world,
    );
    let modes: Vec<_> = commands
        .try_iter()
        .filter_map(|command| match command {
            crate::acoustics::AcousticCommand::GroupMode(key, mode) => Some((key, mode)),
            _ => None,
        })
        .collect();
    assert_eq!(
        modes,
        [
            (
                crate::acoustic_scene::AcousticGroupKey {
                    instance: None,
                    name: "house".to_owned()
                },
                crate::AcousticGroupMode::Proxy
            ),
            (
                crate::acoustic_scene::AcousticGroupKey {
                    instance: Some("wall".to_owned()),
                    name: "house".to_owned()
                },
                crate::AcousticGroupMode::Off
            ),
        ]
    );
}

#[test]
fn nested_house_prefabs_in_a_street_form_independent_acoustic_groups() {
    let house = "[[objects]]\nid = \"house\"\n[[objects]]\nid = \"wall\"\nparent = \"house\"\n[objects.acoustic_shape]\nhalf_extents = [2.0, 2.0, 0.1]\ngroup = \"house\"\nrole = \"detail\"\n";
    let street = "[[assets]]\npath = \"/prefabs/house.rveprefab\"\n[[objects]]\nid = \"street\"\n[[instances]]\nid = \"north\"\nparent = \"street\"\nprefab = \"/prefabs/house.rveprefab\"\n[[instances]]\nid = \"south\"\nparent = \"street\"\nprefab = \"/prefabs/house.rveprefab\"\n";
    let scene = "[[assets]]\npath = \"/prefabs/street.rveprefab\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[instances]]\nid = \"main\"\nprefab = \"/prefabs/street.rveprefab\"\n";
    let document = SceneDocument::parse("scenes/test.rvescene", scene).unwrap();
    let expanded = engine_scene::prefab::expand(&document, &mut |path| {
        let text = match path.as_str() {
            "prefabs/house.rveprefab" => house,
            _ => street,
        };
        SceneDocument::parse_prefab(format!("/{}", path.as_str()), text)
    })
    .unwrap()
    .document;
    let world = World::from_document(&expanded).unwrap();
    let (handle, commands) = AudioHandle::detached_acoustics();
    let mut bridge = AudioBridge::new_with_seed(handle, 1);
    bridge.sync_positions(&world);
    let snapshots = acoustic_snapshots(&commands);
    let groups: Vec<_> = snapshots[0]
        .iter()
        .map(|shape| crate::acoustics::group_key(shape.instance.clone(), &shape.shape.group))
        .collect();
    let house_of = |id: &str| Some(id.to_owned());
    assert_eq!(
        snapshots[0]
            .iter()
            .map(|shape| shape.instance.clone())
            .collect::<Vec<_>>(),
        [house_of("main.north"), house_of("main.south")]
    );
    assert_eq!(groups.len(), 2);
    assert_ne!(groups[0], groups[1], "each house is its own group");
}

#[test]
fn starting_or_replacing_a_world_clears_acoustic_group_modes() {
    let (handle, commands) = AudioHandle::detached_acoustics();
    let mut bridge = AudioBridge::new_with_seed(handle, 1);
    let world = world(ACOUSTIC_SCENE);
    let catalog = SoundEventCatalog::default();
    let clears = |commands: &Receiver<crate::acoustics::AcousticCommand>| {
        commands
            .try_iter()
            .filter(|command| {
                matches!(command, crate::acoustics::AcousticCommand::WorldReplaced(_))
            })
            .count()
    };
    bridge.start(&world, &catalog);
    assert_eq!(clears(&commands), 1);
    bridge.scene_replaced(&world, &catalog);
    assert_eq!(clears(&commands), 1);
}

#[test]
fn acoustic_shapes_are_not_collected_without_an_acoustics_thread() {
    let (handle, _commands, _events) = AudioHandle::detached();
    let mut bridge = AudioBridge::new_with_seed(handle, 1);
    bridge.sync_positions(&world(ACOUSTIC_SCENE));
    assert!(bridge.acoustic_shapes.is_empty());
}

#[test]
fn precise_clip_and_voice_reach_the_emitter_without_a_float_projection() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let id = VoiceId::allocate();
    let point = |x| engine_scene::WorldPosition::from_meters([x, -x, x]).unwrap();
    let first = point(10_000_000.01);
    let second = point(10_000_000.02);
    rig.bridge.apply(
        [AudioRequest::PlayClip {
            voice: id,
            path: engine_files::VirtualPath::parse("audio/undeclared.wav").unwrap(),
            params: ClipParams {
                position: Some(first.into()),
                ..Default::default()
            },
            event_params: Default::default(),
        }],
        &world,
    );
    let lane = rig.handle.lane_of(id).unwrap();
    assert_eq!(rig.handle.spatial().emitter_at(lane), Some(first));
    rig.bridge.apply(
        [AudioRequest::SetVoicePosition {
            voice: id,
            position: second.into(),
        }],
        &world,
    );
    assert_eq!(rig.handle.spatial().emitter_at(lane), Some(second));
}

#[test]
fn legacy_far_clip_and_voice_still_clamp_at_the_world_edge() {
    let mut rig = Rig::new();
    let world = world(SCENE);
    let id = VoiceId::allocate();
    let point = [1e15_f32, -1e15, 0.25];
    rig.bridge.apply(
        [AudioRequest::PlayClip {
            voice: id,
            path: engine_files::VirtualPath::parse("audio/undeclared.wav").unwrap(),
            params: ClipParams {
                position: Some(point.into()),
                ..Default::default()
            },
            event_params: Default::default(),
        }],
        &world,
    );
    let lane = rig.handle.lane_of(id).unwrap();
    assert_eq!(
        rig.handle.spatial().emitter_at(lane),
        crate::mixer::position_from_meters(point)
    );
    let next = point.map(|v| -v);
    rig.bridge.apply(
        [AudioRequest::SetVoicePosition {
            voice: id,
            position: next.into(),
        }],
        &world,
    );
    assert_eq!(
        rig.handle.spatial().emitter_at(lane),
        crate::mixer::position_from_meters(next)
    );
}
