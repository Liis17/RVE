//! Связка сцены и звуковой подсистемы: источники объектов, запросы скриптов, позиции и слушатель.
//!
//! Используется и runtime, и редактором в Play-режиме. Мир передаётся по ссылке в каждый вызов;
//! после его замены вызовите [`AudioBridge::scene_replaced`] до следующей синхронизации позиций.

use crate::zones::{ZoneRng, closest_point_world as zone_closest_point_world, sample_point};
use crate::{
    AcousticBakeProbeVolume, AcousticShapeInstance, AudioError, AudioEvent, AudioHandle, Distances,
    MixId as AudioMixId, PlayRequest, Rolloff,
};
use engine_resources::{ResourceErrorKind, ResourceHandle};
use engine_scene::world::ObjectHandle;
use engine_scene::{
    AudioGroup, AudioRequest, AudioRolloff, AudioSourceComponent, AudioZoneComponent, ClipParams,
    MixSnapshot, PrefabTemplate, SOUND_EVENT_EXTENSION, SoundEvent, SoundEventCatalog, VoiceId,
    World, acoustic_probes_problem, acoustic_shape_problem,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Расстояния клипов скриптов, запущенных с позицией.
pub const SCRIPT_DISTANCES: Distances = Distances {
    min: 1.0,
    max: 30.0,
};

const MAX_ZONE_ARRIVALS_PER_SYNC: usize = 256;
const MAX_ZONE_VOICES_PER_SYNC: usize = 512;
const MAX_ZONE_CATCH_UP_SECONDS: f64 = 1.0;
const ZONE_EXIT_HYSTERESIS: f32 = 0.5;
const ZONE_LOOP_RETRY_DELAY: Duration = Duration::from_secs(1);

struct ZoneState {
    component: AudioZoneComponent,
    loop_voice: Option<VoiceId>,
    loop_path: Option<String>,
    loop_failed: bool,
    loop_retry_at: Duration,
    loop_no_voice_warned: bool,
    next_rule_events: Vec<Option<f64>>,
    was_active: bool,
}

impl ZoneState {
    fn new(component: &AudioZoneComponent) -> Self {
        Self {
            component: component.clone(),
            loop_voice: None,
            loop_path: None,
            loop_failed: false,
            loop_retry_at: Duration::ZERO,
            loop_no_voice_warned: false,
            next_rule_events: vec![None; component.rules.len()],
            was_active: false,
        }
    }
}

pub struct AudioBridge {
    handle: AudioHandle,
    /// `[[assets]]` сцены; клип вне набора проигрывается, но получает предупреждение.
    declared: HashSet<String>,
    sound_events: SoundEventCatalog,
    /// Текущий голос каждого источника.
    sources: HashMap<ObjectHandle, VoiceId>,
    /// Громкость, заданная `set_sound_volume`; применяется к текущему и следующим запускам.
    volumes: HashMap<ObjectHandle, f32>,
    /// Позиции излучателей, переданные звуковому потоку в последнем `sync_positions`.
    emitters: HashMap<ObjectHandle, [f32; 3]>,
    /// Команды, которые очередь звука отклонила за текущий вызов; сворачиваются в одно предупреждение.
    rejected: Vec<String>,
    /// Пути вне `[[assets]]`, о которых уже предупреждали: предупреждение один раз на путь.
    undeclared_warned: HashSet<String>,
    /// Голоса скриптов, излучатель которых ведёт объект сцены (`follow`).
    followers: HashMap<VoiceId, ObjectHandle>,
    /// Текущий loop и расписание событий каждой активной звуковой зоны.
    zones: HashMap<ObjectHandle, ZoneState>,
    zone_rng: ZoneRng,
    zone_clock_origin: Instant,
    zone_time: Duration,
    /// Сопоставление id скриптов с id, выделенными звуковым потоком.
    mixes: HashMap<u64, AudioMixId>,
    /// Предупреждения для владельца моста (редактор показывает их в журнале). Копятся до
    /// `WARNING_LIMIT`, сверх лимита отбрасываются.
    warnings: Vec<String>,
    /// Acoustic shapes last sent to the audio thread; a new snapshot is sent only on change.
    acoustic_shapes: Vec<AcousticShapeInstance>,
    acoustic_probes: Vec<AcousticBakeProbeVolume>,
    acoustic_geometry_sent: bool,
    resources: Option<ResourceHandle>,
}

/// Сколько предупреждений моста хранится до того, как их заберёт владелец.
const WARNING_LIMIT: usize = 32;

fn read_baked_resource(resources: &ResourceHandle, path: &str) -> Result<Option<Vec<u8>>, String> {
    let stat = match resources
        .stat(path)
        .map_err(|error| error.to_string())?
        .wait()
    {
        Ok(stat) => stat,
        Err(error) if error.kind() == ResourceErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let bytes = read_bounded_resource(stat.size, crate::acoustic_bake::MAX_FILE_BYTES, |range| {
        resources
            .read_range(path, range)
            .map_err(|error| error.to_string())?
            .wait()
            .map_err(|error| error.to_string())
    })?;
    Ok(Some(bytes))
}

fn read_bounded_resource(
    size: u64,
    max_bytes: usize,
    read_range: impl FnOnce(Range<u64>) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let max_bytes = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let bytes = read_range(0..size.min(max_bytes.saturating_add(1)))?;
    if size > max_bytes || bytes.len() as u64 > max_bytes {
        return Err(".rveacoustics exceeds the supported file size".to_owned());
    }
    Ok(bytes)
}

impl AudioBridge {
    pub fn new(handle: AudioHandle) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        Self::new_with_seed(handle, seed)
    }

    /// Creates a bridge with a reproducible seed for zone event timing and positions.
    pub fn new_with_seed(handle: AudioHandle, seed: u64) -> Self {
        Self {
            handle,
            declared: HashSet::new(),
            sound_events: SoundEventCatalog::default(),
            sources: HashMap::new(),
            volumes: HashMap::new(),
            emitters: HashMap::new(),
            rejected: Vec::new(),
            undeclared_warned: HashSet::new(),
            followers: HashMap::new(),
            zones: HashMap::new(),
            zone_rng: ZoneRng::new(seed),
            zone_clock_origin: Instant::now(),
            zone_time: Duration::ZERO,
            mixes: HashMap::new(),
            warnings: Vec::new(),
            acoustic_shapes: Vec::new(),
            acoustic_probes: Vec::new(),
            acoustic_geometry_sent: false,
            resources: None,
        }
    }

    /// Reads scene sidecars through the project's resource source, including RVEPAK releases.
    pub fn with_resources(mut self, resources: ResourceHandle) -> Self {
        self.resources = Some(resources);
        self
    }

    /// Запоминает `[[assets]]`, предзагружает клипы источников и запускает `play_on_start`.
    /// Позиции берутся из мировых матриц: вызывающий пересчитывает их до `start`.
    pub fn start(&mut self, world: &World, sound_events: &SoundEventCatalog) {
        self.handle.acoustic_world_replaced();
        self.reset_acoustic_world(world);
        self.sound_events = sound_events.clone();
        self.declared = world
            .asset_paths()
            .iter()
            .map(|path| path.as_str().to_owned())
            .collect();
        self.preload_clips(world);
        let starts: Vec<AudioRequest> = world
            .objects()
            .iter()
            .filter(|object| {
                object
                    .audio_source
                    .as_ref()
                    .is_some_and(|audio| audio.play_on_start)
                    && world.active_in_hierarchy(object.handle) == Some(true)
            })
            .map(|object| AudioRequest::PlaySource {
                object: object.handle,
                voice: VoiceId::allocate(),
            })
            .collect();
        self.apply(starts, world);
    }

    /// Дополняет объявленные ассеты и предзагрузку клипами мира после замены сцены. Источники
    /// сохраняемых объектов продолжают играть; запуск `play_on_start` добавленных объектов
    /// делает вызывающий код через [`Self::apply`].
    pub fn scene_replaced(&mut self, world: &World, sound_events: &SoundEventCatalog) {
        // Handles of the new world may repeat handles of the old one with other objects.
        self.handle.acoustic_world_replaced();
        self.reset_acoustic_world(world);
        self.sound_events.extend(sound_events);
        self.declared.extend(
            world
                .asset_paths()
                .iter()
                .map(|path| path.as_str().to_owned()),
        );
        self.preload_clips(world);
        for state in self.zones.values_mut() {
            state.next_rule_events.fill(None);
        }
        self.sync_zones(world, listener_position(world), self.zone_time);
    }

    /// Registers and preloads sounds owned by a heavy prefab before its objects can spawn.
    pub fn register_prefab_sounds(
        &mut self,
        template: &PrefabTemplate,
        sound_events: &SoundEventCatalog,
    ) {
        self.sound_events.extend(sound_events);
        self.declared.extend(
            template
                .assets()
                .iter()
                .map(|asset| asset.path.as_str().to_owned()),
        );
        let clips = prefab_clip_paths(template, &self.sound_events);
        if !clips.is_empty()
            && let Err(error) = self.handle.preload(clips)
        {
            log::warn!("предзагрузка звука тяжёлого префаба: {error}");
        }
    }

    fn preload_clips(&self, world: &World) {
        let mut clips: Vec<String> = world
            .objects()
            .iter()
            .filter_map(|object| object.audio_source.as_ref())
            // Стрим-клипы не попадают в кеш: их предзагрузка держала бы весь клип в памяти.
            .filter(|audio| !audio.stream)
            .filter(|audio| !is_sound_event_path(audio.clip.as_str()))
            .map(|audio| audio.clip.as_str().to_owned())
            .collect();
        clips.extend(
            self.sound_events
                .iter()
                .filter(|(_, event)| !event.stream)
                .flat_map(|(_, event)| {
                    event
                        .clip_paths()
                        .into_iter()
                        .map(|path| path.as_str().to_owned())
                }),
        );
        clips.extend(
            world
                .objects()
                .iter()
                .filter_map(|object| object.audio_zone.as_ref()?.loop_clip.as_ref())
                .filter(|path| !is_sound_event_path(path.as_str()))
                .map(|path| path.as_str().to_owned()),
        );
        clips.sort();
        clips.dedup();
        if let Err(error) = self.handle.preload(clips) {
            log::warn!("предзагрузка звука: {error}");
        }
    }

    /// Применяет запросы скриптов за кадр.
    pub fn apply(&mut self, requests: impl IntoIterator<Item = AudioRequest>, world: &World) {
        self.poll_events();
        for request in requests {
            match request {
                AudioRequest::PlaySource { object, voice } => {
                    self.play_source(object, voice, world)
                }
                AudioRequest::StopSource { object, fade } => {
                    if let Some(&voice) = self.sources.get(&object)
                        && self.stop_voice_fade(voice, fade, "остановка источника")
                    {
                        self.sources.remove(&object);
                    }
                }
                AudioRequest::SetSourceVolume { object, volume } => {
                    self.volumes.insert(object, volume);
                    if let Some(&voice) = self.sources.get(&object) {
                        let result = self.handle.set_voice_volume(voice, volume);
                        self.note(result, "громкость источника");
                    }
                }
                AudioRequest::SetSourceParam {
                    object,
                    name,
                    value,
                } => {
                    if let Some(&voice) = self.sources.get(&object) {
                        let result = self.handle.set_param(voice, name, value);
                        self.note(result, "параметр события источника");
                    }
                }
                AudioRequest::PlayClip {
                    voice,
                    path,
                    params,
                    event_params,
                } => {
                    if !self.declared.contains(path.as_str())
                        && self.undeclared_warned.insert(path.as_str().to_owned())
                    {
                        log::warn!(
                            "клип /{} не объявлен в [[assets]]: в release он не будет упакован",
                            path.as_str()
                        );
                    }
                    self.play_clip(voice, path.as_str(), params, event_params, world);
                }
                AudioRequest::StopVoice { voice, fade } => {
                    self.followers.remove(&voice);
                    self.stop_voice_fade(voice, fade, "остановка голоса");
                }
                AudioRequest::SetVoicePosition { voice, position } => {
                    // Явная позиция отменяет слежение за объектом.
                    self.followers.remove(&voice);
                    self.handle.set_emitter(voice, position);
                }
                AudioRequest::SetParam { voice, name, value } => {
                    let result = self.handle.set_param(voice, name, value);
                    self.note(result, "параметр звукового события");
                }
                AudioRequest::PushMix { id, path } => match self.handle.push_mix(path.as_str()) {
                    Ok(mix) => {
                        self.mixes.insert(id, mix);
                    }
                    Err(error) => self.note(Err(error), "подключение микс-снапшота"),
                },
                AudioRequest::PopMix { id } => {
                    if let Some(mix) = self.mixes.remove(&id) {
                        let result = self.handle.pop_mix(mix);
                        self.note(result, "отключение микс-снапшота");
                    }
                }
                AudioRequest::SetGroupVolume { group, volume } => {
                    let result = self.handle.set_group_volume(group, volume);
                    self.note(result, "громкость группы");
                }
                AudioRequest::SetGroupEffects { group, effects } => {
                    let result = self.handle.set_group_effects(group, effects);
                    self.note(result, "эффекты группы");
                }
                AudioRequest::SetSpatializer { spatializer } => {
                    let spatializer = match spatializer {
                        engine_scene::AudioSpatializer::Hrtf => crate::Spatializer::Hrtf,
                        engine_scene::AudioSpatializer::Panning => crate::Spatializer::Panning,
                    };
                    let result = self.handle.set_spatializer(spatializer);
                    self.note(result, "режим пространственного звука");
                }
                AudioRequest::SetAcousticGroup {
                    instance,
                    name,
                    mode,
                } => {
                    let mode = match mode {
                        engine_scene::AcousticGroupMode::Auto => crate::AcousticGroupMode::Auto,
                        engine_scene::AcousticGroupMode::Detail => crate::AcousticGroupMode::Detail,
                        engine_scene::AcousticGroupMode::Proxy => crate::AcousticGroupMode::Proxy,
                        engine_scene::AcousticGroupMode::Off => crate::AcousticGroupMode::Off,
                    };
                    let instance = instance
                        .and_then(|handle| world.object(handle))
                        .map(|object| object.id.clone());
                    self.handle.set_acoustic_group(instance, &name, mode);
                }
            }
        }
        self.flush_rejected();
    }

    /// Запускает клип скрипта. Без позиции и `follow` клип 2D; с ними он пространственный, если
    /// `spatial_blend` больше нуля. Клип на неактивном или удалённом `follow` не запускается.
    fn play_clip(
        &mut self,
        voice: VoiceId,
        path: &str,
        params: ClipParams,
        event_params: std::collections::BTreeMap<String, f32>,
        world: &World,
    ) {
        let follow_position = match params.follow {
            Some(object) => {
                if !world.is_alive(object) || world.active_in_hierarchy(object) != Some(true) {
                    return;
                }
                world_position(world, object)
            }
            None => None,
        };
        let position = params.position.or(follow_position);
        if is_sound_event_path(path) {
            let event = self.sound_events.get_shared(path);
            let (mix_snapshot, mix_error) = self.resolved_mix(event.as_deref());
            let spatial = event.as_ref().map_or(params.spatial_blend > 0.0, |event| {
                event.spatial_blend > 0.0
            });
            let position = spatial.then_some(position).flatten();
            let result = self.handle.play_event_with_mix(
                voice,
                path,
                event,
                params.volume,
                params.fade_in,
                event_params,
                position,
                mix_snapshot,
                mix_error,
            );
            if result.is_ok()
                && let Some(object) = params.follow
            {
                self.followers.insert(voice, object);
            }
            self.note(result, &format!("воспроизведение события /{path}"));
            return;
        }
        let spatial = (position.is_some() && params.spatial_blend > 0.0).then_some(Distances {
            min: params.min_distance,
            max: params.max_distance,
        });
        let request = PlayRequest {
            group: params.group,
            volume: params.volume,
            looping: params.looping,
            spatial,
            spatial_blend: params.spatial_blend,
            reverb_send: if spatial.is_some() { 1.0 } else { 0.0 },
            rolloff: Rolloff::Inverse,
            pitch: 1.0,
            force_mono: params.force_mono,
            fade_in: params.fade_in,
            stream: params.stream,
        };
        let result = match position {
            Some(position) => self.handle.play_at(voice, path, request, position),
            None => self.handle.play(voice, path, request),
        };
        if result.is_ok()
            && let Some(object) = params.follow
        {
            self.followers.insert(voice, object);
        }
        self.note(result, &format!("воспроизведение /{path}"));
    }

    fn play_source(&mut self, object: ObjectHandle, voice: VoiceId, world: &World) {
        let Some(audio) = world.audio_source(object) else {
            log::warn!("объект без audio_source не может воспроизвести звук");
            return;
        };
        // Неактивный объект молчит: его источник остановлен и не запускается заново.
        if world.active_in_hierarchy(object) != Some(true) {
            return;
        }
        let sound_event = is_sound_event_path(audio.clip.as_str());
        let event = self.sound_events.get_shared(audio.clip.as_str());
        let (mix_snapshot, mix_error) = self.resolved_mix(event.as_deref());
        let looping = event.as_ref().map_or(audio.looping, |event| event.looping);
        if let Some(&current) = self.sources.get(&object) {
            if looping {
                return;
            }
            // Старый голос остаётся в таблице, пока не остановлен: иначе два голоса звучали бы разом.
            if !self.stop_voice(current, "перезапуск источника") {
                return;
            }
            self.sources.remove(&object);
        }
        let volume = self.volumes.get(&object).copied().unwrap_or(audio.volume);
        let position = if sound_event {
            let spatial = event
                .as_ref()
                .map_or(audio.spatial_blend > 0.0, |event| event.spatial_blend > 0.0);
            spatial.then(|| world_position(world, object)).flatten()
        } else {
            source_position(world, object, audio)
        };
        let result = if sound_event {
            self.handle.play_event_with_mix(
                voice,
                audio.clip.as_str(),
                event,
                volume,
                audio.fade_in,
                audio.params.clone(),
                position,
                mix_snapshot,
                mix_error,
            )
        } else {
            let request = source_request(audio, volume);
            match position {
                Some(position) => {
                    self.handle
                        .play_at(voice, audio.clip.as_str(), request, position)
                }
                None => self.handle.play(voice, audio.clip.as_str(), request),
            }
        };
        if result.is_ok() {
            self.sources.insert(object, voice);
        }
        self.note(
            result,
            &format!("воспроизведение источника {}", audio.clip.as_str()),
        );
    }

    /// Останавливает голос. При отказе очереди голос остаётся в таблице и помечается отказом.
    fn stop_voice(&mut self, voice: VoiceId, action: &str) -> bool {
        self.stop_voice_fade(voice, 0.0, action)
    }

    /// Как [`Self::stop_voice`], но с затуханием `fade` секунд; `0` — стандартная остановка.
    fn stop_voice_fade(&mut self, voice: VoiceId, fade: f32, action: &str) -> bool {
        let result = if fade > 0.0 {
            self.handle.stop_fade(voice, fade)
        } else {
            self.handle.stop(voice)
        };
        let stopped = result.is_ok();
        self.note(result, action);
        stopped
    }

    /// Запоминает отказ очереди; предупреждение выводится одно на вызов `apply`/`sync_positions`.
    fn note(&mut self, result: Result<(), AudioError>, action: &str) {
        if let Err(error) = result {
            self.rejected.push(format!("{action}: {error}"));
        }
    }

    fn flush_rejected(&mut self) {
        let Some(first) = self.rejected.first() else {
            return;
        };
        let message = format!(
            "звуковых команд отклонено: {}; первая: {first}",
            self.rejected.len()
        );
        log::warn!("{message}");
        self.keep_warning(message);
        self.rejected.clear();
    }

    fn keep_warning(&mut self, message: String) {
        if self.warnings.len() < WARNING_LIMIT {
            self.warnings.push(message);
        }
    }

    /// Забирает предупреждения, накопившиеся с прошлого вызова: отказы очереди и ошибки звука
    /// (клип не прочитан, устройство не открылось).
    pub fn take_warnings(&mut self) -> Vec<String> {
        self.poll_events();
        std::mem::take(&mut self.warnings)
    }

    /// Пишет позиции излучателей и слушателя по мировым матрицам. Исчезнувший объект останавливается.
    /// Вызывать после пересчёта мировых матриц.
    pub fn sync_positions(&mut self, world: &World) {
        self.sync_positions_at(world, self.zone_clock_origin.elapsed());
    }

    /// Synchronizes voices using an injected elapsed clock, useful for simulation-time playback.
    pub fn sync_positions_at(&mut self, world: &World, elapsed: Duration) {
        self.poll_events();
        let camera = world.world_matrix(world.active_camera());
        let listener = camera.and_then(|camera| {
            let position = camera.w_axis.truncate();
            position.is_finite().then(|| position.to_array())
        });
        if let Some(camera) = camera {
            let position = camera.w_axis.truncate();
            let right = camera.x_axis.truncate().normalize_or_zero();
            // Камера смотрит вдоль -Z своей системы координат.
            let forward = -camera.z_axis.truncate().normalize_or_zero();
            if position.is_finite()
                && right.is_finite()
                && right.length_squared() > 0.0
                && forward.length_squared() > 0.0
            {
                self.handle
                    .set_listener(position.to_array(), right.to_array(), forward.to_array());
            }
        }

        let mut lost = Vec::new();
        for (&voice, &object) in &self.followers {
            let alive = world.is_alive(object) && world.active_in_hierarchy(object) == Some(true);
            match world_position(world, object) {
                Some(position) if alive => self.handle.set_emitter(voice, position),
                _ => lost.push(voice),
            }
        }
        for voice in lost {
            self.followers.remove(&voice);
            self.stop_voice(voice, "остановка слежения за объектом");
        }

        let mut stale = Vec::new();
        for (&object, &voice) in &self.sources {
            let Some(audio) = world.audio_source(object) else {
                stale.push(object);
                continue;
            };
            let spatial = if is_sound_event_path(audio.clip.as_str()) {
                self.sound_events
                    .get(audio.clip.as_str())
                    .map_or(audio.spatial_blend > 0.0, |event| event.spatial_blend > 0.0)
            } else {
                audio.spatial_blend > 0.0
            };
            if !spatial {
                continue;
            }
            match world.world_matrix(object) {
                Some(matrix) => {
                    let position = matrix.w_axis.truncate();
                    if position.is_finite() {
                        self.handle.set_emitter(voice, position.to_array());
                        self.emitters.insert(object, position.to_array());
                    }
                }
                None => stale.push(object),
            }
        }
        for object in stale {
            self.emitters.remove(&object);
            if let Some(&voice) = self.sources.get(&object)
                && self.stop_voice(voice, "остановка исчезнувшего источника")
            {
                self.sources.remove(&object);
            }
        }
        self.sync_zones(world, listener, elapsed);
        self.sync_acoustic_shapes(world);
        self.flush_rejected();
    }

    /// Sends the active objects' acoustic shapes with world transforms when anything changed:
    /// spawned, removed, (de)activated, moved or edited shapes.
    /// Without a running `rve-acoustics` thread nothing is built. An unchanged world is
    /// compared in place, without cloning shapes.
    fn sync_acoustic_shapes(&mut self, world: &World) {
        if !self.handle.acoustics_running() {
            return;
        }
        let mut shapes = Vec::new();
        let mut probes = Vec::new();
        for object in world.objects() {
            if world.active_in_hierarchy(object.handle) != Some(true) {
                continue;
            }
            if let Some(shape) = &object.acoustic_shape
                && acoustic_shape_problem(shape).is_none()
                && let Some(matrix) = world.world_matrix(object.handle)
            {
                let transform = matrix.to_cols_array();
                if transform.iter().all(|value| value.is_finite()) {
                    shapes.push(AcousticShapeInstance {
                        object: object.handle,
                        instance: world
                            .nearest_prefab_instance(object.handle)
                            .and_then(|instance| world.object(instance))
                            .map(|instance| instance.id.clone()),
                        shape: shape.clone(),
                        transform,
                    });
                }
            }
            if let Some(component) = object.acoustic_probes
                && acoustic_probes_problem(&component).is_none()
                && let Some(matrix) = world.world_matrix(object.handle)
            {
                let transform = matrix.to_cols_array();
                if transform.iter().all(|value| value.is_finite()) {
                    probes.push(AcousticBakeProbeVolume {
                        object: object.handle,
                        component,
                        transform,
                    });
                }
            }
        }
        if self.acoustic_geometry_sent
            && shapes == self.acoustic_shapes
            && probes == self.acoustic_probes
        {
            return;
        }
        self.handle
            .set_acoustic_geometry(shapes.clone(), probes.clone());
        self.acoustic_shapes = shapes;
        self.acoustic_probes = probes;
        self.acoustic_geometry_sent = true;
    }

    fn reset_acoustic_world(&mut self, world: &World) {
        self.acoustic_shapes.clear();
        self.acoustic_probes.clear();
        self.acoustic_geometry_sent = false;
        let bytes = match (
            self.resources.as_ref(),
            crate::acoustic_bake::acoustic_bake_sidecar_path(Path::new(world.source_label())),
        ) {
            (Some(resources), Some(path)) => {
                let path = format!(
                    "/{}",
                    path.to_string_lossy()
                        .replace('\\', "/")
                        .trim_start_matches('/')
                );
                match read_baked_resource(resources, &path) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let message =
                            format!("failed to read {path}: {error}; using real-time reverb");
                        log::warn!("запечённая акустика недоступна: {message}");
                        self.keep_warning(message);
                        None
                    }
                }
            }
            _ => None,
        };
        self.handle.set_acoustic_baked_data(bytes);
    }

    fn sync_zones(&mut self, world: &World, listener: Option<[f32; 3]>, elapsed: Duration) {
        self.zone_time = self.zone_time.max(elapsed);
        let now = self.zone_time.as_secs_f64();
        let mut seen = HashSet::new();
        let mut stop = Vec::new();
        let mut move_emitters = Vec::new();
        let mut start = Vec::new();
        let mut scatter = Vec::new();
        let mut arrival_budget = MAX_ZONE_ARRIVALS_PER_SYNC;
        let mut voice_budget = MAX_ZONE_VOICES_PER_SYNC;

        for object in world.objects() {
            let Some(component) = object.audio_zone.as_ref() else {
                continue;
            };
            seen.insert(object.handle);
            let state = self
                .zones
                .entry(object.handle)
                .or_insert_with(|| ZoneState::new(component));
            if state.component != *component {
                let loop_voice = state.loop_voice;
                let loop_path = state.loop_path.clone();
                let was_active = state.was_active;
                *state = ZoneState::new(component);
                state.loop_voice = loop_voice;
                state.loop_path = loop_path;
                state.was_active = was_active;
            }

            let transform = world.world_matrix(object.handle).map(|matrix| {
                (
                    [
                        matrix.x_axis.truncate().to_array(),
                        matrix.y_axis.truncate().to_array(),
                        matrix.z_axis.truncate().to_array(),
                    ],
                    matrix.w_axis.truncate().to_array(),
                )
            });
            let location = if world.active_in_hierarchy(object.handle) == Some(true) {
                listener
                    .zip(transform)
                    .and_then(|(listener, transform)| zone_location(transform, listener, component))
            } else {
                None
            };
            let exit_margin = if state.was_active {
                component.margin + ZONE_EXIT_HYSTERESIS
            } else {
                component.margin
            };
            let zone_active = location.is_some_and(|(_, distance)| distance <= exit_margin);
            if zone_active {
                let (emitter, _) = location.expect("active zone has a location");
                let transform = transform.expect("active zone has a world matrix");
                if !state.was_active {
                    state.next_rule_events.fill(None);
                    state.loop_failed = false;
                    state.loop_retry_at = Duration::ZERO;
                    state.loop_no_voice_warned = false;
                }
                match (state.loop_voice, component.loop_clip.as_ref()) {
                    (Some(voice), Some(path))
                        if state.loop_path.as_deref() == Some(path.as_str()) =>
                    {
                        move_emitters.push((voice, emitter));
                    }
                    (Some(voice), _) => stop.push((object.handle, voice)),
                    (None, Some(path))
                        if !state.loop_failed && self.zone_time >= state.loop_retry_at =>
                    {
                        start.push((object.handle, path.as_str().to_owned(), emitter));
                    }
                    (None, None) => {}
                    (None, Some(_)) => {}
                }
                state.was_active = true;

                for (index, rule) in component.rules.iter().enumerate() {
                    if rule.per_minute == 0.0 || rule.burst == 0 {
                        state.next_rule_events[index] = None;
                        continue;
                    }
                    if state.next_rule_events[index].is_none() {
                        state.next_rule_events[index] =
                            Some(now + self.zone_rng.exponential_delay(rule.per_minute));
                    }
                    if state.next_rule_events[index]
                        .is_some_and(|next| now - next > MAX_ZONE_CATCH_UP_SECONDS)
                    {
                        state.next_rule_events[index] =
                            Some(now + self.zone_rng.exponential_delay(rule.per_minute));
                    }
                    while state.next_rule_events[index].is_some_and(|next| next <= now)
                        && arrival_budget > 0
                    {
                        let next = state.next_rule_events[index].unwrap();
                        arrival_budget -= 1;
                        for _ in 0..rule.burst {
                            if voice_budget == 0 {
                                break;
                            }
                            let mut point = sample_point(&component.shape, &mut self.zone_rng);
                            point[1] += rule.height;
                            let position = local_to_world(transform, point);
                            if finite_point(position) {
                                scatter.push((rule.event.as_str().to_owned(), position));
                                voice_budget -= 1;
                            }
                        }
                        state.next_rule_events[index] =
                            Some(next + self.zone_rng.exponential_delay(rule.per_minute));
                    }
                    if arrival_budget == 0
                        && state.next_rule_events[index].is_some_and(|next| next <= now)
                    {
                        state.next_rule_events[index] =
                            Some(now + self.zone_rng.exponential_delay(rule.per_minute));
                    }
                }
            } else {
                state.was_active = false;
                state.next_rule_events.fill(None);
                state.loop_failed = false;
                state.loop_retry_at = Duration::ZERO;
                state.loop_no_voice_warned = false;
                if let Some(voice) = state.loop_voice {
                    stop.push((object.handle, voice));
                }
            }
        }

        let stale = self
            .zones
            .keys()
            .filter(|object| !seen.contains(object))
            .copied()
            .collect::<Vec<_>>();
        for object in &stale {
            if let Some(voice) = self.zones.get(object).and_then(|state| state.loop_voice) {
                stop.push((*object, voice));
            } else {
                self.zones.remove(object);
            }
        }

        for (voice, position) in move_emitters {
            self.handle.set_emitter(voice, position);
        }
        for (object, voice) in stop {
            if self.stop_voice(voice, "остановка звуковой зоны") {
                if let Some(state) = self.zones.get_mut(&object)
                    && state.loop_voice == Some(voice)
                {
                    state.loop_voice = None;
                    state.loop_path = None;
                }
                if stale.contains(&object) {
                    self.zones.remove(&object);
                }
            }
        }
        for (object, path, position) in start {
            let voice = VoiceId::allocate();
            match self.play_zone_path(voice, &path, position, true) {
                Ok(()) => {
                    if let Some(state) = self.zones.get_mut(&object) {
                        state.loop_voice = Some(voice);
                        state.loop_path = Some(path);
                        state.loop_retry_at = Duration::ZERO;
                    }
                }
                Err(AudioError::NoFreeVoice) => {
                    let warn = if let Some(state) = self.zones.get_mut(&object) {
                        state.loop_retry_at = self.zone_time.saturating_add(ZONE_LOOP_RETRY_DELAY);
                        if !state.loop_no_voice_warned {
                            state.loop_no_voice_warned = true;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if warn {
                        self.note(Err(AudioError::NoFreeVoice), "запуск audio_zone.loop");
                    }
                }
                Err(error) => self.note(Err(error), "запуск audio_zone.loop"),
            }
        }
        for (path, position) in scatter {
            let result = self.play_zone_path(VoiceId::allocate(), &path, position, false);
            self.note(result, "рассыпание звуковой зоны");
        }
    }

    fn play_zone_path(
        &mut self,
        voice: VoiceId,
        path: &str,
        position: [f32; 3],
        looping: bool,
    ) -> Result<(), AudioError> {
        if is_sound_event_path(path) {
            let event = self.sound_events.get_shared(path).map(|event| {
                let mut event = (*event).clone();
                event.looping = looping;
                event.spatial_blend = 1.0;
                if event.reverb_send.is_none() {
                    event.reverb_send = Some(1.0);
                }
                Arc::new(event)
            });
            let (mix_snapshot, mix_error) = self.resolved_mix(event.as_deref());
            self.handle.play_event_with_mix(
                voice,
                path,
                event,
                1.0,
                0.0,
                std::collections::BTreeMap::new(),
                Some(position),
                mix_snapshot,
                mix_error,
            )
        } else {
            self.handle.play_at(
                voice,
                path,
                PlayRequest {
                    group: AudioGroup::Ambient,
                    volume: 1.0,
                    looping,
                    spatial: Some(SCRIPT_DISTANCES),
                    spatial_blend: 1.0,
                    reverb_send: 1.0,
                    rolloff: Rolloff::Inverse,
                    pitch: 1.0,
                    force_mono: false,
                    fade_in: 0.0,
                    stream: false,
                },
                position,
            )
        }
    }

    /// Последняя позиция излучателя, переданная звуковому потоку. Нужна отладке и тестам Play,
    /// которые не должны зависеть от момента обработки команд потоком.
    pub fn emitter_of(&self, object: ObjectHandle) -> Option<[f32; 3]> {
        self.emitters.get(&object).copied()
    }

    fn poll_events(&mut self) {
        for event in self.handle.poll_events() {
            match event {
                AudioEvent::VoiceEnded(voice) => {
                    self.sources.retain(|_, current| *current != voice);
                    self.followers.remove(&voice);
                    for state in self.zones.values_mut() {
                        if state.loop_voice == Some(voice) {
                            state.loop_voice = None;
                            state.loop_path = None;
                            state.loop_failed = true;
                        }
                    }
                }
                // Поток звука уже записал ошибку в лог; здесь её только сохраняем для владельца.
                AudioEvent::Failed(message) => self.keep_warning(message),
            }
        }
    }

    fn resolved_mix(
        &self,
        event: Option<&SoundEvent>,
    ) -> (Option<Arc<MixSnapshot>>, Option<String>) {
        let Some(path) = event.and_then(|event| event.mix.as_ref()) else {
            return (None, None);
        };
        (
            self.sound_events.get_mix_shared(path.as_str()),
            self.sound_events
                .mix_failure(path.as_str())
                .map(str::to_owned),
        )
    }
}

impl Drop for AudioBridge {
    fn drop(&mut self) {
        if self.acoustic_geometry_sent {
            self.handle.set_acoustic_geometry(Vec::new(), Vec::new());
        }
        if let Err(error) = self.handle.clear_bridge_mixes() {
            log::warn!("сброс микс-снапшотов AudioBridge: {error}");
        }
    }
}

/// Позиция пространственного источника по последним мировым матрицам; `None` для неспециальных
/// источников и для матриц, которые не удалось прочитать.
fn source_position(
    world: &World,
    object: ObjectHandle,
    audio: &AudioSourceComponent,
) -> Option<[f32; 3]> {
    if audio.spatial_blend <= 0.0 {
        return None;
    }
    world_position(world, object)
}

fn prefab_clip_paths(template: &PrefabTemplate, sound_events: &SoundEventCatalog) -> Vec<String> {
    let mut clips = template
        .objects()
        .iter()
        .flat_map(|object| {
            let mut paths = Vec::new();
            if let Some(source) = object.audio_source.as_ref()
                && !source.stream
            {
                append_prefab_audio_path(&mut paths, source.clip.as_str(), sound_events);
            }
            if let Some(zone) = object.audio_zone.as_ref() {
                for path in zone
                    .loop_clip
                    .iter()
                    .chain(zone.rules.iter().map(|rule| &rule.event))
                {
                    append_prefab_audio_path(&mut paths, path.as_str(), sound_events);
                }
            }
            paths
        })
        .collect::<Vec<_>>();
    clips.sort();
    clips.dedup();
    clips
}

fn append_prefab_audio_path(clips: &mut Vec<String>, path: &str, sound_events: &SoundEventCatalog) {
    if is_sound_event_path(path) {
        if let Some(event) = sound_events.get(path).filter(|event| !event.stream) {
            clips.extend(
                event
                    .clip_paths()
                    .into_iter()
                    .map(|clip| clip.as_str().to_owned()),
            );
        }
    } else {
        clips.push(path.trim_start_matches('/').to_owned());
    }
}

fn is_sound_event_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(SOUND_EVENT_EXTENSION))
}

