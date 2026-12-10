//! Связка сцены и звуковой подсистемы: источники объектов, запросы скриптов, позиции и слушатель.
//!
//! Используется и runtime, и редактором в Play-режиме. Мир передаётся по ссылке в каждый вызов;
//! объектный id бридж хранит как [`ObjectHandle`], поэтому после замены мира его нужно создать заново.

use crate::{
    AudioError, AudioEvent, AudioHandle, Distances, MixId as AudioMixId, PlayRequest, Rolloff,
};
use engine_scene::world::ObjectHandle;
use engine_scene::{
    AudioRequest, AudioRolloff, AudioSourceComponent, ClipParams, MixSnapshot,
    SOUND_EVENT_EXTENSION, SoundEvent, SoundEventCatalog, VoiceId, World,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Расстояния клипов скриптов, запущенных с позицией.
pub const SCRIPT_DISTANCES: Distances = Distances {
    min: 1.0,
    max: 30.0,
};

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
    /// Сопоставление id скриптов с id, выделенными звуковым потоком.
    mixes: HashMap<u64, AudioMixId>,
    /// Предупреждения для владельца моста (редактор показывает их в журнале). Копятся до
    /// `WARNING_LIMIT`, сверх лимита отбрасываются.
    warnings: Vec<String>,
}

/// Сколько предупреждений моста хранится до того, как их заберёт владелец.
const WARNING_LIMIT: usize = 32;

impl AudioBridge {
    pub fn new(handle: AudioHandle) -> Self {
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
            mixes: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    /// Запоминает `[[assets]]`, предзагружает клипы источников и запускает `play_on_start`.
    /// Позиции берутся из мировых матриц: вызывающий пересчитывает их до `start`.
    pub fn start(&mut self, world: &World, sound_events: &SoundEventCatalog) {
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
        self.sound_events.extend(sound_events);
        self.declared.extend(
            world
                .asset_paths()
                .iter()
                .map(|path| path.as_str().to_owned()),
        );
        self.preload_clips(world);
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
        self.poll_events();
        if let Some(camera) = world.world_matrix(world.active_camera()) {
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
        self.flush_rejected();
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
        for (_, mix) in self.mixes.drain() {
            if let Err(error) = self.handle.pop_mix(mix) {
                log::warn!("сброс микс-снапшота AudioBridge: {error}");
            }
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

/// Параметры голоса источника. `spatial_blend` 0 даёт 2D-голос без дистанций.
fn source_request(audio: &AudioSourceComponent, volume: f32) -> PlayRequest {
    PlayRequest {
        group: audio.group,
        volume,
        looping: audio.looping,
        spatial: spatial_distances(audio),
        spatial_blend: audio.spatial_blend,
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
