use super::ScriptHost;
use crate::lifecycle::{PrefabCatalog, PrefabKind, PrefabSpec};
use crate::{ScriptEventLevel, ScriptLoadOptions, ScriptTime};
use engine_files::VirtualPath;
use engine_scene::{AudioGroup, AudioRequest, PrefabTemplate, SceneDocument, SpawnOptions, World};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

const PLAYER: &str = r#"
[[assets]]
path = "/audio/hum.wav"
[[assets]]
path = "/player.lua"
[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "player"
[objects.audio_source]
clip = "/audio/hum.wav"
[objects.audio_zone]

[[objects]]
id = "silent"
[[objects.lite_scripts]]
path = "/player.lua"
"#;

fn load(source: &str) -> (World, ScriptHost) {
    load_scene(PLAYER, source)
}

fn load_scene(scene: &str, source: &str) -> (World, ScriptHost) {
    let document = SceneDocument::parse("test.rvescene", scene).unwrap();
    let world = World::from_document(&document).unwrap();
    let sources = BTreeMap::from([("player.lua".to_owned(), source.to_owned())]);
    let host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    (world, host)
}

#[test]
fn audio_requests_appear_only_after_a_successful_commit() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.find("player"):play_sound()
  rve.audio.set_group_volume("music", 0.5)
  rve.audio.play("/audio/hum.wav", {group = "ambient", volume = 0.25, looping = true, position = {x = 1, y = 2, z = 3}})
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_audio_requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(matches!(requests[0], AudioRequest::PlaySource { .. }));
    assert!(matches!(
        requests[1],
        AudioRequest::SetGroupVolume {
            group: AudioGroup::Music,
            volume
        } if volume == 0.5
    ));
    match &requests[2] {
        AudioRequest::PlayClip { path, params, .. } => {
            assert_eq!(path.as_str(), "audio/hum.wav");
            assert_eq!(params.group, AudioGroup::Ambient);
            assert_eq!(params.volume, 0.25);
            assert!(params.looping);
            assert_eq!(params.position, Some([1.0, 2.0, 3.0].into()));
        }
        other => panic!("ожидался PlayClip: {other:?}"),
    }
    assert!(
        host.drain_audio_requests().is_empty(),
        "очередь забирается один раз"
    );
}