/// Позиция объекта по последней мировой матрице; `None`, если матрицы нет или она не конечна.
fn world_position(world: &World, object: ObjectHandle) -> Option<[f32; 3]> {
    let position = world.world_matrix(object)?.w_axis.truncate();
    position.is_finite().then(|| position.to_array())
}

type ZoneTransform = ([[f32; 3]; 3], [f32; 3]);

fn listener_position(world: &World) -> Option<[f32; 3]> {
    world_position(world, world.active_camera())
}

fn zone_location(
    transform: ZoneTransform,
    listener: [f32; 3],
    zone: &AudioZoneComponent,
) -> Option<([f32; 3], f32)> {
    let local_listener = world_to_local(transform, listener);
    let closest_world = zone_closest_point_world(
        &zone.shape,
        transform.0,
        transform.1,
        listener,
        local_listener,
    );
    let distance = distance(listener, closest_world);
    (distance.is_finite() && finite_point(closest_world)).then_some((closest_world, distance))
}

fn world_to_local(transform: ZoneTransform, point: [f32; 3]) -> Option<[f32; 3]> {
    let (basis, origin) = transform;
    let relative = sub(point, origin);
    let bc = cross(basis[1], basis[2]);
    let ca = cross(basis[2], basis[0]);
    let ab = cross(basis[0], basis[1]);
    let determinant = dot(basis[0], bc);
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }
    let local = [
        dot(relative, bc) / determinant,
        dot(relative, ca) / determinant,
        dot(relative, ab) / determinant,
    ];
    finite_point(local).then_some(local)
}

