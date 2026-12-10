use super::ScriptHost;
use crate::{ScriptEventLevel, ScriptTime};
use engine_scene::{AudioGroup, AudioRequest, SceneDocument, World};
use std::collections::{BTreeMap, HashSet};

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
            assert_eq!(params.position, Some([1.0, 2.0, 3.0]));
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