#[test]
fn lua_audio_event_params_source_settings_and_mix_calls_are_staged() {
    let (mut world, mut host) = load_scene(
        r#"
[[assets]]
path = "/audio/hum.wav"
[[assets]]
path = "/audio/event.rvesound"
[[assets]]
path = "/player.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "player"
[objects.audio_source]
clip = "/audio/event.rvesound"
[objects.audio_source.params]
gain = 0.25
tone = 0.5
[objects.audio_zone]
[[objects]]
id = "silent"
[[objects.lite_scripts]]
path = "/player.lua"
"#,
        r#"
local Script = {}
function Script:on_update()
  local object = rve.find("player")
  local source = object:get_audio_source()
  assert(source.params.gain == 0.25 and source.params.tone == 0.5)
  object:set_audio_source({volume = 0.75})
  source = object:get_audio_source()
  assert(source.params.gain == 0.25 and source.params.tone == 0.5)
  object:set_audio_source({params = {gain = 0.75}})
  source = object:get_audio_source()
  assert(source.params.gain == 0.75 and source.params.tone == nil)
  object:play_sound()
  object:set_sound_param("gain", 0.625)
  local voice = rve.audio.play("/audio/event.rvesound", {params = {gain = 0.7}})
  rve.audio.set_param(voice, "gain", 0.375)
  local mix = rve.audio.push_mix("/audio/theme.rvemix")
  rve.audio.pop_mix(mix)
  rve.audio.pop_mix(999999)
  assert(object:has_component("audio_zone"))
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_audio_requests();
    let events = host.drain_events();
    assert_eq!(
        requests.len(),
        7,
        "requests={requests:?}, events={events:?}"
    );
    assert!(matches!(requests[0], AudioRequest::PlaySource { .. }));
    assert!(matches!(requests[1], AudioRequest::SetSourceParam { value, .. } if value == 0.625));
    match &requests[2] {
        AudioRequest::PlayClip { event_params, .. } => {
            assert_eq!(event_params.get("gain"), Some(&0.7));
        }
        other => panic!("expected PlayClip, got {other:?}"),
    }
    assert!(matches!(requests[3], AudioRequest::SetParam { value, .. } if value == 0.375));
    assert!(matches!(requests[4], AudioRequest::PushMix { .. }));
    assert!(matches!(requests[5], AudioRequest::PopMix { id } if id != 999999));
    assert!(matches!(requests[6], AudioRequest::PopMix { id: 999999 }));
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn lua_audio_event_parameter_calls_reject_bad_types_and_non_finite_values() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local object = rve.find("player")
  local voice = rve.audio.play("/audio/hum.wav")
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = "bad"}))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = {[1] = 0.5}}))
  local too_many = {}
  for index = 1, 65 do too_many["param" .. index] = index end
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = too_many}))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = {gain = "bad"}}))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = {gain = 0/0}}))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = {gain = math.huge}}))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {params = {gain = -math.huge}}))
  assert(not pcall(rve.audio.set_param, voice, "gain", "bad"))
  assert(not pcall(rve.audio.set_param, voice, 123, 0.5))
  assert(not pcall(rve.audio.set_param, voice, "gain", 0/0))
  assert(not pcall(rve.audio.set_param, voice, "gain", math.huge))
  assert(not pcall(rve.audio.set_param, voice, "gain", -math.huge))
  assert(not pcall(rve.audio.set_param, 0, "gain", 0.5))
  assert(not pcall(object.set_sound_param, object, "gain", "bad"))
  assert(not pcall(object.set_sound_param, object, 123, 0.5))
  assert(not pcall(object.set_sound_param, object, "gain", 0/0))
  assert(not pcall(object.set_sound_param, object, "gain", math.huge))
  assert(not pcall(object.set_sound_param, object, "gain", -math.huge))
  assert(not pcall(object.set_audio_source, object, {params = "bad"}))
  assert(not pcall(object.set_audio_source, object, {params = {[1] = 0.5}}))
  assert(not pcall(object.set_audio_source, object, {params = too_many}))
  assert(not pcall(object.set_audio_source, object, {params = {gain = false}}))
  assert(not pcall(object.set_audio_source, object, {params = {gain = "bad"}}))
  assert(not pcall(object.set_audio_source, object, {params = {gain = 0/0}}))
  assert(not pcall(object.set_audio_source, object, {params = {gain = math.huge}}))
  assert(not pcall(object.set_audio_source, object, {params = {gain = -math.huge}}))
  assert(not pcall(rve.audio.push_mix, "../escape.rvemix"))
  assert(not pcall(rve.audio.push_mix, 42))
  assert(not pcall(rve.audio.pop_mix, 0))
  assert(not pcall(rve.audio.pop_mix, "bad"))
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_audio_requests();
    let events = host.drain_events();
    assert_eq!(
        requests.len(),
        1,
        "requests={requests:?}, events={events:?}"
    );
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn lua_audio_play_without_options_and_with_empty_options_stages_the_same_event_params() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.audio.play("/audio/hum.wav")
  rve.audio.play("/audio/hum.wav", {})
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_audio_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| matches!(
        request,
        AudioRequest::PlayClip { event_params, .. } if event_params.is_empty()
    )));
    assert!(host.drain_events().is_empty());
}

#[test]
fn audio_v29_requests_share_the_256_request_transaction_limit() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local accepted = 0
  for index = 1, 300 do
    if pcall(rve.audio.set_param, 1, "gain", index) then
      accepted = accepted + 1
    end
  end
  assert(accepted == 256)
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(
        host.drain_audio_requests().len(),
        crate::transaction::MAX_AUDIO_REQUESTS_PER_FRAME
    );
    assert!(host.drain_events().is_empty());
}

#[test]
fn a_failing_script_discards_its_audio_requests() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.find("player"):play_sound()
  rve.audio.play("/audio/hum.wav")
  error("boom")
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_audio_requests().is_empty());
    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error && event.message.contains("boom"))
    );
}

