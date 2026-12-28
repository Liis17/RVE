//! ABI-тесты компонентных callbacks: вызовы идут через таблицу `RveHost` той же транзакцией, что и
//! скрипт, поэтому проверяется состояние, которое увидит следующий вызов до и после commit.

use super::*;
use crate::actions::ActionFrame;
use crate::host::ScriptHost;
use crate::lifecycle::Lifecycle;
use crate::physics::PhysicsScriptState;
use crate::types::{ScriptCursor, ScriptInput};
use crate::{ScriptEventLevel, ScriptTime};
use engine_scene::{MAX_SOUND_EVENT_PARAMETERS, SceneDocument, World};
use rve_sdk::abi::{
    RVE_AUDIO_GROUP_EFFECTS, RVE_LIGHT_POINT, RVE_LIGHT_SPOT, RVE_MAX_PARTICLE_BURST,
    RVE_PARTICLE_BURST, RVE_PARTICLE_RESTART, RveAudioEventParam, RveAudioPlayExParams,
    RveAudioPlayback, RveAudioSourceState, RveEnvironmentState, RveLightState,
    RveMeshMaterialParams, RveProceduralSky, RveStatus, RveStr,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

const SKY_SCENE: &str = r#"
[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "sky"
[objects.environment.procedural]
zenith_color = [0.1, 0.2, 0.8]
horizon_color = [0.6, 0.6, 0.6]
ground_color = [0.1, 0.1, 0.1]
sun_size_deg = 1.0
sun_intensity = 3.0
"#;

const HDR_SCENE: &str = r#"
[[assets]]
path = "/sky.hdr"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "sky"
[objects.environment]
hdr = "/sky.hdr"
intensity = 1.0
"#;

fn world(source: &str) -> World {
    World::from_document(&SceneDocument::parse("scene.rvescene", source).unwrap()).unwrap()
}

pub(super) fn writable_transaction(world: &World) -> ScriptTransaction {
    let mut transaction = ScriptTransaction::default();
    transaction.begin(ScriptTransactionInit {
        world,
        self_object: Some(world.active_camera()),
        source: "scene/camera/Probe",
        writable: true,
        actions: Arc::new(ActionFrame::empty(ScriptInput::default())),
        queued_messages: (0, 0),
        queued_audio: 0,
        queued_animation: 0,
        queued_rumble: 0,
        net: Default::default(),
        queued_net: 0,
        physics: Rc::new(RefCell::new(PhysicsScriptState::default())),
        physics_phase_dt: None,
        lifecycle: Rc::new(RefCell::new(Lifecycle::default())),
        lifecycle_writes: true,
        instance_serial: 0,
        instance_enabled: true,
        cursor: ScriptCursor::default(),
    });
    transaction
}

#[test]
fn fog_callbacks_round_trip_every_field_and_refuse_bad_values() {
    use rve_sdk::abi::{
        RVE_FOG_QUALITY_GLOBAL, RVE_FOG_QUALITY_HIGH, RVE_FOG_QUALITY_LOW, RVE_FOG_QUALITY_MEDIUM,
        RVE_FOG_QUALITY_OFF, RveFogState,
    };
    let world = world(
        "[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"mist\"\n[objects.volumetric_fog]\n",
    );
    let mist = world.handle("mist").unwrap().to_abi().unwrap();
    let camera = world.handle("camera").unwrap().to_abi().unwrap();
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let (get, set) = (host.fog_get.unwrap(), host.fog_set.unwrap());
    let get_quality = host.fog_get_quality.unwrap();
    let set_quality = host.fog_set_quality.unwrap();
    // SAFETY: state pointers are null or valid for each synchronous callback.
    unsafe {
        let mut state = RveFogState {
            density: 9.0,
            ..RveFogState::default()
        };
        assert!(get(host.ctx, mist, &mut state));
        assert_eq!(
            state,
            RveFogState::default(),
            "SDK defaults match the scene"
        );

        let mut written = RveFogState {
            size: [1.0, 2.0, 3.0],
            edge_softness: 0.4,
            height_falloff: 0.5,
            color: [0.1, 0.2, 0.3],
            density: 0.6,
            opacity: 0.7,
            noise_scale: 8.0,
            noise_strength: 0.9,
            wind: [1.1, 1.2, 1.3],
            turbulence: 1.4,
            scattering: 1.5,
            anisotropy: -0.6,
            quality: RVE_FOG_QUALITY_GLOBAL,
            receive_shadows: false,
        };
        for quality in [
            RVE_FOG_QUALITY_GLOBAL,
            RVE_FOG_QUALITY_LOW,
            RVE_FOG_QUALITY_MEDIUM,
            RVE_FOG_QUALITY_HIGH,
        ] {
            written.quality = quality;
            assert!(set(host.ctx, mist, &written));
            assert!(get(host.ctx, mist, &mut state));
            assert_eq!(state, written);
        }
        for invalid in [
            RveFogState {
                density: -1.0,
                ..written
            },
            RveFogState {
                quality: RVE_FOG_QUALITY_OFF,
                ..written
            },
        ] {
            assert!(!set(host.ctx, mist, &invalid));
        }
        assert!(!set(host.ctx, camera, &written));
        assert!(!set(host.ctx, mist, std::ptr::null()));
        assert!(!get(host.ctx, camera, &mut state));
        assert!(!get(host.ctx, mist, std::ptr::null_mut()));
        assert!(get(host.ctx, mist, &mut state));
        assert_eq!(state, written, "refused writes keep the staged value");

        let mut code = u32::MAX;
        assert!(get_quality(host.ctx, &mut code));
        assert_eq!(code, RVE_FOG_QUALITY_MEDIUM);
        for quality in [
            RVE_FOG_QUALITY_OFF,
            RVE_FOG_QUALITY_LOW,
            RVE_FOG_QUALITY_MEDIUM,
            RVE_FOG_QUALITY_HIGH,
        ] {
            assert!(set_quality(host.ctx, quality));
            assert!(get_quality(host.ctx, &mut code));
            assert_eq!(code, quality);
        }
        assert!(!set_quality(host.ctx, RVE_FOG_QUALITY_GLOBAL));
        assert!(!set_quality(host.ctx, 99));
        assert!(!get_quality(host.ctx, std::ptr::null_mut()));
    }
}

#[test]
fn environment_set_with_an_invalid_sky_stages_nothing_even_with_a_valid_intensity() {
    let world = world(SKY_SCENE);
    let sky = world.handle("sky").unwrap().to_abi().unwrap();
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get = host.environment_get.unwrap();
    let set = host.environment_set.unwrap();
    // SAFETY: state pointers are valid for each synchronous callback.
    unsafe {
        let mut before = RveEnvironmentState::default();
        assert!(get(host.ctx, sky, &mut before));
        let invalid = RveEnvironmentState {
            intensity: 2.0,
            has_sky: true,
            sky: RveProceduralSky {
                sun_size_deg: 0.0,
                ..before.sky
            },
        };
        assert!(!set(host.ctx, sky, &invalid));
        let mut after = RveEnvironmentState::default();
        assert!(get(host.ctx, sky, &mut after));
        assert_eq!(after, before, "отказ не оставляет частичной записи");
    }
}

#[test]
fn environment_set_rejecting_a_procedural_sky_preserves_hdr_intensity() {
    let world = world(HDR_SCENE);
    let sky = world.handle("sky").unwrap().to_abi().unwrap();
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get = host.environment_get.unwrap();
    let set = host.environment_set.unwrap();
    // SAFETY: state pointers are valid for each synchronous callback.
    unsafe {
        let mut before = RveEnvironmentState::default();
        assert!(get(host.ctx, sky, &mut before));
        assert!(!before.has_sky);
        let rejected = RveEnvironmentState {
            intensity: 2.5,
            has_sky: true,
            sky: RveProceduralSky {
                zenith_color: [0.1, 0.2, 0.8],
                horizon_color: [0.6, 0.6, 0.6],
                ground_color: [0.1, 0.1, 0.1],
                sun_size_deg: 1.0,
                sun_intensity: 3.0,
            },
        };
        assert!(!set(host.ctx, sky, &rejected));
        let mut after = RveEnvironmentState::default();
        assert!(get(host.ctx, sky, &mut after));
        assert_eq!(after, before, "HDR rejection must not stage the intensity");
    }
}

#[test]
fn environment_set_with_a_valid_sky_is_visible_before_commit() {
    let world = world(SKY_SCENE);
    let sky = world.handle("sky").unwrap().to_abi().unwrap();
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get = host.environment_get.unwrap();
    let set = host.environment_set.unwrap();
    // SAFETY: state pointers are valid for each synchronous callback.
    unsafe {
        let mut before = RveEnvironmentState::default();
        assert!(get(host.ctx, sky, &mut before));
        let staged = RveEnvironmentState {
            intensity: 2.5,
            has_sky: true,
            sky: RveProceduralSky {
                sun_intensity: 4.0,
                ..before.sky
            },
        };
        assert!(set(host.ctx, sky, &staged));
        let mut after = RveEnvironmentState::default();
        assert!(get(host.ctx, sky, &mut after));
        assert_eq!(after.intensity, 2.5);
        assert_eq!(after.sky.sun_intensity, 4.0);
    }
}

const MATERIAL_SCENE: &str = r#"
[[assets]]
path = "/models/crate.fbx"
[[assets]]
path = "/materials/gold.rvemat"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "crate"
[objects.mesh_renderer]
model = "/models/crate.fbx"
"#;

#[test]
fn mesh_set_material_path_accepts_a_declared_rvemat_and_reports_refusals() {
    let world = world(MATERIAL_SCENE);
    let crate_abi = world.handle("crate").unwrap().to_abi().unwrap();
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let set = host.mesh_set_material_path.unwrap();
    // SAFETY: the path strings are valid for each synchronous callback.
    unsafe {
        assert!(!set(
            host.ctx,
            crate_abi,
            RveStr::from_static("/materials/silver.rvemat")
        ));
        let message = context.error.clone().unwrap_or_default();
        assert!(message.contains("не объявлен"), "{message}");
        assert!(set(
            host.ctx,
            crate_abi,
            RveStr::from_static("/materials/gold.rvemat")
        ));
        assert!(!set(
            host.ctx,
            0,
            RveStr::from_static("/materials/gold.rvemat")
        ));
    }
}

const COMPONENT_SCENE: &str = r#"
[[assets]]
path = "/models/crate.fbx"
[[assets]]
path = "/audio/hum.wav"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "lamp"
[objects.point_light]
intensity = 2.0
[[objects]]
id = "crate"
[objects.mesh_renderer]
model = "/models/crate.fbx"
[[objects]]
id = "fire"
[objects.particle_emitter]
[[objects]]
id = "tower"
[objects.mesh_renderer]
model = "/models/crate.fbx"
[objects.lod_group]
cull_distance = 50.0
[[objects.lod_group.levels]]
model = "/models/crate.fbx"
distance = 10.0
[[objects.lod_group.levels]]
model = "/models/crate.fbx"
distance = 20.0
[[objects]]
id = "speaker"
[objects.audio_source]
clip = "/audio/hum.wav"
"#;

fn abi_handle(world: &World, id: &str) -> u64 {
    world.handle(id).unwrap().to_abi().unwrap()
}

#[test]
fn light_get_and_set_round_trip_and_refuse_bad_values_without_writing() {
    let world = world(COMPONENT_SCENE);
    let lamp = abi_handle(&world, "lamp");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get = host.light_get.unwrap();
    let set = host.light_set.unwrap();
    // SAFETY: state pointers are valid for each synchronous callback.
    unsafe {
        let mut before = RveLightState::default();
        assert!(get(host.ctx, lamp, RVE_LIGHT_POINT, &mut before));
        assert_eq!(before.intensity, 2.0);
        let refused = RveLightState {
            intensity: -1.0,
            ..before
        };
        assert!(!set(host.ctx, lamp, RVE_LIGHT_POINT, &refused));
        assert!(context.error.is_some());
        let mut after = RveLightState::default();
        assert!(get(host.ctx, lamp, RVE_LIGHT_POINT, &mut after));
        assert_eq!(after, before, "отказ не меняет свет");

        let valid = RveLightState {
            intensity: 3.0,
            ..before
        };
        assert!(set(host.ctx, lamp, RVE_LIGHT_POINT, &valid));
        assert!(get(host.ctx, lamp, RVE_LIGHT_POINT, &mut after));
        assert_eq!(after.intensity, 3.0, "запись видна до commit");

        assert!(!get(host.ctx, lamp, RVE_LIGHT_POINT, std::ptr::null_mut()));
        assert!(!set(host.ctx, lamp, RVE_LIGHT_POINT, std::ptr::null()));
        assert!(!get(host.ctx, lamp, RVE_LIGHT_SPOT, &mut after));
    }
}

#[test]
fn mesh_visibility_material_and_particle_state_read_back_pending_writes() {
    let world = world(COMPONENT_SCENE);
    let crate_handle = abi_handle(&world, "crate");
    let camera = abi_handle(&world, "camera");
    let fire = abi_handle(&world, "fire");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get_visible = host.mesh_get_visible.unwrap();
    let set_visible = host.mesh_set_visible.unwrap();
    let get_playing = host.particles_get_playing.unwrap();
    let set_playing = host.particles_set_playing.unwrap();
    let command = host.particles_command.unwrap();
    let set_params = host.mesh_set_material_params.unwrap();
    let wetness = host.mesh_set_wetness.unwrap();
    let ripple = host.mesh_set_ripple_strength.unwrap();
    // SAFETY: output and input pointers are valid for each synchronous callback.
    unsafe {
        let mut visible = false;
        assert!(get_visible(host.ctx, crate_handle, &mut visible));
        assert!(visible);
        assert!(!get_visible(host.ctx, camera, &mut visible));
        assert!(!get_visible(host.ctx, crate_handle, std::ptr::null_mut()));
        assert!(set_visible(host.ctx, crate_handle, false));
        assert!(get_visible(host.ctx, crate_handle, &mut visible));
        assert!(!visible, "скрытие видно до commit");
        assert!(!set_visible(host.ctx, camera, false));

        let mut playing = false;
        assert!(get_playing(host.ctx, fire, &mut playing));
        assert!(playing);
        assert!(set_playing(host.ctx, fire, false));
        assert!(get_playing(host.ctx, fire, &mut playing));
        assert!(!playing);
        assert!(!set_playing(host.ctx, camera, true));
        assert!(!get_playing(host.ctx, fire, std::ptr::null_mut()));

        assert!(!command(host.ctx, fire, RVE_PARTICLE_BURST, 0));
        assert!(!command(
            host.ctx,
            fire,
            RVE_PARTICLE_BURST,
            RVE_MAX_PARTICLE_BURST + 1
        ));
        assert!(!command(host.ctx, fire, 9, 1));
        assert!(command(host.ctx, fire, RVE_PARTICLE_RESTART, 0));
        assert!(command(host.ctx, fire, RVE_PARTICLE_BURST, 4));

        let params = RveMeshMaterialParams {
            has_roughness: true,
            roughness: 1.5,
            ..Default::default()
        };
        assert!(!set_params(host.ctx, crate_handle, &params));
        assert!(!set_params(host.ctx, crate_handle, std::ptr::null()));
        assert!(wetness(host.ctx, crate_handle, 0.25));
        assert!(!wetness(host.ctx, crate_handle, f32::NAN));
        assert!(!wetness(host.ctx, camera, 1.0));
        assert!(ripple(host.ctx, crate_handle, 0.75));
        assert!(!ripple(host.ctx, crate_handle, f32::INFINITY));
        assert!(!ripple(host.ctx, camera, 1.0));
    }
}

#[test]
fn lod_get_reports_every_level_and_writes_only_the_capacity() {
    let world = world(COMPONENT_SCENE);
    let tower = abi_handle(&world, "tower");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get = host.lod_get.unwrap();
    let set = host.lod_set.unwrap();
    // SAFETY: buffers and out-pointers are valid for each synchronous callback.
    unsafe {
        let mut count = 0_usize;
        let mut has_cull = false;
        let mut cull = 0.0_f32;
        let mut buffer = [-1.0_f32; 2];
        assert!(get(
            host.ctx,
            tower,
            buffer.as_mut_ptr(),
            1,
            &mut count,
            &mut has_cull,
            &mut cull
        ));
        assert_eq!(count, 2, "счётчик всегда полный");
        assert_eq!(buffer, [10.0, -1.0], "записан только capacity");
        assert!(has_cull);
        assert_eq!(cull, 50.0);

        assert!(get(
            host.ctx,
            tower,
            std::ptr::null_mut(),
            0,
            &mut count,
            &mut has_cull,
            &mut cull
        ));
        assert_eq!(count, 2);
        assert!(!get(
            host.ctx,
            tower,
            buffer.as_mut_ptr(),
            2,
            std::ptr::null_mut(),
            &mut has_cull,
            &mut cull
        ));

        let decreasing = [30.0_f32, 20.0];
        assert!(!set(host.ctx, tower, decreasing.as_ptr(), 2, true, 50.0));
        assert!(!set(host.ctx, tower, std::ptr::null(), 1, false, 0.0));
        assert!(get(
            host.ctx,
            tower,
            buffer.as_mut_ptr(),
            2,
            &mut count,
            &mut has_cull,
            &mut cull
        ));
        assert_eq!(
            (count, buffer),
            (2, [10.0, 20.0]),
            "отказ не меняет дистанции"
        );

        // Число уровней сохраняется: новые дистанции должны быть столько же и возрастать.
        let replaced = [5.0_f32, 15.0];
        assert!(set(host.ctx, tower, replaced.as_ptr(), 2, false, 0.0));
        assert!(get(
            host.ctx,
            tower,
            buffer.as_mut_ptr(),
            2,
            &mut count,
            &mut has_cull,
            &mut cull
        ));
        assert_eq!((count, buffer), (2, [5.0, 15.0]));
        assert!(!has_cull, "без cull_distance флаг сбрасывается");
    }
}

#[test]
fn screen_size_lod_group_has_no_distances_for_native_scripts() {
    let world = world(
        &COMPONENT_SCENE
            .replace("cull_distance = 50.0", "mode = \"screen_size\"")
            .replace("distance = 10.0", "screen_size = 0.5")
            .replace("distance = 20.0", "screen_size = 0.2"),
    );
    let tower = abi_handle(&world, "tower");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    // SAFETY: buffers and out-pointers are valid for each synchronous callback.
    unsafe {
        let mut count = 0_usize;
        assert!(!host.lod_get.unwrap()(
            host.ctx,
            tower,
            std::ptr::null_mut(),
            0,
            &mut count,
            std::ptr::null_mut(),
            std::ptr::null_mut()
        ));
        let distances = [5.0_f32, 15.0];
        assert!(!host.lod_set.unwrap()(
            host.ctx,
            tower,
            distances.as_ptr(),
            2,
            false,
            0.0
        ));
    }
}

#[test]
fn audio_source_round_trips_and_refuses_invalid_settings_without_writing() {
    let world = world(COMPONENT_SCENE);
    let speaker = abi_handle(&world, "speaker");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let get = host.audio_get_source.unwrap();
    let set = host.audio_set_source.unwrap();
    // SAFETY: state pointers are valid for each synchronous callback.
    unsafe {
        let mut before = RveAudioSourceState::default();
        assert!(get(host.ctx, speaker, &mut before));
        let refused = RveAudioSourceState {
            pitch: 0.0,
            ..before
        };
        assert!(!set(host.ctx, speaker, &refused));
        let mut after = RveAudioSourceState::default();
        assert!(get(host.ctx, speaker, &mut after));
        assert_eq!(after, before, "отказ не меняет источник");

        let valid = RveAudioSourceState {
            volume: 0.5,
            ..before
        };
        assert!(set(host.ctx, speaker, &valid));
        assert!(get(host.ctx, speaker, &mut after));
        assert_eq!(after.volume, 0.5);
        assert!(!get(host.ctx, speaker, std::ptr::null_mut()));
        assert!(!set(host.ctx, speaker, std::ptr::null()));
    }
}

#[test]
fn abi29_audio_callbacks_reject_non_finite_values_and_bad_inputs() {
    let world = world(COMPONENT_SCENE);
    let speaker = abi_handle(&world, "speaker");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let set_param = host.audio_set_param.unwrap();
    let set_source_param = host.audio_set_source_param.unwrap();
    let set_source_params = host.audio_set_source_params.unwrap();
    let play = host.audio_play_clip_params.unwrap();
    let get_source_params = host.audio_get_source_params.unwrap();
    let push_mix = host.audio_push_mix.unwrap();
    let pop_mix = host.audio_pop_mix.unwrap();
    let path = RveStr::from_static("/audio/hum.wav");
    let play_params = RveAudioPlayExParams::default();
    let playback = RveAudioPlayback::default();
    let too_many_params = (0..=MAX_SOUND_EVENT_PARAMETERS)
        .map(|_| RveAudioEventParam {
            name: RveStr::from_static("gain"),
            value: 0.5,
        })
        .collect::<Vec<_>>();
    // SAFETY: every pointer refers to a live local value for the synchronous callback.
    unsafe {
        assert!(!get_source_params(
            host.ctx,
            speaker,
            None,
            std::ptr::null_mut(),
        ));
        assert_eq!(
            play(
                host.ctx,
                path,
                &play_params,
                &playback,
                too_many_params.as_ptr(),
                too_many_params.len(),
                &mut 0,
            ),
            RveStatus::Error as u32
        );
        assert_eq!(
            context.error.as_deref(),
            Some("audio event params accepts up to 64 parameters")
        );
        assert!(!set_source_params(
            host.ctx,
            speaker,
            too_many_params.as_ptr(),
            too_many_params.len(),
        ));
        assert_eq!(
            context.error.as_deref(),
            Some("audio event params accepts up to 64 parameters")
        );
        let invalid_utf8 = [0xff_u8];
        let invalid_name = RveStr {
            ptr: invalid_utf8.as_ptr(),
            len: invalid_utf8.len(),
        };
        assert_eq!(
            set_param(host.ctx, 1, invalid_name, 0.5),
            RveStatus::Error as u32
        );
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                set_param(host.ctx, 1, RveStr::from_static("gain"), value),
                RveStatus::Error as u32
            );
            assert_eq!(
                set_source_param(host.ctx, speaker, RveStr::from_static("gain"), value),
                RveStatus::Error as u32
            );
            let params = [RveAudioEventParam {
                name: RveStr::from_static("gain"),
                value,
            }];
            let mut voice = 0;
            assert_eq!(
                play(
                    host.ctx,
                    path,
                    &play_params,
                    &playback,
                    params.as_ptr(),
                    params.len(),
                    &mut voice,
                ),
                RveStatus::Error as u32
            );
            assert!(!set_source_params(
                host.ctx,
                speaker,
                params.as_ptr(),
                params.len()
            ));
        }
        let duplicate_params = [
            RveAudioEventParam {
                name: RveStr::from_static("gain"),
                value: 0.25,
            },
            RveAudioEventParam {
                name: RveStr::from_static("gain"),
                value: 0.75,
            },
        ];
        assert!(!set_source_params(
            host.ctx,
            speaker,
            duplicate_params.as_ptr(),
            duplicate_params.len()
        ));
        assert_eq!(
            play(
                host.ctx,
                path,
                &play_params,
                &playback,
                std::ptr::null(),
                1,
                &mut 0,
            ),
            RveStatus::Error as u32
        );
        assert_eq!(
            push_mix(host.ctx, RveStr::from_static("../escape.rvemix"), &mut 0),
            RveStatus::Error as u32
        );
        assert_eq!(
            push_mix(
                host.ctx,
                RveStr::from_static("audio/theme.rvemix"),
                std::ptr::null_mut()
            ),
            RveStatus::Error as u32
        );
        assert_eq!(pop_mix(host.ctx, 0), RveStatus::Error as u32);
    }
    assert!(context.error.is_some());
}