fn local_to_world(transform: ZoneTransform, point: [f32; 3]) -> [f32; 3] {
    let (basis, origin) = transform;
    std::array::from_fn(|index| {
        origin[index]
            + basis[0][index] * point[0]
            + basis[1][index] * point[1]
            + basis[2][index] * point[2]
    })
}

fn distance(left: [f32; 3], right: [f32; 3]) -> f32 {
    let delta = sub(left, right);
    dot(delta, delta).sqrt()
}

fn finite_point(point: [f32; 3]) -> bool {
    point.into_iter().all(f32::is_finite)
}

fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn cross(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

fn sub(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] - right[0], left[1] - right[1], left[2] - right[2]]
}

/// Параметры голоса источника. `spatial_blend` 0 даёт 2D-голос без дистанций.
fn source_request(audio: &AudioSourceComponent, volume: f32) -> PlayRequest {
    PlayRequest {
        group: audio.group,
        volume,
        looping: audio.looping,
        spatial: spatial_distances(audio),
        spatial_blend: audio.spatial_blend,
        reverb_send: if audio.spatial_blend > 0.0 { 1.0 } else { 0.0 },
        rolloff: match audio.rolloff {
            AudioRolloff::Inverse => Rolloff::Inverse,
            AudioRolloff::Linear => Rolloff::Linear,
        },
        pitch: audio.pitch,
        force_mono: audio.force_mono,
        fade_in: audio.fade_in,
        stream: audio.stream,
    }
}

fn spatial_distances(audio: &AudioSourceComponent) -> Option<Distances> {
    (audio.spatial_blend > 0.0).then_some(Distances {
        min: audio.min_distance,
        max: audio.max_distance,
    })
}

#[cfg(test)]
mod tests;