#[test]
fn voice_ids_are_nonzero_and_unique_within_a_session() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local first = rve.audio.play("/audio/hum.wav")
  local second = rve.audio.play("/audio/hum.wav")
  rve.find("player"):play_sound()
  assert(first ~= second and first > 0 and second > 0)
  rve.audio.stop(first)
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let ids: HashSet<_> = host
        .drain_audio_requests()
        .into_iter()
        .filter_map(|request| match request {
            AudioRequest::PlayClip { voice, .. } | AudioRequest::PlaySource { voice, .. } => {
                Some(voice)
            }
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 3, "каждый запуск получает свой id");
}

#[test]
fn play_sound_without_an_audio_source_is_a_lua_error() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local ok = pcall(function() rve.find("silent"):play_sound() end)
  assert(not ok)
  local stopped = pcall(function() rve.find("silent"):stop_sound() end)
  assert(not stopped)
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_audio_requests().is_empty());
    assert!(host.drain_events().is_empty());
}

#[test]
fn invalid_group_volume_or_path_is_rejected_without_queueing() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  assert(not pcall(rve.audio.set_group_volume, "sfx", 1))
  assert(not pcall(rve.audio.set_group_volume, "music", -1))
  assert(not pcall(rve.audio.set_group_volume, "music", 0/0))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {group = "master"}))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {volume = -0.5}))
  assert(not pcall(rve.audio.play, "../escape.wav"))
  assert(not pcall(rve.audio.stop, 0))
  assert(rve.find("player") ~= nil)
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_audio_requests().is_empty());
}

#[test]
fn audio_requests_per_frame_are_capped_and_the_overflow_is_a_script_error() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local accepted = 0
  for index = 1, 300 do
    if pcall(rve.audio.play, "/audio/hum.wav") then
      accepted = accepted + 1
    end
  end
  if accepted ~= 256 then
    error("accepted " .. accepted)
  end
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(
        host.drain_audio_requests().len(),
        crate::transaction::MAX_AUDIO_REQUESTS_PER_FRAME
    );
    assert!(
        host.drain_events()
            .iter()
            .all(|event| event.level != ScriptEventLevel::Error),
        "лимит отклоняет запрос, а не ломает скрипт"
    );
}

#[test]
fn volume_above_the_cap_is_rejected_in_lua_and_the_cap_itself_is_accepted() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  assert(pcall(rve.audio.set_group_volume, "music", 4))
  assert(not pcall(rve.audio.set_group_volume, "music", 4.5))
  assert(not pcall(rve.audio.play, "/audio/hum.wav", {volume = 5}))
  assert(pcall(rve.audio.play, "/audio/hum.wav", {volume = 4}))
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(host.drain_audio_requests().len(), 2);
    assert!(
        host.drain_events()
            .iter()
            .all(|event| event.level != ScriptEventLevel::Error)
    );
}

#[test]
fn sdk_and_scene_agree_on_the_volume_cap() {
    assert_eq!(rve_sdk::MAX_AUDIO_VOLUME, engine_scene::MAX_AUDIO_VOLUME);
}

#[test]
fn set_voice_position_is_rejected_for_a_two_d_voice_and_accepted_for_a_spatial_one() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  if self.flat == nil then
    self.flat = rve.audio.play("/audio/hum.wav")
    self.spatial = rve.audio.play("/audio/hum.wav", {position = {x = 0, y = 0, z = 0}})
  elseif self.phase == nil then
    self.phase = "spatial"
    rve.audio.set_voice_position(self.spatial, {x = 1, y = 2, z = 3})
  else
    rve.audio.set_voice_position(self.flat, {x = 1, y = 2, z = 3})
  end
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(host.drain_audio_requests().len(), 2);

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_audio_requests();
    assert!(
        matches!(requests.as_slice(), [AudioRequest::SetVoicePosition { .. }]),
        "{requests:?}"
    );
    assert!(host.drain_events().is_empty());

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_audio_requests().is_empty());
    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error
                && event.message.contains("spatial voice")),
        "2D-голос должен отвергаться с ошибкой"
    );
}