#[test]
fn play_clip_ex_and_voice_position_refuse_contradictory_or_flat_voices() {
    let world = world(COMPONENT_SCENE);
    let crate_abi = abi_handle(&world, "crate");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let play = host.audio_play_clip_ex.unwrap();
    let set_position = host.audio_set_voice_position.unwrap();
    let path = RveStr::from_static("/audio/hum.wav");
    let base = RveAudioPlayExParams {
        group: RVE_AUDIO_GROUP_EFFECTS,
        volume: 1.0,
        spatial_blend: 1.0,
        min_distance: 1.0,
        max_distance: 30.0,
        ..Default::default()
    };
    let position = [1.0_f32, 0.0, 0.0];
    // SAFETY: params and output pointers are valid for each synchronous callback.
    unsafe {
        let mut voice = 0_u64;
        let both = RveAudioPlayExParams {
            has_position: true,
            position,
            follow: crate_abi,
            ..base
        };
        assert_eq!(
            play(host.ctx, path, &both, &mut voice),
            RveStatus::Error as u32
        );
        assert!(
            context
                .error
                .clone()
                .unwrap_or_default()
                .contains("нельзя задать одновременно")
        );
        assert_eq!(
            play(host.ctx, path, &base, std::ptr::null_mut()),
            RveStatus::Error as u32
        );

        assert_eq!(
            play(host.ctx, path, &base, &mut voice),
            RveStatus::Ok as u32
        );
        assert_eq!(
            set_position(host.ctx, voice, &position),
            RveStatus::Error as u32,
            "2D-голос не принимает позицию"
        );

        let spatial = RveAudioPlayExParams {
            has_position: true,
            position,
            ..base
        };
        let mut spatial_voice = 0_u64;
        assert_eq!(
            play(host.ctx, path, &spatial, &mut spatial_voice),
            RveStatus::Ok as u32
        );
        let nan = [f32::NAN, 0.0, 0.0];
        assert_eq!(
            set_position(host.ctx, spatial_voice, &nan),
            RveStatus::Error as u32
        );
        assert_eq!(
            set_position(host.ctx, spatial_voice, std::ptr::null()),
            RveStatus::Error as u32
        );
        assert_eq!(
            set_position(host.ctx, spatial_voice, &position),
            RveStatus::Ok as u32
        );
    }
}