#[test]
fn set_voice_position_on_a_voice_played_in_the_same_call_is_rejected_without_queueing() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local voice = rve.audio.play("/audio/hum.wav")
  rve.audio.set_voice_position(voice, {x = 1, y = 2, z = 3})
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_audio_requests().is_empty());
    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error
                && event.message.contains("spatial voice"))
    );
}

#[test]
fn play_with_both_position_and_follow_is_a_script_error_and_queues_nothing() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.audio.play("/audio/hum.wav", {position = {x = 1, y = 0, z = 0}, follow = rve.find("player")})
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_audio_requests().is_empty());
    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error
                && event.message.contains("нельзя задать одновременно")),
    );
}

#[test]
fn fades_streaming_and_group_effects_reach_the_audio_requests() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local voice = rve.audio.play("/audio/hum.wav", {stream = true, fade_in = 1.5})
  rve.audio.stop(voice, 2)
  rve.find("player"):stop_sound(0.5)
  rve.audio.set_group_effects("music", {lowpass = 800, highpass = 60, reverb = {room_size = 0.8, wet = 0.4}})
  rve.audio.set_group_effects("master")
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_audio_requests();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert!(matches!(
        &requests[0],
        AudioRequest::PlayClip { params, .. } if params.stream && params.fade_in == 1.5
    ));
    assert!(matches!(requests[1], AudioRequest::StopVoice { fade, .. } if fade == 2.0));
    assert!(matches!(requests[2], AudioRequest::StopSource { fade, .. } if fade == 0.5));
    match requests[3] {
        AudioRequest::SetGroupEffects {
            group: AudioGroup::Music,
            effects,
        } => {
            assert_eq!((effects.lowpass_hz, effects.highpass_hz), (800.0, 60.0));
            let reverb = effects.reverb.expect("reverb задан");
            assert_eq!(
                (reverb.room_size, reverb.damping, reverb.wet),
                (0.8, 0.5, 0.4)
            );
        }
        ref other => panic!("ожидался SetGroupEffects: {other:?}"),
    }
    assert!(matches!(
        requests[4],
        AudioRequest::SetGroupEffects {
            group: AudioGroup::Master,
            effects,
        } if effects == engine_scene::AudioGroupEffects::default()
    ));
}

#[test]
fn invalid_fades_and_group_effects_are_script_errors_and_queue_nothing() {
    for call in [
        "rve.audio.stop(1, -1)",
        "rve.audio.stop(1, 61)",
        "rve.find(\"player\"):stop_sound(\"slow\")",
        "rve.audio.play(\"/audio/hum.wav\", {fade_in = 100})",
        "rve.audio.set_group_effects(\"music\", {lowpass = 5})",
        "rve.audio.set_group_effects(\"music\", {reverb = {wet = 2}})",
        "rve.audio.set_group_effects(\"music\", {echo = 1})",
    ] {
        let (mut world, mut host) = load(&format!(
            "local Script = {{}}\nfunction Script:on_update()\n  {call}\nend\nreturn Script\n"
        ));
        host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
        assert!(host.drain_audio_requests().is_empty(), "{call}");
        assert!(
            host.drain_events()
                .iter()
                .any(|event| event.level == ScriptEventLevel::Error),
            "{call}"
        );
    }
}

#[test]
fn sdk_and_scene_agree_on_the_fade_cap() {
    assert_eq!(rve_sdk::MAX_AUDIO_FADE, engine_scene::MAX_AUDIO_FADE);
}

const HALL_PREFAB: &str = r#"
[[objects]]
id = "frame"
[[objects]]
id = "wall"
parent = "frame"
[objects.acoustic_shape]
half_extents = [1.0, 1.0, 0.1]
group = "hall"
"#;

const ACOUSTIC_SCENE: &str = r#"
[[assets]]
path = "/prefabs/hall.rveprefab"
[[assets]]
path = "/player.lua"
[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "lobby_wall"
[objects.acoustic_shape]
half_extents = [1.0, 1.0, 0.1]
group = "lobby"

[[objects]]
id = "silent"
[[objects.lite_scripts]]
path = "/player.lua"

[[instances]]
id = "hall1"
prefab = "/prefabs/hall.rveprefab"
"#;

/// Мир сцены с раскрытым экземпляром `hall1` префаба с акустической группой `hall`.
fn acoustic_world() -> World {
    acoustic_world_with("")
}

/// [`acoustic_world`] with extra scene objects appended to the document.
pub(super) fn acoustic_world_with(extra: &str) -> World {
    let text = format!("{ACOUSTIC_SCENE}{extra}");
    let document = SceneDocument::parse("test.rvescene", &text).unwrap();
    let expanded = engine_scene::prefab::expand(&document, &mut |path| {
        assert_eq!(path.as_str(), "prefabs/hall.rveprefab");
        SceneDocument::parse_prefab("/prefabs/hall.rveprefab", HALL_PREFAB)
    })
    .unwrap()
    .document;
    World::from_document(&expanded).unwrap()
}

fn warnings(host: &mut ScriptHost) -> Vec<String> {
    host.drain_events()
        .into_iter()
        .filter(|event| event.level == ScriptEventLevel::Warn)
        .map(|event| event.message)
        .collect()
}

#[test]
fn lua_spatializer_reads_the_project_value_and_its_own_change() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.__before = rve.audio.get_spatializer()
  if rve.__before == "panning" then
    rve.audio.set_spatializer("hrtf")
  else
    rve.audio.set_spatializer("panning")
  end
  rve.__after = rve.audio.get_spatializer()
end
return Script
"#,
    );
    host.set_audio_spatializer(engine_scene::AudioSpatializer::Panning);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let rve: mlua::Table = host.lua.globals().get("rve").unwrap();
    assert_eq!(rve.get::<String>("__before").unwrap(), "panning");
    assert_eq!(rve.get::<String>("__after").unwrap(), "hrtf");
    assert_eq!(
        host.drain_audio_requests(),
        [AudioRequest::SetSpatializer {
            spatializer: engine_scene::AudioSpatializer::Hrtf
        }]
    );

    // The committed change is what the next frame sees.
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(rve.get::<String>("__before").unwrap(), "hrtf");
    assert_eq!(rve.get::<String>("__after").unwrap(), "panning");
}

#[test]
fn lua_rejected_spatializer_is_a_script_error_and_a_failed_call_keeps_the_old_value() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.__seen = rve.audio.get_spatializer()
  rve.audio.set_spatializer("panning")
  rve.audio.set_spatializer("stereo")
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let errors: Vec<_> = host
        .drain_events()
        .into_iter()
        .filter(|event| event.level == ScriptEventLevel::Error)
        .map(|event| event.message)
        .collect();
    assert!(
        errors
            .iter()
            .any(|message| message.contains("spatializer must be hrtf or panning")),
        "{errors:?}"
    );
    assert!(host.drain_audio_requests().is_empty());
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let rve: mlua::Table = host.lua.globals().get("rve").unwrap();
    assert_eq!(rve.get::<String>("__seen").unwrap(), "hrtf");
}