#[test]
fn environment_null_pointers_are_refused() {
    let world = world(SKY_SCENE);
    let sky = abi_handle(&world, "sky");
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    // SAFETY: null pointers are passed on purpose; the host must refuse them without reading.
    unsafe {
        assert!(!(host.environment_get.unwrap())(
            host.ctx,
            sky,
            std::ptr::null_mut()
        ));
        assert!(!(host.environment_set.unwrap())(
            host.ctx,
            sky,
            std::ptr::null()
        ));
    }
}

#[test]
fn ui_language_callbacks_read_switch_and_reject_unknown_languages() {
    use engine_gui::strings::{Localization, StringTable};
    use rve_sdk::abi::{RVE_UI_OK, RVE_UI_REJECTED, RveValue};

    let world = world(SKY_SCENE);
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let read_language = |context: &mut AbiCallContext<'_>| {
        let host = context.host(ScriptTime::default());
        let mut out = RveValue::integer(0);
        // SAFETY: the output slot and context are valid for this synchronous callback.
        let found = unsafe { (host.ui_language.unwrap())(host.ctx, &mut out) };
        // SAFETY: the context owns the returned string until it is dropped.
        found.then(|| match unsafe { out.into_owned() } {
            Ok(rve_sdk::Value::String(language)) => language,
            other => panic!("{other:?}"),
        })
    };

    {
        let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
        assert_eq!(read_language(&mut context), None, "без таблиц строк");
        let host = context.host(ScriptTime::default());
        // SAFETY: the code string outlives the synchronous callback.
        let status =
            unsafe { (host.ui_set_language.unwrap())(host.ctx, RveStr::from_str_ref("en")) };
        assert_eq!(status, RVE_UI_REJECTED);
    }

    let table = |text: &str| StringTable::parse("strings.toml", text).unwrap();
    let localization = Localization::new(
        "en",
        std::collections::BTreeMap::from([
            ("en".to_owned(), table("a = \"A\"\n")),
            ("ru".to_owned(), table("a = \"А\"\n")),
        ]),
    )
    .unwrap();
    transaction
        .ui
        .borrow_mut()
        .system
        .set_localization(localization);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    assert_eq!(read_language(&mut context).as_deref(), Some("en"));
    let host = context.host(ScriptTime::default());
    // SAFETY: the code strings outlive the synchronous callbacks.
    unsafe {
        assert_eq!(
            (host.ui_set_language.unwrap())(host.ctx, RveStr::from_str_ref("ru")),
            RVE_UI_OK
        );
        assert_eq!(
            (host.ui_set_language.unwrap())(host.ctx, RveStr::from_str_ref("de")),
            RVE_UI_REJECTED
        );
    }
    assert_eq!(read_language(&mut context).as_deref(), Some("ru"));
}