#[test]
fn lua_acoustic_groups_target_the_scene_or_the_objects_prefab_instance() {
    let mut world = acoustic_world();
    let sources = BTreeMap::from([(
        "player.lua".to_owned(),
        r#"
local Script = {}
function Script:on_update()
  rve.audio.set_acoustic_group("lobby", "proxy")
  rve.__child = rve.find("hall1.wall"):set_acoustic_group("hall", "off")
  rve.audio.set_acoustic_group("hall", "detail")
  rve.find("hall1"):set_acoustic_group("missing", "auto")
end
return Script
"#
        .to_owned(),
    )]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    let hall = world.handle("hall1").unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let mode = engine_scene::AcousticGroupMode::parse;
    assert_eq!(
        host.drain_audio_requests(),
        [
            AudioRequest::SetAcousticGroup {
                instance: None,
                name: "lobby".to_owned(),
                mode: mode("proxy").unwrap(),
            },
            AudioRequest::SetAcousticGroup {
                instance: Some(hall),
                name: "hall".to_owned(),
                mode: mode("off").unwrap(),
            },
            AudioRequest::SetAcousticGroup {
                instance: None,
                name: "hall".to_owned(),
                mode: mode("detail").unwrap(),
            },
            AudioRequest::SetAcousticGroup {
                instance: Some(hall),
                name: "missing".to_owned(),
                mode: mode("auto").unwrap(),
            },
        ]
    );
    let rve: mlua::Table = host.lua.globals().get("rve").unwrap();
    assert!(rve.get::<bool>("__child").unwrap());
    // The scene has no shapes of "hall" (they belong to hall1), and hall1 has no "missing".
    let first = warnings(&mut host);
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(first[0].contains("\"hall\"") && first[0].contains("the scene"));
    assert!(first[1].contains("\"missing\"") && first[1].contains("prefab instance"));

    // Every later frame repeats the calls without repeating the warnings.
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(host.drain_audio_requests().len(), 4);
    assert!(warnings(&mut host).is_empty());
}

#[test]
fn lua_acoustic_group_rejects_bad_modes_and_objects_outside_prefab_instances() {
    for (call, expected) in [
        (
            r#"rve.audio.set_acoustic_group("lobby", "loud")"#,
            "acoustic group mode must be auto, detail, proxy or off",
        ),
        (
            r#"rve.find("hall1.wall"):set_acoustic_group("hall", "on")"#,
            "acoustic group mode must be auto, detail, proxy or off",
        ),
        (
            r#"rve.audio.set_acoustic_group("", "auto")"#,
            "acoustic group name must not be empty",
        ),
        (
            r#"rve.find("lobby_wall"):set_acoustic_group("lobby", "auto")"#,
            "not part of a prefab instance",
        ),
    ] {
        let mut world = acoustic_world();
        let source = format!(
            "local Script = {{}}\nfunction Script:on_update()\n  {call}\nend\nreturn Script\n"
        );
        let sources = BTreeMap::from([("player.lua".to_owned(), source)]);
        let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
        host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
        let errors: Vec<_> = host
            .drain_events()
            .into_iter()
            .filter(|event| event.level == ScriptEventLevel::Error)
            .map(|event| event.message)
            .collect();
        assert!(
            errors.iter().any(|message| message.contains(expected)),
            "{call}: {errors:?}"
        );
        assert!(host.drain_audio_requests().is_empty(), "{call}");
    }
}

#[test]
fn lua_rejects_acoustic_group_names_over_256_utf8_bytes() {
    let name = "x".repeat(257);
    let source = format!(
        "local Script = {{}}\nfunction Script:on_update()\n  rve.audio.set_acoustic_group(\"{name}\", \"off\")\nend\nreturn Script\n"
    );
    let (mut world, mut host) = load(&source);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let errors: Vec<_> = host
        .drain_events()
        .into_iter()
        .filter(|event| event.level == ScriptEventLevel::Error)
        .map(|event| event.message)
        .collect();
    assert!(
        errors
            .iter()
            .any(|message| message.contains("acoustic group name exceeds 256 UTF-8 bytes")),
        "{errors:?}"
    );
    assert!(host.drain_audio_requests().is_empty());
}

#[test]
fn lua_acoustic_group_reuses_validation_for_known_groups() {
    let world = acoustic_world();
    let sources = BTreeMap::from([(
        "player.lua".to_owned(),
        r#"
local Script = {}
function Script:on_update()
  rve.audio.set_acoustic_group("lobby", "off")
  rve.audio.set_acoustic_group("lobby", "proxy")
end
return Script
"#
        .to_owned(),
    )]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    let mut world = world;
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(host.transaction.acoustic_group_world_scans(), 1);
}

#[test]
fn spawning_acoustic_shapes_invalidates_cached_group_presence() {
    let world = acoustic_world();
    let sources = BTreeMap::from([(
        "player.lua".to_owned(),
        r#"
local Script = {}
function Script:on_update()
  rve.audio.set_acoustic_group("lobby", "off")
  rve.audio.set_acoustic_group("lobby", "proxy")
  local spawned = rve.find("spawned")
  if spawned then spawned:set_acoustic_group("hall", "off") end
end
return Script
"#
        .to_owned(),
    )]);
    let mut catalog = PrefabCatalog::default();
    catalog.insert(
        "prefabs/hall.rveprefab",
        PrefabSpec {
            kind: PrefabKind::Fast,
            max_instances: None,
        },
    );
    let mut host = ScriptHost::load_with_options(
        &world,
        "scene",
        &sources,
        None,
        ScriptLoadOptions {
            prefabs: catalog,
            ..ScriptLoadOptions::default()
        },
    )
    .unwrap();
    let path = VirtualPath::parse("prefabs/hall.rveprefab").unwrap();
    let mut read = |_: &VirtualPath| -> Result<String, String> { Ok(HALL_PREFAB.to_owned()) };
    let template = Arc::new(PrefabTemplate::load(&path, &mut read).unwrap());
    host.register_prefab(&world, "prefabs/hall.rveprefab", template, &sources)
        .unwrap();
    let mut world = world;

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(host.transaction.acoustic_group_world_scans(), 1);
    assert!(warnings(&mut host).is_empty());

    host.spawn_external(
        &mut world,
        "prefabs/hall.rveprefab",
        SpawnOptions {
            id: Some("spawned".to_owned()),
            ..SpawnOptions::default()
        },
    )
    .unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());

    assert_eq!(host.transaction.acoustic_group_world_scans(), 3);
    assert!(warnings(&mut host).is_empty());
}

#[test]
fn lua_acoustic_group_warning_cache_evicts_oldest_keys() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
local next_group = 1
function Script:on_update()
  if rve.__repeat_group then
    rve.audio.set_acoustic_group("group-1", "off")
    return
  end
  for i = 1, 256 do
    rve.audio.set_acoustic_group("group-" .. next_group, "off")
    next_group = next_group + 1
  end
end
return Script
"#,
    );
    for frame in 0..17 {
        host.update(
            &mut world,
            1.0 / 60.0,
            crate::ScriptTime {
                frame,
                ..ScriptTime::default()
            },
        );
        host.drain_audio_requests();
        warnings(&mut host);
    }

    let rve: mlua::Table = host.lua.globals().get("rve").unwrap();
    rve.set("__repeat_group", true).unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let repeated = warnings(&mut host);
    assert_eq!(repeated.len(), 1, "oldest warning key should be evicted");
}

#[test]
fn lua_acoustic_group_warning_is_retried_after_a_failed_callback() {
    let source = r#"
local Script = {}
function Script:on_update()
  rve.audio.set_acoustic_group("failed-group", "off")
  error("abort callback")
end
return Script
"#;
    let success = r#"
local Script = {}
function Script:on_update()
  rve.audio.set_acoustic_group("failed-group", "off")
end
return Script
"#;
    let scene = r#"
[[assets]]
path = "/failing.lua"
[[assets]]
path = "/success.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "first"
[[objects.lite_scripts]]
path = "/failing.lua"
[[objects]]
id = "second"
[[objects.lite_scripts]]
path = "/success.lua"
"#;
    let document = engine_scene::SceneDocument::parse("test.rvescene", scene).unwrap();
    let mut world = World::from_document(&document).unwrap();
    let sources = BTreeMap::from([
        ("failing.lua".to_owned(), source.to_owned()),
        ("success.lua".to_owned(), success.to_owned()),
    ]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let failed = host.drain_events();
    assert!(
        failed
            .iter()
            .any(|event| event.message.contains("abort callback"))
    );
    let retried: Vec<_> = failed
        .into_iter()
        .filter(|event| event.level == ScriptEventLevel::Warn)
        .collect();
    assert_eq!(retried.len(), 1, "the next callback must retry the warning");
    assert!(retried[0].source.contains("second"), "{retried:?}");
    assert_eq!(host.transaction.acoustic_group_world_scans(), 1);
}

#[test]
fn lua_acoustic_group_warning_is_reissued_after_scene_replacement() {
    let mut world = acoustic_world();
    let sources = BTreeMap::from([(
        "player.lua".to_owned(),
        r#"
local Script = {}
function Script:on_update()
  rve.audio.set_acoustic_group("missing-after-replacement", "off")
end
return Script
"#
        .to_owned(),
    )]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(warnings(&mut host).len(), 1);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(warnings(&mut host).is_empty());

    host.replace_scene(
        &mut world,
        acoustic_world(),
        &sources,
        "next",
        ScriptTime::default(),
    )
    .unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(warnings(&mut host).len(), 1);
}

#[test]
fn lua_acoustic_group_requests_share_the_per_frame_audio_limit() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  for i = 1, 300 do
    rve.audio.set_spatializer("panning")
  end
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let errors: Vec<_> = host
        .drain_events()
        .into_iter()
        .filter(|event| event.level == ScriptEventLevel::Error)
        .map(|event| event.message)
        .collect();
    assert!(
        errors
            .iter()
            .any(|message| message.contains("audio requests limit")),
        "{errors:?}"
    );
}

#[test]
fn lua_has_component_reports_acoustic_components() {
    let mut world = acoustic_world();
    let sources = BTreeMap::from([(
        "player.lua".to_owned(),
        r#"
local Script = {}
function Script:on_update()
  rve.__shape = rve.find("lobby_wall"):has_component("acoustic_shape")
  rve.__probes = rve.find("lobby_wall"):has_component("acoustic_probes")
end
return Script
"#
        .to_owned(),
    )]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let rve: mlua::Table = host.lua.globals().get("rve").unwrap();
    assert!(rve.get::<bool>("__shape").unwrap());
    assert!(!rve.get::<bool>("__probes").unwrap());
}

#[test]
fn object_acoustic_group_targets_the_nearest_house_inside_a_street_prefab() {
    let street = "[[assets]]\npath = \"/prefabs/hall.rveprefab\"\n[[objects]]\nid = \"street\"\n[[instances]]\nid = \"north\"\nparent = \"street\"\nprefab = \"/prefabs/hall.rveprefab\"\n[[instances]]\nid = \"south\"\nparent = \"street\"\nprefab = \"/prefabs/hall.rveprefab\"\n";
    let text = "[[assets]]\npath = \"/prefabs/street.rveprefab\"\n[[assets]]\npath = \"/player.lua\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"silent\"\n[[objects.lite_scripts]]\npath = \"/player.lua\"\n[[instances]]\nid = \"main\"\nprefab = \"/prefabs/street.rveprefab\"\n";
    let document = SceneDocument::parse("test.rvescene", text).unwrap();
    let expanded = engine_scene::prefab::expand(&document, &mut |path| {
        let (label, text) = match path.as_str() {
            "prefabs/hall.rveprefab" => ("/prefabs/hall.rveprefab", HALL_PREFAB),
            _ => ("/prefabs/street.rveprefab", street),
        };
        SceneDocument::parse_prefab(label, text)
    })
    .unwrap()
    .document;
    let mut world = World::from_document(&expanded).unwrap();
    let sources = BTreeMap::from([(
        "player.lua".to_owned(),
        "local Script = {}\nfunction Script:on_update()\n  rve.find(\"main.north.wall\"):set_acoustic_group(\"hall\", \"off\")\nend\nreturn Script\n"
            .to_owned(),
    )]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(
        host.drain_audio_requests(),
        [AudioRequest::SetAcousticGroup {
            instance: world.handle("main.north"),
            name: "hall".to_owned(),
            mode: engine_scene::AcousticGroupMode::Off,
        }]
    );
    assert!(
        warnings(&mut host).is_empty(),
        "the north house has the group"
    );
}

#[test]
fn precise_audio_play_and_follow_are_exclusive() {
    let (mut world, mut host) = load(
        r#"
local S={}
function S:on_update()
 local p={x=10000000.01,y=-10000000.01,z=512.01}
 assert(not pcall(rve.audio.play64,"/audio/hum.wav",{position=p,follow=self.object}))
 rve.audio.play64("/audio/hum.wav",{position=p,stream=true,params={speed=2}})
end
return S
"#,
    );
    host.update(&mut world, 0.01, ScriptTime::default());
    let requests = host.drain_audio_requests();
    let [
        AudioRequest::PlayClip {
            params,
            event_params,
            ..
        },
    ] = requests.as_slice()
    else {
        panic!("{requests:?}")
    };
    assert_eq!(
        params.position.unwrap().exact(),
        engine_scene::WorldPosition::from_meters([10_000_000.01, -10_000_000.01, 512.01])
    );
    assert!(params.stream);
    assert_eq!(event_params["speed"], 2.);
}