#[test]
fn acoustic_callbacks_reject_unknown_codes_and_null_output_without_staging() {
    let world = world(SKY_SCENE);
    let sky = world.handle("sky").unwrap().to_abi().unwrap();
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let set_spatializer = host.audio_set_spatializer.unwrap();
    let get_spatializer = host.audio_get_spatializer.unwrap();
    let set_group = host.audio_set_acoustic_group.unwrap();
    let set_object_group = host.object_set_acoustic_group.unwrap();
    let name = RveStr::from_str_ref("lobby");
    // SAFETY: the name and output pointers are valid for each synchronous callback.
    unsafe {
        assert_eq!(set_spatializer(host.ctx, 7), RveStatus::Error as u32);
        assert_eq!(set_group(host.ctx, name, 9), RveStatus::Error as u32);
        assert_eq!(
            set_object_group(host.ctx, sky, name, rve_sdk::abi::RVE_ACOUSTIC_GROUP_AUTO),
            RveStatus::Error as u32,
            "a scene object is outside any prefab instance"
        );
        assert!(!get_spatializer(host.ctx, std::ptr::null_mut()));
        let mut code = u32::MAX;
        assert!(get_spatializer(host.ctx, &mut code));
        assert_eq!(code, rve_sdk::abi::RVE_SPATIALIZER_HRTF);
        assert_eq!(
            set_spatializer(host.ctx, rve_sdk::abi::RVE_SPATIALIZER_PANNING),
            RveStatus::Ok as u32
        );
        assert!(get_spatializer(host.ctx, &mut code));
        assert_eq!(code, rve_sdk::abi::RVE_SPATIALIZER_PANNING);
    }
    drop(context);
    let messages: Vec<_> = events
        .borrow()
        .iter()
        .map(|event| event.message.clone())
        .collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("unknown spatializer code 7")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("unknown acoustic group mode code 9")),
        "{messages:?}"
    );
}

#[test]
fn lua_and_abi_report_the_same_error_for_an_overlong_acoustic_group_name() {
    let name = "x".repeat(257);
    let mut lua_world = world(
        r#"
[[assets]]
path = "/long.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "script"
[[objects.lite_scripts]]
path = "/long.lua"
"#,
    );
    let sources = BTreeMap::from([(
        "long.lua".to_owned(),
        format!(
            "local Script = {{}}\nfunction Script:on_update()\n  rve.audio.set_acoustic_group(\"{name}\", \"off\")\nend\nreturn Script\n"
        ),
    )]);
    let mut lua_host = ScriptHost::load(&lua_world, "scene", &sources, None).unwrap();
    lua_host.update(&mut lua_world, 1.0 / 60.0, ScriptTime::default());
    let lua_error = lua_host
        .drain_events()
        .into_iter()
        .find(|event| event.level == ScriptEventLevel::Error)
        .map(|event| event.message)
        .expect("Lua should reject an overlong acoustic group name");

    let abi_world = world(SKY_SCENE);
    let events = EventQueue::default();
    let mut transaction = writable_transaction(&abi_world);
    let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene/camera/Probe");
    let host = context.host(ScriptTime::default());
    let set_group = host.audio_set_acoustic_group.unwrap();
    // SAFETY: the name points to valid UTF-8 for the duration of the synchronous callback.
    let status = unsafe {
        set_group(
            host.ctx,
            RveStr::from_str_ref(&name),
            rve_sdk::abi::RVE_ACOUSTIC_GROUP_OFF,
        )
    };
    assert_eq!(status, RveStatus::Error as u32);
    drop(context);
    let abi_error = events
        .borrow()
        .iter()
        .find(|event| event.message.contains("acoustic group name"))
        .map(|event| event.message.clone())
        .expect("ABI should reject an overlong acoustic group name");

    let expected = "acoustic group name exceeds 256 UTF-8 bytes";
    assert!(lua_error.contains(expected), "{lua_error}");
    assert!(abi_error.contains(expected), "{abi_error}");
}
