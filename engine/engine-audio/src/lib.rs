//! Игровой звук: декодирование клипов, микширование голосов и вывод на устройство.
//!
//! Потоки:
//! - поток `rve-audio` (здесь, [`AudioEngine::run`]) владеет кешем клипов, очередью ожидающих
//!   воспроизведений и выходным потоком `cpal`; он же освобождает слоты голосов;
//! - `rve-audio-decode` декодирует прочитанные байты, чтобы не блокировать цикл;
//! - `rve-audio-stream` читает и декодирует по частям клипы с `stream = true` ([`stream`]);
//! - audio callback работает только с [`mixer::Mixer`]: команды и завершённые голоса идут через
//!   SPSC-кольца `rtrb`, память и блокировки в нём не используются.
//!
//! Владельцы голосов (игровой поток через [`AudioBridge`], редактор) вызывают [`AudioHandle`].
//! Позиции излучателей и слушателя пишутся в seqlock-таблицу, а не в очередь команд.

// Без `device` логическое ядро и микшерные типы остаются собраны для виртуального режима,
// хотя production-путь не использует callback и его приватные команды.
#![cfg_attr(not(feature = "device"), allow(dead_code))]

pub mod acoustic;
pub mod acoustic_bake;
mod acoustic_scene;
mod acoustics;
pub mod bridge;
pub mod decode;
mod effects;
mod event;
pub mod mixer;
#[cfg(feature = "device")]
pub mod output;
pub mod pcm;
pub mod prepared;
mod steam;
pub mod stream;
pub mod virtual_voices;
mod zones;

pub use acoustic::{AcousticBackend, Spatializer};
pub use acoustic_bake::{
    ACOUSTIC_BAKE_FORMAT_VERSION, AcousticBakeCancellation, AcousticBakeInputs,
    AcousticBakeProbeVolume, AcousticBakeSettings, AcousticBakeShape, AcousticBakeStateKey,
    BakedAcoustics, BakedProbeBatch, acoustic_bake_sidecar_path, bake_acoustics,
    bake_acoustics_to_file, baked_acoustics_file_is_current, baked_acoustics_file_is_outdated,
    load_validated_probe_batches, read_baked_acoustics_file, select_baked_reverb_state,
    snapshot_acoustic_bake_inputs, validate_steam_audio_library, write_baked_acoustics_atomic,
};
pub use acoustic_scene::{
    ACOUSTIC_GROUP_HYSTERESIS, AcousticGroupMode, AcousticPlacement, AcousticShapeInstance,
    DEFAULT_ACOUSTIC_GROUP_MARGIN,
};
pub use bridge::AudioBridge;
pub use decode::{Clip, DecodeError};
pub use mixer::{Distances, PlayRequest, Rolloff};
pub use virtual_voices::MAX_VIRTUAL_VOICES;

use decode::{MAX_CLIP_FILE_BYTES, decode};
use engine_resources::{ResourceHandle, ResourceRequest};
use engine_scene::{
    AudioGroup, AudioGroupEffects, AudioRolloff, MAX_AUDIO_PITCH, MAX_AUDIO_VOLUME,
    MAX_MIX_SNAPSHOT_BYTES, MIX_SNAPSHOT_EXTENSION, MixSnapshot, SoundEvent, VoiceId,
    WorldPosition, evaluate_curve,
};
use flume::Selector;
use flume::{Receiver, Sender, TrySendError};
#[cfg(feature = "device")]
use mixer::RetiredStream;
use mixer::{
    MixerCommand, RETIRED_CAPACITY, Spatial, VOICE_SLOTS, WorldListener, group_index,
    position_from_meters, world_origin,
};
#[cfg(feature = "device")]
use output::{Channels, Reconnect, Signals};
#[cfg(feature = "device")]
use rtrb::{Consumer, RingBuffer};
use rtrb::{Producer, PushError};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use stream::StreamReader;
use stream::stream_loop;
use stream::{ByteSource, OpenSource, PlaybackId, StreamEvent, StreamJob};
use virtual_voices::{
    Candidate, MAX_STREAM_OPENS, MAX_TRANSITIONS_PER_TICK, SCHEDULE_PERIOD, audibility,
    envelope_gain, select,
};

/// Бюджет декодированных клипов в кеше (512 МБ).
const CACHE_LIMIT_BYTES: usize = 512 * 1024 * 1024;
/// Ожидание команд, пока есть незавершённые чтения или микшер (опрос кольца завершённых голосов).
const READ_POLL: Duration = Duration::from_millis(10);
const IDLE_POLL: Duration = Duration::from_millis(500);
const COMMAND_CAPACITY: usize = 1024;
const MIN_MIX_TRANSITION_SECONDS: f32 = 0.005;
/// Кольцо команд микшера (поток `rve-audio` → callback).
const MIXER_CAPACITY: usize = 1024;
pub const MAX_EVENT_CHILD_VOICES: usize = 2048;

/// Идентификатор микс-снапшота, добавленного через [`AudioHandle::push_mix`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MixId(NonZeroU64);

impl MixId {
    pub fn get(self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Debug, Default)]
pub struct AudioConfig {
    /// Ресурсы проекта для чтения клипов. Без них клипы не загружаются.
    pub resources: Option<ResourceHandle>,
    /// Открывать устройство вывода. `false` — микширование без звука (CI, тесты).
    pub output: bool,
    /// Сводить весь вывод к моно (настройка проекта `mono_output`).
    pub mono_output: bool,
    /// Steam Audio library to load when device output is enabled.
    pub steam_audio_library: Option<std::path::PathBuf>,
    /// HRTF or speaker-panning output mode.
    pub spatializer: Spatializer,
    /// `[audio] acoustic_group_margin` in meters; `None` uses
    /// [`DEFAULT_ACOUSTIC_GROUP_MARGIN`].
    pub acoustic_group_margin: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioError {
    /// Зарезервированы все логические голоса (`MAX_VIRTUAL_VOICES`).
    NoFreeVoice,
    /// Очередь команд заполнена; команда не отправлена.
    QueueFull,
    /// Поток `rve-audio` завершён.
    Stopped,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFreeVoice => write!(f, "нет свободного слота логического голоса"),
            Self::QueueFull => write!(f, "очередь звуковых команд заполнена"),
            Self::Stopped => write!(f, "звуковой поток остановлен"),
        }
    }
}

impl std::error::Error for AudioError {}

/// Событие для владельцев голосов.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioEvent {
    /// Логический голос завершился или был остановлен.
    VoiceEnded(VoiceId),
    /// Звук не сработал: клип не прочитан или не декодирован, устройство не открылось.
    /// Текст готов для показа автору сцены.
    Failed(String),
}

/// Команды от [`AudioHandle`] к потоку `rve-audio`.
#[derive(Debug)]
pub(crate) enum Command {
    Play {
        voice: VoiceId,
        emitter: usize,
        path: String,
        request: PlayRequest,
    },
    PlayEvent {
        voice: VoiceId,
        emitter: usize,
        path: String,
        event: Option<Arc<SoundEvent>>,
        volume: f32,
        fade_in: f32,
        params: BTreeMap<String, f32>,
        has_position: bool,
        mix_snapshot: Option<Arc<MixSnapshot>>,
        mix_error: Option<String>,
    },
    Stop(VoiceId),
    FadeOut {
        voice: VoiceId,
        seconds: f32,
    },
    StopAll,
    SetPaused(bool),
    SetMonoOutput(bool),
    SetSpatializer(Spatializer),
    SetVoiceVolume {
        voice: VoiceId,
        volume: f32,
    },
    SetParam {
        voice: VoiceId,
        name: String,
        value: f32,
    },
    SetGroupVolume {
        group: AudioGroup,
        volume: f32,
    },
    SetGroupEffects {
        group: AudioGroup,
        effects: AudioGroupEffects,
    },
    PushMix {
        id: MixId,
        path: String,
    },
    PopMix(MixId),
    ClearBridgeMixes,
    Preload(Vec<String>),
    /// Отвечает, когда поток дошёл до этой команды: все предыдущие уже обработаны.
    Barrier(Sender<()>),
    Shutdown,
}

/// Владение слотами излучателей. Хендл выделяет слот синхронно, Core освобождает после конца
/// логического голоса и возврата всех попыток из callback.
struct Lanes {
    slots: [Option<LaneSlot>; MAX_VIRTUAL_VOICES],
}

impl Default for Lanes {
    fn default() -> Self {
        Self {
            slots: [None; MAX_VIRTUAL_VOICES],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LaneSlot {
    voice: VoiceId,
    /// Голос пространственный: только такие полосы получают direct-симуляцию.
    spatial: bool,
}

impl Lanes {
    /// Выделяет слот излучателя, не вытесняя уже живой логический голос.
    fn allocate(&mut self, voice: VoiceId, spatial: bool) -> Result<usize, AudioError> {
        if self.slots.iter().flatten().any(|slot| slot.voice == voice) {
            return Err(AudioError::NoFreeVoice);
        }
        let index = self
            .slots
            .iter()
            .position(Option::is_none)
            .ok_or(AudioError::NoFreeVoice)?;
        self.slots[index] = Some(LaneSlot { voice, spatial });
        Ok(index)
    }

    /// Откатывает слот при `QueueFull`, только если его ещё держит этот голос.
    fn rollback(&mut self, lane: usize, voice: VoiceId) {
        if self.slots[lane].is_some_and(|slot| slot.voice == voice) {
            self.slots[lane] = None;
        }
    }

    /// Освобождает слот, если его занимает `voice`. Чужой слот не трогает.
    fn release(&mut self, voice: VoiceId) -> Option<usize> {
        let index = self.slot_of(voice)?;
        self.slots[index] = None;
        Some(index)
    }

    /// Lanes held by spatial logical voices.
    pub(crate) fn spatial_lanes(&self) -> impl Iterator<Item = usize> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(lane, slot)| slot.filter(|slot| slot.spatial).map(|_| lane))
    }

    fn slot_of(&self, voice: VoiceId) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.is_some_and(|lane| lane.voice == voice))
    }
}

/// Клиентский конец звуковой подсистемы. Клонируется; все методы не блокируют поток
/// `rve-audio`, кроме короткой блокировки таблицы слотов.
#[derive(Clone)]
pub struct AudioHandle {
    commands: Sender<Command>,
    events: Receiver<AudioEvent>,
    lanes: Arc<Mutex<Lanes>>,
    spatial: Arc<Spatial>,
    stopping: Arc<AtomicBool>,
    next_mix_id: Arc<AtomicU64>,
    /// Commands for `rve-acoustics`; dropped silently when Steam Audio is not running.
    acoustics: Sender<acoustics::AcousticCommand>,
}

impl AudioHandle {
    /// Запускает клип на голосе `voice`. Слот логического голоса выделяется сразу; при занятых
    /// 1024 слотах возвращается `NoFreeVoice`.
    pub fn play(&self, voice: VoiceId, path: &str, request: PlayRequest) -> Result<(), AudioError> {
        self.start(voice, path, request, None)
    }

    /// Как [`AudioHandle::play`], но сразу задаёт позицию излучателя: первый блок звучит на месте.
    pub fn play_at(
        &self,
        voice: VoiceId,
        path: &str,
        request: PlayRequest,
        position: [f32; 3],
    ) -> Result<(), AudioError> {
        self.start(voice, path, request, position_from_meters(position))
    }

    /// Как [`AudioHandle::play_at`], с точной мировой позицией.
    pub(crate) fn play_at_exact(
        &self,
        voice: VoiceId,
        path: &str,
        request: PlayRequest,
        position: WorldPosition,
    ) -> Result<(), AudioError> {
        self.start(voice, path, request, Some(position))
    }

    /// Запускает звуковое событие. Дерево события разрешает только поток `rve-audio`.
    #[allow(clippy::too_many_arguments)]
    pub fn play_event(
        &self,
        voice: VoiceId,
        path: &str,
        event: Option<Arc<SoundEvent>>,
        volume: f32,
        fade_in: f32,
        params: BTreeMap<String, f32>,
        position: Option<[f32; 3]>,
    ) -> Result<(), AudioError> {
        self.play_event_with_mix(
            voice,
            path,
            event,
            volume,
            fade_in,
            params,
            position.and_then(position_from_meters),
            None,
            None,
        )
    }

    /// Запускает событие с уже разрешённым снимком его `.rvemix`-зависимости.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn play_event_with_mix(
        &self,
        voice: VoiceId,
        path: &str,
        event: Option<Arc<SoundEvent>>,
        volume: f32,
        fade_in: f32,
        params: BTreeMap<String, f32>,
        position: Option<WorldPosition>,
        mix_snapshot: Option<Arc<MixSnapshot>>,
        mix_error: Option<String>,
    ) -> Result<(), AudioError> {
        let mut lanes = self.locked();
        let spatial = position.is_some();
        let emitter = lanes.allocate(voice, spatial)?;
        self.spatial.renew_lane(emitter);
        if let Some(position) = position {
            self.spatial.set_emitter_at(emitter, position);
        }
        let sent = self.send(Command::PlayEvent {
            voice,
            emitter,
            path: path.to_owned(),
            event,
            volume,
            fade_in,
            params,
            has_position: position.is_some(),
            mix_snapshot,
            mix_error,
        });
        if sent.is_err() {
            lanes.rollback(emitter, voice);
        } else if spatial {
            let _ = self
                .acoustics
                .send(acoustics::AcousticCommand::SourceStarted);
        }
        sent
    }

    /// Добавляет микс-снапшот до вызова [`Self::pop_mix`]. Чтение ресурса идёт вне callback.
    pub fn push_mix(&self, path: &str) -> Result<MixId, AudioError> {
        let raw = self.next_mix_id.fetch_add(1, Ordering::Relaxed);
        let id = MixId(NonZeroU64::new(raw).expect("счётчик микс-снапшотов не переполняется"));
        self.send(Command::PushMix {
            id,
            path: path.to_owned(),
        })?;
        Ok(id)
    }

    /// Снимает ранее добавленный микс-снапшот.
    pub fn pop_mix(&self, id: MixId) -> Result<(), AudioError> {
        self.send(Command::PopMix(id))
    }

    fn clear_bridge_mixes(&self) -> Result<(), AudioError> {
        match self.send(Command::ClearBridgeMixes) {
            Err(AudioError::Stopped) => Ok(()),
            result => result,
        }
    }

    fn start(
        &self,
        voice: VoiceId,
        path: &str,
        request: PlayRequest,
        position: Option<WorldPosition>,
    ) -> Result<(), AudioError> {
        let mut lanes = self.locked();
        let spatial = request.spatial.is_some();
        let emitter = lanes.allocate(voice, spatial)?;
        self.spatial.renew_lane(emitter);
        if let Some(position) = position {
            self.spatial.set_emitter_at(emitter, position);
        }
        let sent = self.send(Command::Play {
            voice,
            emitter,
            path: path.to_owned(),
            request,
        });
        if sent.is_err() {
            lanes.rollback(emitter, voice);
        } else if spatial {
            let _ = self
                .acoustics
                .send(acoustics::AcousticCommand::SourceStarted);
        }
        sent
    }

    /// Останавливает голос коротким fade-out. Слот остаётся занятым до `VoiceEnded`, поэтому
    /// новый запуск того же источника получит другой слот и не оборвёт затухающий голос.
    /// При ошибке очереди голос продолжает звучать и владеет слотом.
    pub fn stop(&self, voice: VoiceId) -> Result<(), AudioError> {
        self.send(Command::Stop(voice))
    }

    /// Как [`AudioHandle::stop`], но голос затухает `seconds` секунд от текущей громкости.
    /// Значения короче стандартного затухания (около 5 мс) дают обычную остановку.
    pub fn stop_fade(&self, voice: VoiceId, seconds: f32) -> Result<(), AudioError> {
        self.send(Command::FadeOut { voice, seconds })
    }

    pub fn stop_all(&self) -> Result<(), AudioError> {
        self.send(Command::StopAll)
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), AudioError> {
        self.send(Command::SetPaused(paused))
    }

    /// Сводит весь вывод к моно или возвращает стерео. Применяется со следующего блока микшера.
    pub fn set_mono_output(&self, mono: bool) -> Result<(), AudioError> {
        self.send(Command::SetMonoOutput(mono))
    }

    /// Changes HRTF or speaker-panning mode with a one-block crossfade when Steam Audio is active.
    pub fn set_spatializer(&self, spatializer: Spatializer) -> Result<(), AudioError> {
        self.send(Command::SetSpatializer(spatializer))
    }

    pub fn set_voice_volume(&self, voice: VoiceId, volume: f32) -> Result<(), AudioError> {
        self.send(Command::SetVoiceVolume { voice, volume })
    }

    pub fn set_param(
        &self,
        voice: VoiceId,
        name: impl Into<String>,
        value: f32,
    ) -> Result<(), AudioError> {
        self.send(Command::SetParam {
            voice,
            name: name.into(),
            value,
        })
    }

    pub fn set_group_volume(&self, group: AudioGroup, volume: f32) -> Result<(), AudioError> {
        self.send(Command::SetGroupVolume { group, volume })
    }

    /// Задаёт фильтры и реверберацию шины группы; `Master` обрабатывает общую сумму.
    /// Значения проверяет вызывающий (`engine_scene::group_effects_problem`).
    pub fn set_group_effects(
        &self,
        group: AudioGroup,
        effects: AudioGroupEffects,
    ) -> Result<(), AudioError> {
        self.send(Command::SetGroupEffects { group, effects })
    }

    /// Загружает клипы заранее; ошибки приходят событием [`AudioEvent::Failed`]. Клипы
    /// со стримингом предзагружать не нужно: они не попадают в кеш.
    pub fn preload(&self, paths: Vec<String>) -> Result<(), AudioError> {
        self.send(Command::Preload(paths))
    }

    /// Блокирует вызывающего, пока поток `rve-audio` не обработает команды, отправленные раньше.
    /// Нужна тестам и диагностике; в игровом цикле не вызывать.
    pub fn barrier(&self) -> Result<(), AudioError> {
        let (reply, done) = flume::bounded(1);
        self.send(Command::Barrier(reply))?;
        done.recv().map_err(|_| AudioError::Stopped)
    }

    /// Пишет позицию излучателя голоса. Голос без слота (уже завершён) игнорируется.
    pub fn set_emitter(&self, voice: VoiceId, position: [f32; 3]) {
        if let Some(position) = position_from_meters(position) {
            self.set_emitter_exact(voice, position);
        }
    }

    pub(crate) fn set_emitter_exact(&self, voice: VoiceId, position: WorldPosition) {
        let lanes = self.locked();
        let jump = lanes
            .slot_of(voice)
            .is_some_and(|emitter| self.spatial.set_emitter_at(emitter, position));
        drop(lanes);
        self.wake_acoustics(jump);
    }

    /// Пишет позицию, правую и переднюю оси слушателя.
    pub fn set_listener(&self, position: [f32; 3], right: [f32; 3], forward: [f32; 3]) {
        if let Some(position) = position_from_meters(position) {
            self.set_listener_exact(WorldListener {
                position,
                right,
                forward,
            });
        }
    }

    pub(crate) fn set_listener_exact(&self, listener: WorldListener) {
        let jump = self.spatial.set_listener_at(listener);
        self.wake_acoustics(jump);
    }

    /// После скачка прежние результаты симуляции отброшены: новые нужны раньше срока.
    fn wake_acoustics(&self, jump: bool) {
        if jump {
            let _ = self.acoustics.send(acoustics::AcousticCommand::Moved);
        }
    }

    /// Replaces the acoustic geometry with this snapshot of shapes in world space. Changed,
    /// moved, added and removed shapes rebuild their group meshes between simulation runs.
    /// Without Steam Audio the call does nothing.
    pub fn set_acoustic_shapes(&self, shapes: Vec<AcousticShapeInstance>) {
        let _ = self
            .acoustics
            .send(acoustics::AcousticCommand::Shapes(shapes));
    }

    pub(crate) fn set_acoustic_geometry(
        &self,
        shapes: Vec<AcousticShapeInstance>,
        probes: Vec<acoustic_bake::AcousticBakeProbeVolume>,
    ) {
        let _ = self
            .acoustics
            .send(acoustics::AcousticCommand::Geometry { shapes, probes });
    }

    pub(crate) fn set_acoustic_baked_data(&self, bytes: Vec<u8>) {
        let _ = self
            .acoustics
            .send(acoustics::AcousticCommand::BakedData(bytes));
    }

    /// Sets the mode of the acoustic group `name` inside prefab instance `instance` (`None`:
    /// the scene's own objects). The mode also applies to shapes that appear later.
    pub fn set_acoustic_group(
        &self,
        instance: Option<String>,
        name: &str,
        mode: AcousticGroupMode,
    ) {
        let _ = self.acoustics.send(acoustics::AcousticCommand::GroupMode(
            acoustics::group_key(instance, name),
            mode,
        ));
    }

    /// Whether a `rve-acoustics` thread receives acoustic commands.
    pub(crate) fn acoustics_running(&self) -> bool {
        !self.acoustics.is_disconnected()
    }

    /// After the world is replaced: every acoustic group returns to `auto` and materials are
    /// read again. Results simulated for the previous world are dropped from now on.
    pub(crate) fn acoustic_world_replaced(&self) {
        let generation = self.spatial.replace_scene();
        let _ = self
            .acoustics
            .send(acoustics::AcousticCommand::WorldReplaced(generation));
    }

    /// Забирает накопившиеся события. Вызывать из одного владельца.
    pub fn poll_events(&self) -> Vec<AudioEvent> {
        self.events.try_iter().collect()
    }

    /// Просит поток `rve-audio` завершиться. Флаг проверяется перед каждым ожиданием, поэтому
    /// остановка не зависит от заполненности очереди; `Shutdown` только будит поток. Повтор безвреден.
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        let _ = self.commands.try_send(Command::Shutdown);
    }

    fn send(&self, command: Command) -> Result<(), AudioError> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => AudioError::QueueFull,
                TrySendError::Disconnected(_) => AudioError::Stopped,
            })
    }

    fn locked(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn spatial(&self) -> &Spatial {
        &self.spatial
    }

    #[cfg(test)]
    pub(crate) fn lane_of(&self, voice: VoiceId) -> Option<usize> {
        self.locked().slot_of(voice)
    }

    /// Клиент без потока: команды читает тест через возвращённый приёмник.
    #[cfg(test)]
    pub(crate) fn detached() -> (Self, Receiver<Command>, Sender<AudioEvent>) {
        let (engine, handle) = AudioEngine::new(AudioConfig::default());
        (handle, engine.commands, engine.events_tx)
    }

    #[cfg(test)]
    pub(crate) fn detached_acoustics() -> (Self, Receiver<acoustics::AcousticCommand>) {
        let (engine, handle) = AudioEngine::new(AudioConfig::default());
        (handle, engine.acoustics_rx)
    }
}

/// Поток `rve-audio`. Создаётся вместе с [`AudioHandle`], запускается через [`AudioEngine::run`].
pub struct AudioEngine {
    config: AudioConfig,
    commands: Receiver<Command>,
    events_tx: Sender<AudioEvent>,
    lanes: Arc<Mutex<Lanes>>,
    spatial: Arc<Spatial>,
    stopping: Arc<AtomicBool>,
    random_seed: u64,
    acoustics_tx: Sender<acoustics::AcousticCommand>,
    acoustics_rx: Receiver<acoustics::AcousticCommand>,
}

impl AudioEngine {
    pub fn new(config: AudioConfig) -> (Self, AudioHandle) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos() as u64);
        Self::new_with_seed(config, seed)
    }

    /// Как [`Self::new`], но с явным seed для воспроизводимого выбора узлов `random`.
    pub fn new_with_seed(config: AudioConfig, random_seed: u64) -> (Self, AudioHandle) {
        let (command_tx, commands) = flume::bounded(COMMAND_CAPACITY);
        let (events_tx, events_rx) = flume::unbounded();
        let lanes = Arc::new(Mutex::new(Lanes::default()));
        let spatial = Arc::new(Spatial::new());
        let stopping = Arc::new(AtomicBool::new(false));
        let (acoustics_tx, acoustics_rx) = flume::unbounded();
        let handle = AudioHandle {
            acoustics: acoustics_tx.clone(),
            commands: command_tx,
            events: events_rx,
            lanes: Arc::clone(&lanes),
            spatial: Arc::clone(&spatial),
            stopping: Arc::clone(&stopping),
            next_mix_id: Arc::new(AtomicU64::new(1)),
        };
        // Очередь пуста, поэтому отправка стартового режима не может упереться в заполненную очередь.
        if config.mono_output {
            let _ = handle.set_mono_output(true);
        }
        let engine = Self {
            config,
            commands,
            events_tx,
            lanes,
            spatial,
            stopping,
            random_seed,
            acoustics_tx,
            acoustics_rx,
        };
        (engine, handle)
    }

    /// Блокирует поток до [`AudioHandle::shutdown`] или до освобождения всех хендлов.
    /// Без устройства Core продолжает вести виртуальные голоса и их часы.
    pub fn run(self) {
        let AudioEngine {
            config,
            commands,
            events_tx,
            lanes,
            spatial,
            stopping,
            random_seed,
            acoustics_tx,
            acoustics_rx,
        } = self;
        let initial_spatializer = config.spatializer;
        let (decode_tx, decode_rx) = flume::unbounded::<DecodeJob>();
        let (decoded_tx, decoded_rx) = flume::unbounded::<Decoded>();
        let keepalive_decoded = decoded_tx.clone();
        // Отмена нужна только при выходе из `run`: тогда очередь декодера не дочитывается.
        let cancel_decode = Arc::new(AtomicBool::new(false));
        let decoder_cancel = Arc::clone(&cancel_decode);
        let decoder = thread::Builder::new()
            .name("rve-audio-decode".into())
            .spawn(move || decode_loop(decode_rx, decoded_tx, &decoder_cancel));
        if let Err(error) = &decoder {
            log::warn!("декодер звука не запущен: {error}; клипы не загрузятся");
        }

        let (stream_tx, stream_jobs) = flume::unbounded::<StreamJob>();
        let (stream_events_tx, stream_events) = flume::unbounded::<StreamEvent>();
        let keepalive_stream_events = stream_events_tx.clone();
        let stream_cancel = Arc::new(AtomicBool::new(false));
        let streamer_cancel = Arc::clone(&stream_cancel);
        let open_stream = stream_source(config.resources.clone());
        let streamer = thread::Builder::new()
            .name("rve-audio-stream".into())
            .spawn(move || {
                stream_loop(stream_jobs, stream_events_tx, open_stream, &streamer_cancel)
            });
        if let Err(error) = &streamer {
            log::warn!("поток стриминга звука не запущен: {error}; стрим-клипы не зазвучат");
        }

        #[cfg(feature = "device")]
        let acoustic_resources = config.resources.clone();
        let read = read_source(config.resources.clone(), MAX_CLIP_FILE_BYTES);
        let mix_read = read_source(config.resources, MAX_MIX_SNAPSHOT_BYTES as u64);
        // Открытие устройства передаётся замыканием: тесты подставляют своё.
        #[cfg(feature = "device")]
        let steam_api = if config.output {
            config.steam_audio_library.as_deref().and_then(|path| {
                match steam::loader::SteamApi::load(path) {
                    Ok(api) => Some(Arc::new(api)),
                    Err(error) => {
                        log::warn!(
                            "Steam Audio не запущен: {error}; используется встроенный микшер"
                        );
                        None
                    }
                }
            })
        } else {
            None
        };
        #[cfg(feature = "device")]
        let steam_context =
            steam_api.and_then(|api| match steam::backend::SteamContext::new(api) {
                Ok(context) => Some(context),
                Err(error) => {
                    log::warn!("Steam Audio не запущен: {error}; используется встроенный микшер");
                    None
                }
            });
        #[cfg(feature = "device")]
        let acoustics_thread = steam_context.as_ref().and_then(|context| {
            let simulation = acoustics::Simulation::new(
                config
                    .acoustic_group_margin
                    .unwrap_or(DEFAULT_ACOUSTIC_GROUP_MARGIN),
                steam_simulator_factory(Arc::clone(context)),
                acoustic_material_loader(acoustic_resources),
                Arc::clone(&spatial),
                Arc::clone(&lanes),
                Instant::now(),
            );
            match acoustics::spawn(simulation, acoustics_rx.clone()) {
                Ok(thread) => Some(thread),
                Err(error) => {
                    log::warn!("поток rve-acoustics не запущен: {error}; акустика выключена");
                    None
                }
            }
        });
        // Поток держит свой клон; без него команды акустики не копятся в очереди.
        drop(acoustics_rx);
        #[cfg(feature = "device")]
        let open: Option<OpenOutput<output::Output>> = config.output.then(|| {
            let spatial = Arc::clone(&spatial);
            let api = steam_context.clone();
            let acoustics = acoustics_tx.clone();
            let spatializer = initial_spatializer;
            let mut generation = 0u64;
            let mut backend_warning_reported = false;
            Box::new(move |channels: Channels, signals: Signals| {
                generation = generation.wrapping_add(1);
                let output = output::open_device(
                    channels,
                    Arc::clone(&spatial),
                    signals,
                    api.clone(),
                    spatializer,
                    generation,
                    &mut backend_warning_reported,
                )?;
                if let Some(sample_rate) = output.acoustic_rate() {
                    let _ = acoustics.send(acoustics::AcousticCommand::Device {
                        sample_rate,
                        generation,
                    });
                }
                Ok(output)
            }) as OpenOutput<output::Output>
        });

        let now = Instant::now();
        let mut core = Core::new(
            lanes,
            spatial,
            read,
            mix_read,
            events_tx.clone(),
            decode_tx,
            streamer.is_ok().then_some(stream_tx),
            now,
            random_seed,
        );
        core.settings.spatializer = initial_spatializer;
        #[cfg(feature = "device")]
        let mut device = Device::new(open, events_tx.clone(), now);
        loop {
            if stopping.load(Ordering::Acquire) {
                break;
            }
            let before_wait = Instant::now();
            core.clock.update(before_wait);
            let mut timeout = if core.has_work() {
                READ_POLL
            } else {
                IDLE_POLL
            };
            if let Some(deadline) = core.next_schedule_in(before_wait) {
                timeout = timeout.min(deadline);
            }
            #[cfg(feature = "device")]
            if let Some(retry) = device.retry_in(Instant::now()) {
                timeout = timeout.min(retry);
            }
            let incoming = Selector::new()
                .recv(&commands, Incoming::Command)
                .recv(&decoded_rx, Incoming::Decoded)
                .recv(&stream_events, Incoming::Stream)
                .wait_timeout(timeout);
            let now = Instant::now();
            core.clock.update(now);
            #[cfg(feature = "device")]
            // Потеря устройства обрабатывается до команд этого пробуждения.
            device.poll(now, &mut core);
            match incoming {
                Ok(Incoming::Command(Ok(command))) => {
                    if !core.command_at(command, now) {
                        break;
                    }
                }
                Ok(Incoming::Command(Err(_))) => break,
                Ok(Incoming::Decoded(Ok(decoded))) => core.decoded(decoded),
                Ok(Incoming::Stream(Ok(event))) => core.stream_event(event),
                // `keepalive_*` живут до конца `run`, поэтому отключения не бывает.
                Ok(Incoming::Decoded(Err(_))) | Ok(Incoming::Stream(Err(_))) | Err(_) => {}
            }
            #[cfg(feature = "device")]
            device.drain(&mut core);
            core.flush_mixer();
            core.poll_reads();
            core.tick(now);
        }

        cancel_decode.store(true, Ordering::Relaxed);
        // Сначала останавливаем устройство: голоса микшера держат `Arc<Clip>`, и их последняя
        // ссылка не должна освободиться в callback. Кеш `core` живёт дольше потока вывода.
        stream_cancel.store(true, Ordering::Relaxed);
        #[cfg(feature = "device")]
        drop(device);
        // Callback stopped: now `rve-acoustics` may release the IR sources it still holds.
        #[cfg(feature = "device")]
        if let Some(thread) = acoustics_thread {
            let _ = acoustics_tx.send(acoustics::AcousticCommand::Stop);
            let _ = thread.join();
        }
        drop(acoustics_tx);
        drop(core);
        drop(keepalive_decoded);
        drop(keepalive_stream_events);
        if let Ok(decoder) = decoder {
            let _ = decoder.join();
        }
        if let Ok(streamer) = streamer {
            let _ = streamer.join();
        }
    }
}

enum Incoming {
    Command(Result<Command, flume::RecvError>),
    Decoded(Result<Decoded, flume::RecvError>),
    Stream(Result<StreamEvent, flume::RecvError>),
}

type ReadPoll = Box<dyn FnMut() -> Option<Result<Vec<u8>, String>>>;
type ReadSource = Box<dyn FnMut(&str) -> Result<ReadPoll, String>>;

struct DecodeJob {
    path: String,
    bytes: Vec<u8>,
}

struct Decoded {
    path: String,
    result: Result<Clip, DecodeError>,
}

#[derive(Clone)]
struct VoiceMetadata {
    frames: u64,
    sample_rate: u32,
    envelope: Arc<[u8]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceStatus {
    Loading,
    Virtual,
    Opening(PlaybackId),
    Starting(PlaybackId),
    Real(PlaybackId),
    Transition(PlaybackId),
    Stopping(PlaybackId),
}

struct LogicalVoice {
    path: String,
    emitter: usize,
    request: PlayRequest,
    started_at: Duration,
    position_base_seconds: f64,
    metadata: Option<VoiceMetadata>,
    status: VoiceStatus,
    want_real: bool,
    stop_seconds: Option<f32>,
    stop_fade_sent: Option<f32>,
    started_before: bool,
}

struct EventVoice {
    path: String,
    event: Arc<SoundEvent>,
    emitter: usize,
    request: PlayRequest,
    params: BTreeMap<String, f32>,
    children: HashSet<VoiceId>,
    starting: bool,
    ended: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum MixOwner {
    Manual(MixId),
    Event(VoiceId),
}

struct ActiveMix {
    owner: MixOwner,
    path: String,
    snapshot: Option<Arc<MixSnapshot>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct EffectiveGroupState {
    gain: f32,
    effects: AudioGroupEffects,
}

#[derive(Clone, Copy)]
struct GainTransition {
    from: f32,
    target: f32,
    started_at: Duration,
    duration: Duration,
}

impl GainTransition {
    fn selection_gain_at(self, now: Duration) -> f32 {
        let elapsed = now.saturating_sub(self.started_at);
        if elapsed >= self.duration || self.duration.is_zero() {
            return self.target;
        }
        self.from.max(self.target)
    }
}

struct EventChild {
    parent: VoiceId,
    active: bool,
    modifiers: event::ResolvedClip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackLocation {
    Starting,
    Real,
    Tail,
    Stopping,
}

struct Playback {
    voice: VoiceId,
    location: PlaybackLocation,
    ended: bool,
    retired: bool,
}

struct OpeningStream {
    voice: VoiceId,
    start_frame: u64,
}

struct ReadyStream {
    playback_id: PlaybackId,
    voice: VoiceId,
    start_frame: u64,
    reader: StreamReader,
}

/// Монотонные часы `rve-audio`: пауза не добавляет прошедшее время.
struct AudioClock {
    elapsed: Duration,
    last_wall: Instant,
    paused: bool,
}

impl AudioClock {
    fn new(now: Instant) -> Self {
        Self {
            elapsed: Duration::ZERO,
            last_wall: now,
            paused: false,
        }
    }

    fn update(&mut self, now: Instant) {
        if !self.paused {
            self.elapsed += now.saturating_duration_since(self.last_wall);
        }
        self.last_wall = now;
    }

    fn set_paused(&mut self, paused: bool, now: Instant) {
        self.update(now);
        self.paused = paused;
    }
}

impl VoiceStatus {
    fn playback(self) -> Option<PlaybackId> {
        match self {
            Self::Opening(id)
            | Self::Starting(id)
            | Self::Real(id)
            | Self::Transition(id)
            | Self::Stopping(id) => Some(id),
            Self::Loading | Self::Virtual => None,
        }
    }
}

/// Состояние потока `rve-audio`. Core владеет логическими голосами и попытками микшера.
struct Core {
    lanes: Arc<Mutex<Lanes>>,
    spatial: Arc<Spatial>,
    read: ReadSource,
    mix_read: ReadSource,
    loading: HashMap<String, ReadPoll>,
    mix_loading: HashMap<String, ReadPoll>,
    decoding: HashSet<String>,
    cache: HashMap<String, Arc<Clip>>,
    cache_bytes: usize,
    failed: HashSet<String>,
    voices: HashMap<VoiceId, LogicalVoice>,
    event_voices: HashMap<VoiceId, EventVoice>,
    event_children: HashMap<VoiceId, EventChild>,
    event_random_history: HashMap<(String, usize), usize>,
    failed_events: HashSet<String>,
    failed_event_params: HashSet<(String, String)>,
    mix_cache: HashMap<String, Arc<MixSnapshot>>,
    failed_mixes: HashMap<String, String>,
    active_mixes: Vec<ActiveMix>,
    group_gain_transitions: [Option<GainTransition>; 4],
    random_state: u64,
    /// Логические голоса уже завершены, но слот излучателя ждёт последнего возврата callback-а.
    terminal_slots: HashMap<VoiceId, usize>,
    mixer: Option<Producer<MixerCommand>>,
    /// Команды микшера, которые не влезли в кольцо; уходят по порядку.
    outbox: VecDeque<MixerCommand>,
    playbacks: HashMap<PlaybackId, Playback>,
    settings: MixerSettings,
    events: Sender<AudioEvent>,
    decode_tx: Sender<DecodeJob>,
    stream_tx: Option<Sender<StreamJob>>,
    stream_metadata: HashMap<String, VoiceMetadata>,
    stream_probes: HashMap<PlaybackId, (String, VoiceId)>,
    stream_probe_paths: HashMap<String, PlaybackId>,
    stream_openings: HashMap<PlaybackId, OpeningStream>,
    ready_streams: VecDeque<ReadyStream>,
    next_playback_id: u64,
    immediate_transitions: usize,
    clock: AudioClock,
    next_schedule: Instant,
}

/// Настройки микшера, которые переживают смену устройства.
#[derive(Default)]
struct MixerSettings {
    paused: bool,
    mono: bool,
    spatializer: Spatializer,
    volumes: Vec<(AudioGroup, f32)>,
    effects: Vec<(AudioGroup, AudioGroupEffects)>,
}

impl MixerSettings {
    fn group_volume(&self, group: AudioGroup) -> f32 {
        self.volumes
            .iter()
            .find_map(|&(entry, value)| (entry == group).then_some(value))
            .unwrap_or(1.0)
    }

    fn group_effects(&self, group: AudioGroup) -> AudioGroupEffects {
        self.effects
            .iter()
            .find_map(|&(entry, effects)| (entry == group).then_some(effects))
            .unwrap_or_default()
    }

    fn commands(&self) -> Vec<MixerCommand> {
        let mut commands = vec![
            MixerCommand::SetPaused(self.paused),
            MixerCommand::SetMonoOutput(self.mono),
            MixerCommand::SetSpatializer(self.spatializer),
        ];
        commands.extend(
            self.volumes
                .iter()
                .map(|&(group, volume)| MixerCommand::SetGroupVolumeImmediate { group, volume }),
        );
        commands.extend(
            self.effects
                .iter()
                .map(|&(group, effects)| MixerCommand::SetGroupEffects { group, effects }),
        );
        commands
    }
}

/// Запоминает последнее значение группы; в списке не больше одной записи на группу.
fn remember<T>(entries: &mut Vec<(AudioGroup, T)>, group: AudioGroup, value: T) {
    match entries.iter_mut().find(|(entry, _)| *entry == group) {
        Some(entry) => entry.1 = value,
        None => entries.push((group, value)),
    }
}

fn group_from_index(index: usize) -> AudioGroup {
    match index {
        0 => AudioGroup::Master,
        1 => AudioGroup::Music,
        2 => AudioGroup::Effects,
        3 => AudioGroup::Ambient,
        _ => unreachable!("group index is bounded by the four audio groups"),
    }
}

fn has_extension(path: &str, expected: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

fn request_for_event_clip(
    mut request: PlayRequest,
    modifiers: &event::ResolvedClip,
    params: &BTreeMap<String, f32>,
) -> PlayRequest {
    let volume_curve = modifiers
        .volume_curves
        .iter()
        .map(|curve| evaluate_curve(curve, params.get(&curve.param).copied().unwrap_or_default()))
        .product::<f32>();
    let pitch_curve = modifiers
        .pitch_curves
        .iter()
        .map(|curve| evaluate_curve(curve, params.get(&curve.param).copied().unwrap_or_default()))
        .product::<f32>();
    request.volume = (request.volume * 10.0_f32.powf(modifiers.volume_db / 20.0) * volume_curve)
        .clamp(0.0, MAX_AUDIO_VOLUME);
    request.pitch =
        (request.pitch * modifiers.pitch * pitch_curve).clamp(f32::MIN_POSITIVE, MAX_AUDIO_PITCH);
    request
}

fn event_request_gain(
    request: PlayRequest,
    emitter: usize,
    spatial: &Spatial,
    group_gain: f32,
) -> f32 {
    let listener = spatial.listener().unwrap_or_default();
    audibility(
        listener.offset_to(spatial.emitter_at(emitter).unwrap_or_else(world_origin)),
        listener.local(),
        request.spatial,
        request.spatial_blend,
        request.rolloff,
        request.volume * group_gain,
    )
}

impl Core {
    #[allow(clippy::too_many_arguments)]
    fn new(
        lanes: Arc<Mutex<Lanes>>,
        spatial: Arc<Spatial>,
        read: ReadSource,
        mix_read: ReadSource,
        events: Sender<AudioEvent>,
        decode_tx: Sender<DecodeJob>,
        stream_tx: Option<Sender<StreamJob>>,
        now: Instant,
        random_seed: u64,
    ) -> Self {
        Self {
            lanes,
            spatial,
            read,
            mix_read,
            loading: HashMap::new(),
            mix_loading: HashMap::new(),
            decoding: HashSet::new(),
            cache: HashMap::new(),
            cache_bytes: 0,
            failed: HashSet::new(),
            voices: HashMap::new(),
            event_voices: HashMap::new(),
            event_children: HashMap::new(),
            event_random_history: HashMap::new(),
            failed_events: HashSet::new(),
            failed_event_params: HashSet::new(),
            mix_cache: HashMap::new(),
            failed_mixes: HashMap::new(),
            active_mixes: Vec::new(),
            group_gain_transitions: [None; 4],
            random_state: random_seed,
            terminal_slots: HashMap::new(),
            mixer: None,
            outbox: VecDeque::new(),
            playbacks: HashMap::new(),
            settings: MixerSettings::default(),
            events,
            decode_tx,
            stream_tx,
            stream_metadata: HashMap::new(),
            stream_probes: HashMap::new(),
            stream_probe_paths: HashMap::new(),
            stream_openings: HashMap::new(),
            ready_streams: VecDeque::new(),
            next_playback_id: 0,
            immediate_transitions: 0,
            clock: AudioClock::new(now),
            next_schedule: now,
        }
    }

    /// Возвращает `false`, если поток нужно остановить.
    fn command_at(&mut self, command: Command, now: Instant) -> bool {
        self.clock.update(now);
        match command {
            Command::Play {
                voice,
                emitter,
                path,
                request,
            } => self.play(voice, emitter, path, request),
            Command::PlayEvent {
                voice,
                emitter,
                path,
                event,
                volume,
                fade_in,
                params,
                has_position,
                mix_snapshot,
                mix_error,
            } => self.play_event(
                voice,
                emitter,
                path,
                event,
                volume,
                fade_in,
                params,
                has_position,
                mix_snapshot,
                mix_error,
            ),
            Command::Stop(voice) => self.stop(voice, 0.005),
            Command::FadeOut { voice, seconds } => {
                self.stop(voice, seconds.max(0.005));
            }
            Command::StopAll => {
                let events: Vec<_> = self.event_voices.keys().copied().collect();
                for voice in events {
                    self.stop_event(voice, 0.005);
                }
                let voices: Vec<_> = self.voices.keys().copied().collect();
                for voice in voices {
                    self.stop(voice, 0.005);
                }
            }
            Command::SetPaused(paused) => {
                self.settings.paused = paused;
                self.clock.set_paused(paused, now);
                self.send_mixer(MixerCommand::SetPaused(paused));
            }
            Command::SetMonoOutput(mono) => {
                self.settings.mono = mono;
                self.send_mixer(MixerCommand::SetMonoOutput(mono));
            }
            Command::SetSpatializer(spatializer) => {
                self.settings.spatializer = spatializer;
                self.send_mixer(MixerCommand::SetSpatializer(spatializer));
            }
            Command::SetVoiceVolume { voice, volume } => {
                if let Some(event) = self.event_voices.get_mut(&voice) {
                    event.request.volume = volume;
                    self.update_event_children(voice);
                    return true;
                }
                if let Some(voice) = self.voices.get_mut(&voice) {
                    voice.request.volume = volume;
                }
                self.send_mixer(MixerCommand::SetVoiceVolume { voice, volume });
            }
            Command::SetParam { voice, name, value } => self.set_event_param(voice, name, value),
            Command::SetGroupVolume { group, volume } => {
                let before = self.effective_group_states();
                remember(&mut self.settings.volumes, group, volume);
                if self.active_mixes.is_empty() {
                    self.track_group_gain_transitions(before, self.effective_group_states(), 0.005);
                    self.send_mixer(MixerCommand::SetGroupVolume { group, volume });
                } else {
                    self.send_group_state_changes(before, self.effective_group_states(), 0.005);
                }
            }
            Command::SetGroupEffects { group, effects } => {
                let before = self.effective_group_states();
                remember(&mut self.settings.effects, group, effects);
                if self.active_mixes.is_empty() {
                    self.send_mixer(MixerCommand::SetGroupEffects { group, effects });
                } else {
                    self.send_group_state_changes(before, self.effective_group_states(), 0.005);
                }
            }
            Command::PushMix { id, path } => {
                self.begin_mix(MixOwner::Manual(id), &path, None, None)
            }
            Command::PopMix(id) => self.remove_mix(MixOwner::Manual(id)),
            Command::ClearBridgeMixes => self.clear_manual_mixes(),
            Command::Preload(paths) => {
                for path in paths {
                    self.ensure_loaded(&path);
                }
            }
            Command::Barrier(reply) => {
                let _ = reply.send(());
            }
            Command::Shutdown => return false,
        }
        true
    }

    fn group_gain(&self, group: AudioGroup) -> f32 {
        let master = self.group_gain_at_clock(AudioGroup::Master);
        if group == AudioGroup::Master {
            master
        } else {
            master * self.group_gain_at_clock(group)
        }
    }

    fn group_gain_at_clock(&self, group: AudioGroup) -> f32 {
        let target = self.effective_group_state(group).gain;
        self.group_gain_transitions[group_index(group)].map_or(target, |transition| {
            transition.selection_gain_at(self.clock.elapsed)
        })
    }

    fn base_group_state(&self, group: AudioGroup) -> EffectiveGroupState {
        EffectiveGroupState {
            gain: self.settings.group_volume(group),
            effects: self.settings.group_effects(group),
        }
    }

    fn effective_group_state(&self, group: AudioGroup) -> EffectiveGroupState {
        let mut volume_db = 0.0;
        let mut effects = None;
        for active in &self.active_mixes {
            let Some(snapshot) = active.snapshot.as_ref() else {
                continue;
            };
            if let Some(settings) = snapshot.group(group) {
                volume_db += settings.volume_db;
                if settings.effects.is_some() {
                    effects = settings.effects;
                }
            }
        }
        EffectiveGroupState {
            gain: self.settings.group_volume(group)
                * 10.0_f32.powf(volume_db.clamp(-160.0, 48.0) / 20.0),
            effects: effects.unwrap_or_else(|| self.settings.group_effects(group)),
        }
    }

    fn effective_group_states(&self) -> [EffectiveGroupState; 4] {
        std::array::from_fn(|index| self.effective_group_state(group_from_index(index)))
    }

    fn send_group_state_changes(
        &mut self,
        before: [EffectiveGroupState; 4],
        after: [EffectiveGroupState; 4],
        fade_seconds: f32,
    ) {
        self.track_group_gain_transitions(before, after, fade_seconds);
        for (index, (old, next)) in before.into_iter().zip(after).enumerate() {
            if old != next {
                self.send_mixer(MixerCommand::SetGroupState {
                    group: group_from_index(index),
                    volume: next.gain,
                    effects: next.effects,
                    fade_seconds,
                });
            }
        }
    }

    fn track_group_gain_transitions(
        &mut self,
        before: [EffectiveGroupState; 4],
        after: [EffectiveGroupState; 4],
        fade_seconds: f32,
    ) {
        let duration = if fade_seconds.is_finite() && fade_seconds > 0.0 {
            Duration::from_secs_f32(fade_seconds)
        } else {
            Duration::ZERO
        };
        for (index, (old, next)) in before.into_iter().zip(after).enumerate() {
            if old.gain == next.gain {
                continue;
            }
            let from = self.group_gain_transitions[index].map_or(old.gain, |transition| {
                transition.selection_gain_at(self.clock.elapsed)
            });
            self.group_gain_transitions[index] = (!duration.is_zero()).then_some(GainTransition {
                from,
                target: next.gain,
                started_at: self.clock.elapsed,
                duration,
            });
        }
    }

    fn begin_mix(
        &mut self,
        owner: MixOwner,
        path: &str,
        snapshot: Option<Arc<MixSnapshot>>,
        error: Option<String>,
    ) {
        if self.active_mixes.iter().any(|active| active.owner == owner) {
            return;
        }
        let key = path.trim_start_matches('/').to_owned();
        if !has_extension(&key, MIX_SNAPSHOT_EXTENSION) {
            self.fail_mix(&key, "path must have .rvemix extension".into());
            return;
        }
        if let Some(snapshot) = snapshot.or_else(|| self.mix_cache.get(&key).cloned()) {
            self.mix_cache.insert(key.clone(), Arc::clone(&snapshot));
            self.activate_mix(owner, key, snapshot);
            return;
        }
        if let Some(error) = error {
            self.fail_mix(&key, error);
            return;
        }
        if self.failed_mixes.contains_key(&key) {
            return;
        }
        self.active_mixes.push(ActiveMix {
            owner,
            path: key.clone(),
            snapshot: None,
        });
        self.ensure_mix_loaded(&key);
    }

    fn activate_mix(&mut self, owner: MixOwner, path: String, snapshot: Arc<MixSnapshot>) {
        if self.active_mixes.iter().any(|active| active.owner == owner) {
            return;
        }
        let before = self.effective_group_states();
        let fade_in = snapshot.fade_in.max(MIN_MIX_TRANSITION_SECONDS);
        self.active_mixes.push(ActiveMix {
            owner,
            path,
            snapshot: Some(snapshot),
        });
        let after = self.effective_group_states();
        self.send_group_state_changes(before, after, fade_in);
    }

    fn remove_mix(&mut self, owner: MixOwner) {
        let Some(index) = self
            .active_mixes
            .iter()
            .position(|active| active.owner == owner)
        else {
            return;
        };
        let before = self.effective_group_states();
        let removed = self.active_mixes.remove(index);
        let fade_out = removed
            .snapshot
            .map_or(MIN_MIX_TRANSITION_SECONDS, |snapshot| {
                snapshot.fade_out.max(MIN_MIX_TRANSITION_SECONDS)
            });
        let after = self.effective_group_states();
        self.send_group_state_changes(before, after, fade_out.max(MIN_MIX_TRANSITION_SECONDS));
    }

    fn clear_manual_mixes(&mut self) {
        let before = self.effective_group_states();
        let mut fade_out = 0.0_f32;
        self.active_mixes.retain(|active| {
            let manual = matches!(active.owner, MixOwner::Manual(_));
            if manual {
                fade_out = fade_out.max(active.snapshot.as_ref().map_or(0.0, |mix| mix.fade_out));
            }
            !manual
        });
        let after = self.effective_group_states();
        self.send_group_state_changes(before, after, fade_out.max(MIN_MIX_TRANSITION_SECONDS));
    }

    fn ensure_mix_loaded(&mut self, path: &str) {
        if self.mix_cache.contains_key(path)
            || self.failed_mixes.contains_key(path)
            || self.mix_loading.contains_key(path)
        {
            return;
        }
        match (self.mix_read)(path) {
            Ok(poll) => {
                self.mix_loading.insert(path.to_owned(), poll);
            }
            Err(error) => self.fail_mix(path, error),
        }
    }

    fn fail_mix(&mut self, path: &str, error: String) {
        let key = path.trim_start_matches('/').to_owned();
        if self.failed_mixes.contains_key(&key) {
            return;
        }
        let message = format!("микс-снапшот /{key}: {error}");
        log::warn!("{message}");
        let _ = self.events.send(AudioEvent::Failed(message.clone()));
        self.failed_mixes.insert(key.clone(), message);
        self.mix_loading.remove(&key);
        self.active_mixes
            .retain(|active| active.path != key || active.snapshot.is_some());
    }

    fn poll_mix_reads(&mut self) {
        let mut finished = HashMap::new();
        for (path, poll) in &mut self.mix_loading {
            if let Some(result) = poll() {
                finished.insert(path.clone(), result);
            }
        }
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        for active in &self.active_mixes {
            if finished.contains_key(&active.path) && seen.insert(active.path.as_str()) {
                paths.push(active.path.clone());
            }
        }
        let mut remaining: Vec<_> = finished
            .keys()
            .filter(|path| !seen.contains(path.as_str()))
            .cloned()
            .collect();
        remaining.sort();
        paths.extend(remaining);
        for path in paths {
            self.mix_loading.remove(&path);
            let result = finished.remove(&path).expect("finished mix path exists");
            match result {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(source) => match MixSnapshot::parse(&source) {
                        Ok(snapshot) => self.loaded_mix(&path, Arc::new(snapshot)),
                        Err(error) => self.fail_mix(&path, error),
                    },
                    Err(error) => self.fail_mix(&path, format!("file must be UTF-8: {error}")),
                },
                Err(error) => self.fail_mix(&path, error),
            }
        }
    }

    fn loaded_mix(&mut self, path: &str, snapshot: Arc<MixSnapshot>) {
        self.mix_cache
            .insert(path.to_owned(), Arc::clone(&snapshot));
        self.failed_mixes.remove(path);
        let before = self.effective_group_states();
        let mut activated = Vec::new();
        let mut index = 0;
        while index < self.active_mixes.len() {
            if self.active_mixes[index].path == path && self.active_mixes[index].snapshot.is_none()
            {
                let mut active = self.active_mixes.remove(index);
                active.snapshot = Some(Arc::clone(&snapshot));
                activated.push(active);
            } else {
                index += 1;
            }
        }
        if !activated.is_empty() {
            self.active_mixes.extend(activated);
            let after = self.effective_group_states();
            self.send_group_state_changes(
                before,
                after,
                snapshot.fade_in.max(MIN_MIX_TRANSITION_SECONDS),
            );
        }
    }

    fn allocate_playback_id(&mut self) -> PlaybackId {
        let id = PlaybackId(self.next_playback_id);
        self.next_playback_id = self.next_playback_id.wrapping_add(1);
        id
    }

    fn play(&mut self, voice: VoiceId, emitter: usize, path: String, request: PlayRequest) {
        if self.voices.contains_key(&voice) || self.event_voices.contains_key(&voice) {
            return;
        }
        let metadata = self.stream_metadata.get(&path).cloned();
        let ready = if request.stream {
            metadata.is_some()
        } else {
            self.cache.contains_key(&path)
        };
        let started_at = self.clock.elapsed;
        self.voices.insert(
            voice,
            LogicalVoice {
                path: path.clone(),
                emitter,
                request,
                started_at,
                position_base_seconds: 0.0,
                metadata: metadata.clone(),
                status: if ready {
                    VoiceStatus::Virtual
                } else {
                    VoiceStatus::Loading
                },
                want_real: false,
                stop_seconds: None,
                stop_fade_sent: None,
                started_before: false,
            },
        );
        if self.failed.contains(&path) {
            self.terminal_voice(voice);
        } else if request.stream {
            if !ready {
                self.ensure_probe(&path, voice);
            }
        } else if !ready {
            self.ensure_loaded(&path);
        } else if let Some(metadata) = self.clip_metadata(&path)
            && let Some(voice) = self.voices.get_mut(&voice)
        {
            voice.metadata = Some(metadata);
        }
        if ready {
            self.try_start_immediately(voice);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn play_event(
        &mut self,
        voice: VoiceId,
        emitter: usize,
        path: String,
        event: Option<Arc<SoundEvent>>,
        volume: f32,
        fade_in: f32,
        initial_params: BTreeMap<String, f32>,
        has_position: bool,
        mix_snapshot: Option<Arc<MixSnapshot>>,
        mix_error: Option<String>,
    ) {
        if self.voices.contains_key(&voice) || self.event_voices.contains_key(&voice) {
            return;
        }
        let Some(event) = event else {
            if self.failed_events.insert(path.clone()) {
                let message = format!("звуковое событие {path} отсутствует в каталоге");
                log::warn!("{message}");
                let _ = self.events.send(AudioEvent::Failed(message));
            }
            let _ = self.events.send(AudioEvent::VoiceEnded(voice));
            self.lanes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .release(voice);
            return;
        };
        let mut params = event.parameter_defaults();
        for (name, value) in initial_params {
            self.apply_event_param(&path, &event, &mut params, &name, value);
        }
        let mut request = PlayRequest {
            group: event.group,
            volume,
            looping: event.looping,
            spatial: (has_position && event.spatial_blend > 0.0).then_some(Distances {
                min: event.min_distance,
                max: event.max_distance,
            }),
            spatial_blend: event.spatial_blend,
            reverb_send: event.reverb_send.unwrap_or(if event.spatial_blend > 0.0 {
                1.0
            } else {
                0.0
            }),
            rolloff: match event.rolloff {
                AudioRolloff::Inverse => Rolloff::Inverse,
                AudioRolloff::Linear => Rolloff::Linear,
            },
            pitch: event.pitch,
            force_mono: event.force_mono,
            fade_in,
            stream: event.stream,
        };
        if !has_position {
            request.spatial = None;
        }
        self.event_voices.insert(
            voice,
            EventVoice {
                path: path.clone(),
                event: Arc::clone(&event),
                emitter,
                request,
                params: params.clone(),
                children: HashSet::new(),
                starting: true,
                ended: false,
            },
        );
        if let Some(mix_path) = event.mix.as_ref() {
            self.begin_mix(
                MixOwner::Event(voice),
                mix_path.as_str(),
                mix_snapshot,
                mix_error,
            );
        }
        let resolved = event::resolve(
            &path,
            &event,
            &params,
            &mut self.random_state,
            &mut self.event_random_history,
        );
        for clip in resolved {
            self.start_event_child(voice, clip);
        }
        if let Some(event) = self.event_voices.get_mut(&voice) {
            event.starting = false;
        }
        if self
            .event_voices
            .get(&voice)
            .is_some_and(|event| event.children.is_empty())
        {
            self.terminal_event(voice);
        }
    }

    fn start_event_child(&mut self, parent: VoiceId, modifiers: event::ResolvedClip) {
        let Some(event) = self.event_voices.get(&parent) else {
            return;
        };
        let emitter = event.emitter;
        let params = event.params.clone();
        let request = request_for_event_clip(event.request, &modifiers, &params);
        let active_children = self
            .event_children
            .values()
            .filter(|child| child.active)
            .count();
        if active_children >= MAX_EVENT_CHILD_VOICES {
            let victim = self
                .event_children
                .iter()
                .filter(|(_, child)| child.active)
                .filter_map(|(&id, _)| {
                    let voice = self.voices.get(&id)?;
                    (!voice.request.looping).then_some((id, self.voice_gain(voice)))
                })
                .min_by(|left, right| left.1.total_cmp(&right.1));
            let Some((victim, gain)) = victim else {
                return;
            };
            if !request.looping
                && event_request_gain(
                    request,
                    emitter,
                    &self.spatial,
                    self.group_gain(request.group),
                ) < gain
            {
                return;
            }
            self.terminal_voice(victim);
        }
        let child = VoiceId::allocate();
        if let Some(event) = self.event_voices.get_mut(&parent) {
            event.children.insert(child);
        }
        self.event_children.insert(
            child,
            EventChild {
                parent,
                active: true,
                modifiers,
            },
        );
        let path = self.event_children[&child].modifiers.path.clone();
        self.play(child, emitter, path, request);
    }

    fn apply_event_param(
        &mut self,
        path: &str,
        event: &SoundEvent,
        params: &mut BTreeMap<String, f32>,
        name: &str,
        value: f32,
    ) -> bool {
        let Some(parameter) = event.parameters.get(name) else {
            self.event_param_failed(path, name, "неизвестный параметр");
            return false;
        };
        if !value.is_finite() || !(parameter.min..=parameter.max).contains(&value) {
            self.event_param_failed(path, name, "значение вне диапазона");
            return false;
        }
        params.insert(name.to_owned(), value);
        true
    }

    fn event_param_failed(&mut self, path: &str, name: &str, reason: &str) {
        let key = (path.to_owned(), name.to_owned());
        if self.failed_event_params.insert(key) {
            let message = format!("звуковое событие {path}: параметр `{name}` {reason}");
            log::warn!("{message}");
            let _ = self.events.send(AudioEvent::Failed(message));
        }
    }

    fn set_event_param(&mut self, voice: VoiceId, name: String, value: f32) {
        let Some((path, event)) = self
            .event_voices
            .get(&voice)
            .map(|event| (event.path.clone(), Arc::clone(&event.event)))
        else {
            return;
        };
        let mut params = self.event_voices[&voice].params.clone();
        if !self.apply_event_param(&path, &event, &mut params, &name, value) {
            return;
        }
        self.event_voices.get_mut(&voice).unwrap().params = params;
        self.update_event_children(voice);
    }

    fn update_event_children(&mut self, parent: VoiceId) {
        let Some((request, params, children)) = self.event_voices.get(&parent).map(|event| {
            (
                event.request,
                event.params.clone(),
                event.children.iter().copied().collect::<Vec<_>>(),
            )
        }) else {
            return;
        };
        for child in children {
            let Some(modifiers) = self
                .event_children
                .get(&child)
                .map(|child| &child.modifiers)
            else {
                continue;
            };
            let request = request_for_event_clip(request, modifiers, &params);
            let position_base_seconds = self.voices.get(&child).and_then(|voice| {
                (voice.request.pitch != request.pitch).then(|| self.position_seconds(voice))
            });
            if let Some(voice) = self.voices.get_mut(&child) {
                voice.request.volume = request.volume;
                if let Some(position_base_seconds) = position_base_seconds {
                    voice.position_base_seconds = position_base_seconds;
                    voice.started_at = self.clock.elapsed;
                }
                voice.request.pitch = request.pitch;
            }
            self.send_mixer(MixerCommand::SetVoiceVolume {
                voice: child,
                volume: request.volume,
            });
            self.send_mixer(MixerCommand::SetVoicePitch {
                voice: child,
                pitch: request.pitch,
            });
        }
    }

    fn terminal_event(&mut self, parent: VoiceId) {
        let Some(event) = self.event_voices.get_mut(&parent) else {
            return;
        };
        if event.ended {
            return;
        }
        event.ended = true;
        self.remove_mix(MixOwner::Event(parent));
        let _ = self.events.send(AudioEvent::VoiceEnded(parent));
        self.release_event_if_idle(parent);
    }

    fn stop_event(&mut self, parent: VoiceId, seconds: f32) {
        self.remove_mix(MixOwner::Event(parent));
        let children = self
            .event_voices
            .get(&parent)
            .map(|event| event.children.iter().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        if children.is_empty() {
            self.terminal_event(parent);
        } else {
            for child in children {
                self.stop(child, seconds);
            }
        }
    }

    fn release_event_if_idle(&mut self, parent: VoiceId) {
        let pending = self
            .event_children
            .values()
            .any(|child| child.parent == parent);
        if pending
            || !self
                .event_voices
                .get(&parent)
                .is_some_and(|event| event.ended)
        {
            return;
        }
        self.event_voices.remove(&parent);
        self.lanes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release(parent);
    }

    fn voice_gain(&self, voice: &LogicalVoice) -> f32 {
        let Some(metadata) = voice.metadata.as_ref() else {
            return voice.request.volume * self.group_gain(voice.request.group);
        };
        let position = self.position_frames(voice);
        let envelope = envelope_gain(&metadata.envelope, position, metadata.sample_rate);
        let emitter = self
            .spatial
            .emitter_at(voice.emitter)
            .unwrap_or_else(world_origin);
        let listener = self.spatial.listener().unwrap_or_default();
        audibility(
            listener.offset_to(emitter),
            listener.local(),
            voice.request.spatial,
            voice.request.spatial_blend,
            voice.request.rolloff,
            voice.request.volume * self.group_gain(voice.request.group) * envelope,
        )
    }

    fn stop(&mut self, id: VoiceId, seconds: f32) {
        if self.event_voices.contains_key(&id) {
            self.stop_event(id, seconds);
            return;
        }
        let Some(voice) = self.voices.get_mut(&id) else {
            return;
        };
        voice.stop_seconds = Some(seconds);
        voice.want_real = false;
        let status = voice.status;
        if matches!(
            status,
            VoiceStatus::Loading | VoiceStatus::Virtual | VoiceStatus::Opening(_)
        ) {
            self.terminal_voice(id);
        }
    }

    fn ensure_probe(&mut self, path: &str, voice: VoiceId) {
        if self.stream_probe_paths.contains_key(path) {
            return;
        }
        let playback_id = self.allocate_playback_id();
        let sent = self.stream_tx.as_ref().is_some_and(|stream| {
            stream
                .send(StreamJob::Probe {
                    playback_id,
                    voice,
                    path: path.to_owned(),
                })
                .is_ok()
        });
        if sent {
            self.stream_probe_paths.insert(path.to_owned(), playback_id);
            self.stream_probes
                .insert(playback_id, (path.to_owned(), voice));
        } else {
            self.fail(path, "поток стриминга не запущен");
        }
    }

    fn ensure_stream_open(&mut self, voice_id: VoiceId, start_frame: u64) {
        let Some(voice) = self.voices.get(&voice_id) else {
            return;
        };
        let path = voice.path.clone();
        let request = voice.request;
        let playback_id = self.allocate_playback_id();
        let sent = self.stream_tx.as_ref().is_some_and(|stream| {
            stream
                .send(StreamJob::Open {
                    playback_id,
                    voice: voice_id,
                    path: path.clone(),
                    looping: request.looping,
                    start_frame,
                })
                .is_ok()
        });
        if sent {
            self.stream_openings.insert(
                playback_id,
                OpeningStream {
                    voice: voice_id,
                    start_frame,
                },
            );
            self.voices.get_mut(&voice_id).unwrap().status = VoiceStatus::Opening(playback_id);
        } else {
            self.fail_stream_attempt(voice_id, &path, "поток стриминга не запущен");
        }
    }

    fn seek_stream(
        &mut self,
        voice_id: VoiceId,
        previous_playback_id: PlaybackId,
        start_frame: u64,
    ) -> bool {
        let Some(voice) = self.voices.get(&voice_id) else {
            return false;
        };
        let path = voice.path.clone();
        let playback_id = self.allocate_playback_id();
        let sent = self.stream_tx.as_ref().is_some_and(|stream| {
            stream
                .send(StreamJob::Seek {
                    previous_playback_id,
                    playback_id,
                    voice: voice_id,
                    path: path.clone(),
                    start_frame,
                })
                .is_ok()
        });
        if sent {
            self.stream_openings.insert(
                playback_id,
                OpeningStream {
                    voice: voice_id,
                    start_frame,
                },
            );
            self.voices.get_mut(&voice_id).unwrap().status = VoiceStatus::Opening(playback_id);
            true
        } else {
            self.fail_stream_attempt(voice_id, &path, "поток стриминга не запущен");
            false
        }
    }

    fn stream_event(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::Probed {
                playback_id,
                voice: probed_voice,
                path,
                metadata,
            } => {
                if self.stream_probes.remove(&playback_id).is_none_or(
                    |(expected_path, expected_voice)| {
                        expected_path != path || expected_voice != probed_voice
                    },
                ) {
                    return;
                }
                self.stream_probe_paths.remove(&path);
                let metadata = VoiceMetadata {
                    frames: metadata.frames,
                    sample_rate: metadata.sample_rate,
                    envelope: Arc::from(metadata.envelope),
                };
                self.stream_metadata.insert(path.clone(), metadata.clone());
                let mut waiting = Vec::new();
                for (&id, voice) in &mut self.voices {
                    if voice.path == path
                        && voice.request.stream
                        && voice.status == VoiceStatus::Loading
                    {
                        voice.metadata = Some(metadata.clone());
                        voice.status = VoiceStatus::Virtual;
                        waiting.push(id);
                    }
                }
                for id in waiting {
                    self.try_start_immediately(id);
                }
            }
            StreamEvent::Ready {
                playback_id,
                voice,
                reader,
            } => {
                let Some(opening) = self.stream_openings.remove(&playback_id) else {
                    return;
                };
                if opening.voice != voice {
                    return;
                }
                self.ready_streams.push_back(ReadyStream {
                    playback_id,
                    voice,
                    start_frame: opening.start_frame,
                    reader,
                });
                self.immediate_transitions = self.start_ready_streams(self.immediate_transitions);
            }
            StreamEvent::OpenFailed {
                playback_id,
                voice,
                path,
                message,
            } => {
                if let Some((expected_path, expected_voice)) =
                    self.stream_probes.remove(&playback_id)
                {
                    if expected_path != path || expected_voice != voice {
                        return;
                    }
                    self.stream_probe_paths.remove(&path);
                    self.fail(&path, message);
                    return;
                }
                let Some(opening) = self.stream_openings.remove(&playback_id) else {
                    return;
                };
                if opening.voice != voice
                    || !self.voices.get(&voice).is_some_and(|entry| {
                        entry.path == path && entry.status == VoiceStatus::Opening(playback_id)
                    })
                {
                    return;
                }
                self.fail_stream_attempt(voice, &path, message);
            }
            StreamEvent::Broken {
                playback_id,
                voice,
                path,
                message,
            } => {
                if self
                    .playbacks
                    .get(&playback_id)
                    .is_none_or(|playback| playback.voice != voice)
                {
                    return;
                }
                let message =
                    format!("аудиострим {path}: {message}; голос доиграет буфер и остановится");
                log::warn!("{message}");
                let _ = self.events.send(AudioEvent::Failed(message));
            }
        }
    }

    /// Запускает чтение клипа, если его нет в кеше и он не загружается и не декодируется.
    fn ensure_loaded(&mut self, path: &str) {
        if self.cache.contains_key(path)
            || self.failed.contains(path)
            || self.loading.contains_key(path)
            || self.decoding.contains(path)
        {
            return;
        }
        match (self.read)(path) {
            Ok(poll) => {
                self.loading.insert(path.to_owned(), poll);
            }
            Err(message) => self.fail(path, message),
        }
    }

    fn poll_reads(&mut self) {
        let mut finished = Vec::new();
        for (path, poll) in &mut self.loading {
            if let Some(result) = poll() {
                finished.push((path.clone(), result));
            }
        }
        for (path, result) in finished {
            self.loading.remove(&path);
            match result {
                Ok(bytes) => {
                    self.decoding.insert(path.clone());
                    if self
                        .decode_tx
                        .send(DecodeJob {
                            path: path.clone(),
                            bytes,
                        })
                        .is_err()
                    {
                        self.decoding.remove(&path);
                        self.fail(&path, "декодер остановлен");
                    }
                }
                Err(message) => self.fail(&path, message),
            }
        }
        self.poll_mix_reads();
    }

    fn decoded(&mut self, decoded: Decoded) {
        let Decoded { path, result } = decoded;
        self.decoding.remove(&path);
        let clip = match result {
            Ok(clip) => clip,
            Err(error) => return self.fail(&path, error),
        };
        if self.cache_bytes + clip.bytes() > CACHE_LIMIT_BYTES {
            return self.fail(&path, "бюджет декодированных клипов исчерпан");
        }
        self.cache_bytes += clip.bytes();
        let metadata = VoiceMetadata {
            frames: clip.frames() as u64,
            sample_rate: clip.sample_rate,
            envelope: Arc::from(clip.envelope.clone()),
        };
        let clip = Arc::new(clip);
        self.cache.insert(path.clone(), Arc::clone(&clip));
        self.stream_metadata.insert(path.clone(), metadata.clone());
        for voice in self.voices.values_mut().filter(|voice| {
            voice.path == path && !voice.request.stream && voice.status == VoiceStatus::Loading
        }) {
            voice.metadata = Some(metadata.clone());
            voice.status = VoiceStatus::Virtual;
        }
    }

    fn clip_metadata(&self, path: &str) -> Option<VoiceMetadata> {
        let clip = self.cache.get(path)?;
        Some(VoiceMetadata {
            frames: clip.frames() as u64,
            sample_rate: clip.sample_rate,
            envelope: Arc::from(clip.envelope.clone()),
        })
    }

    fn fail(&mut self, path: &str, message: impl fmt::Display) {
        let first = self.failed.insert(path.to_owned());
        if first {
            let message = format!("аудиоклип {path}: {message}; звук не будет воспроизведён");
            log::warn!("{message}");
            let _ = self.events.send(AudioEvent::Failed(message));
        }
        self.loading.remove(path);
        self.decoding.remove(path);
        let voices: Vec<_> = self
            .voices
            .iter()
            .filter_map(|(&voice, entry)| (entry.path == path).then_some(voice))
            .collect();
        for voice in voices {
            self.terminal_voice(voice);
        }
    }

    fn fail_stream_attempt(&mut self, voice: VoiceId, path: &str, message: impl fmt::Display) {
        let message = format!("аудиострим {path}: {message}; эта попытка завершена");
        log::warn!("{message}");
        let _ = self.events.send(AudioEvent::Failed(message));
        self.terminal_voice(voice);
    }

    fn terminal_voice(&mut self, voice: VoiceId) {
        let parent = self.event_children.get(&voice).map(|child| child.parent);
        let Some(entry) = self.voices.remove(&voice) else {
            return;
        };
        if let Some(playback_id) = entry.status.playback()
            && self
                .playbacks
                .get(&playback_id)
                .is_some_and(|playback| !playback.ended)
        {
            self.send_mixer(MixerCommand::Stop { playback_id });
        }
        self.stream_openings
            .retain(|_, opening| opening.voice != voice);
        self.ready_streams.retain(|ready| ready.voice != voice);
        self.terminal_slots.insert(voice, entry.emitter);
        if let Some(parent) = parent {
            if let Some(child) = self.event_children.get_mut(&voice) {
                child.active = false;
            }
            if let Some(event) = self.event_voices.get_mut(&parent) {
                event.children.remove(&voice);
                if event.children.is_empty() && !event.starting {
                    self.terminal_event(parent);
                }
            }
        } else {
            let _ = self.events.send(AudioEvent::VoiceEnded(voice));
        }
        self.release_if_idle(voice);
        self.release_event_child_if_idle(voice);
    }

    fn release_if_idle(&mut self, voice: VoiceId) {
        if self
            .playbacks
            .values()
            .any(|playback| playback.voice == voice)
        {
            return;
        }
        if self.terminal_slots.remove(&voice).is_some() {
            self.lanes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .release(voice);
        }
    }

    fn release_event_child_if_idle(&mut self, voice: VoiceId) {
        if self.voices.contains_key(&voice)
            || self
                .playbacks
                .values()
                .any(|playback| playback.voice == voice)
        {
            return;
        }
        if let Some(child) = self.event_children.remove(&voice) {
            self.release_event_if_idle(child.parent);
        }
    }

    fn device_lost(&mut self) {
        self.mixer = None;
        self.outbox.clear();
        self.group_gain_transitions = [None; 4];
        self.ready_streams.clear();
        self.playbacks.clear();
        let voices: Vec<_> = self.voices.keys().copied().collect();
        for id in voices {
            if self
                .voices
                .get(&id)
                .is_some_and(|voice| voice.stop_seconds.is_some() || self.is_finished(voice))
            {
                self.terminal_voice(id);
            } else if let Some(voice) = self.voices.get_mut(&id) {
                voice.status = if voice.metadata.is_some() {
                    VoiceStatus::Virtual
                } else {
                    VoiceStatus::Loading
                };
                voice.want_real = false;
            }
        }
        let terminal: Vec<_> = self.terminal_slots.keys().copied().collect();
        for voice in terminal {
            self.release_if_idle(voice);
            self.release_event_child_if_idle(voice);
        }
    }

    fn device_opened(&mut self, mixer: Producer<MixerCommand>) {
        self.mixer = Some(mixer);
        self.group_gain_transitions = [None; 4];
        for command in self.settings.commands() {
            self.send_mixer(command);
        }
        let base = std::array::from_fn(|index| self.base_group_state(group_from_index(index)));
        self.send_group_state_changes(base, self.effective_group_states(), 0.0);
    }

    fn send_mixer(&mut self, command: MixerCommand) {
        if self.mixer.is_none() {
            return;
        }
        self.outbox.push_back(command);
        self.flush_mixer();
    }

    /// Переносит команды из `outbox` в кольцо, пока в нём есть место.
    fn flush_mixer(&mut self) {
        if self.mixer.is_none() {
            return;
        }
        while let Some(command) = self.outbox.pop_front() {
            let playback_id = match &command {
                MixerCommand::Play { playback_id, .. }
                | MixerCommand::PlayStream { playback_id, .. } => Some(*playback_id),
                _ => None,
            };
            let result = self
                .mixer
                .as_mut()
                .expect("микшер проверен выше")
                .push(command);
            match result {
                Ok(()) => {
                    if let Some(playback_id) = playback_id {
                        let voice_id = self
                            .playbacks
                            .get(&playback_id)
                            .map(|playback| playback.voice);
                        if let Some(playback) = self.playbacks.get_mut(&playback_id)
                            && playback.location == PlaybackLocation::Starting
                        {
                            playback.location = PlaybackLocation::Real;
                        }
                        if let Some(voice_id) = voice_id
                            && let Some(voice) = self.voices.get_mut(&voice_id)
                            && voice.status == VoiceStatus::Starting(playback_id)
                        {
                            voice.status = VoiceStatus::Real(playback_id);
                        }
                    }
                }
                Err(PushError::Full(command)) => {
                    self.outbox.push_front(command);
                    break;
                }
            }
        }
    }

    fn playback_event(&mut self, event: crate::mixer::PlaybackEvent) {
        use crate::mixer::PlaybackEvent;
        let (playback_id, rejected) = match event {
            PlaybackEvent::Ended(id) => (id, false),
            PlaybackEvent::StartRejected(id) => (id, true),
        };
        let Some(playback) = self.playbacks.get_mut(&playback_id) else {
            return;
        };
        let voice_id = playback.voice;
        playback.ended = true;

        let status = self.voices.get(&voice_id).map(|voice| voice.status);
        if status.is_some_and(|status| status.playback() == Some(playback_id)) {
            if rejected {
                if self.voices[&voice_id].stop_seconds.is_some() {
                    self.terminal_voice(voice_id);
                } else if let Some(voice) = self.voices.get_mut(&voice_id) {
                    voice.status = VoiceStatus::Virtual;
                }
            } else if status == Some(VoiceStatus::Transition(playback_id)) {
                if self
                    .voices
                    .get(&voice_id)
                    .is_some_and(|voice| voice.stop_seconds.is_some() || self.is_finished(voice))
                {
                    self.terminal_voice(voice_id);
                } else if let Some(voice) = self.voices.get_mut(&voice_id) {
                    voice.status = VoiceStatus::Virtual;
                }
            } else {
                self.terminal_voice(voice_id);
            }
        }
        self.finish_playback_if_returned(playback_id);
    }

    fn playback_retired(&mut self, playback_id: PlaybackId) {
        if let Some(playback) = self.playbacks.get_mut(&playback_id) {
            playback.retired = true;
        }
        self.finish_playback_if_returned(playback_id);
    }

    fn finish_playback_if_returned(&mut self, playback_id: PlaybackId) {
        let finished = self
            .playbacks
            .get(&playback_id)
            .is_some_and(|playback| playback.ended && playback.retired);
        if finished && let Some(playback) = self.playbacks.remove(&playback_id) {
            self.release_if_idle(playback.voice);
            self.release_event_child_if_idle(playback.voice);
        }
    }

    fn tick(&mut self, now: Instant) {
        self.clock.update(now);
        if now < self.next_schedule {
            return;
        }
        self.next_schedule = now + SCHEDULE_PERIOD;
        let mut transitions = self.immediate_transitions;
        self.immediate_transitions = 0;
        self.finish_elapsed_voices();
        let listener = self.spatial.listener().unwrap_or_default();
        let candidates: Vec<_> = self
            .voices
            .iter()
            .filter_map(|(&id, voice)| {
                let metadata = voice.metadata.as_ref()?;
                if voice.stop_seconds.is_some() {
                    return None;
                }
                let position = self.position_frames(voice);
                let envelope = envelope_gain(&metadata.envelope, position, metadata.sample_rate);
                let emitter = self
                    .spatial
                    .emitter_at(voice.emitter)
                    .unwrap_or_else(world_origin);
                let gain = audibility(
                    listener.offset_to(emitter),
                    listener.local(),
                    voice.request.spatial,
                    voice.request.spatial_blend,
                    voice.request.rolloff,
                    voice.request.volume * self.group_gain(voice.request.group) * envelope,
                );
                Some(Candidate {
                    voice: id,
                    gain,
                    current: matches!(
                        voice.status,
                        VoiceStatus::Starting(_) | VoiceStatus::Real(_)
                    ),
                })
            })
            .collect();
        let selected: HashSet<_> = select(&candidates).into_iter().collect();
        for (&id, voice) in &mut self.voices {
            voice.want_real = selected.contains(&id);
        }

        let stopping: Vec<_> = self
            .voices
            .iter()
            .filter_map(|(&id, voice)| voice.stop_seconds.map(|_| id))
            .collect();
        for id in stopping {
            let Some(voice) = self.voices.get(&id) else {
                continue;
            };
            let seconds = voice.stop_seconds.unwrap_or(0.005);
            if voice.stop_fade_sent.is_some_and(|sent| seconds >= sent) {
                continue;
            }
            if seconds <= 0.005 && transitions >= MAX_TRANSITIONS_PER_TICK {
                break;
            }
            let Some(playback_id) = voice.status.playback() else {
                continue;
            };
            let is_tail = self
                .playbacks
                .get(&playback_id)
                .is_some_and(|playback| playback.location == PlaybackLocation::Tail);
            let command = if seconds <= 0.005 {
                MixerCommand::Stop { playback_id }
            } else {
                MixerCommand::FadeOut {
                    playback_id,
                    seconds,
                }
            };
            self.send_mixer(command);
            if let Some(voice) = self.voices.get_mut(&id) {
                voice.status = VoiceStatus::Stopping(playback_id);
                voice.stop_fade_sent = Some(seconds);
            }
            if !is_tail && let Some(playback) = self.playbacks.get_mut(&playback_id) {
                playback.location = PlaybackLocation::Stopping;
            }
            if seconds <= 0.005 {
                transitions += 1;
            }
        }

        transitions = self.start_ready_streams(transitions);
        let ids: Vec<_> = self.voices.keys().copied().collect();
        for id in ids {
            if transitions >= MAX_TRANSITIONS_PER_TICK {
                break;
            }
            let status = match self.voices.get(&id) {
                Some(voice) => voice.status,
                None => continue,
            };
            let want_real = self.voices.get(&id).is_some_and(|voice| voice.want_real);
            match status {
                VoiceStatus::Opening(_) if !want_real => {
                    if let Some(voice) = self.voices.get_mut(&id) {
                        voice.status = VoiceStatus::Virtual;
                    }
                }
                VoiceStatus::Real(playback_id) | VoiceStatus::Starting(playback_id)
                    if !want_real =>
                {
                    if self.tail_count() >= VOICE_SLOTS {
                        continue;
                    }
                    self.send_mixer(MixerCommand::Virtualize { playback_id });
                    if let Some(voice) = self.voices.get_mut(&id) {
                        voice.status = VoiceStatus::Transition(playback_id);
                    }
                    if let Some(playback) = self.playbacks.get_mut(&playback_id) {
                        playback.location = PlaybackLocation::Tail;
                    }
                    transitions += 1;
                }
                VoiceStatus::Virtual if want_real && self.mixer.is_some() => {
                    if transitions >= MAX_TRANSITIONS_PER_TICK
                        || self.mixer_voice_count() >= VOICE_SLOTS
                        || !self.has_playback_capacity()
                    {
                        continue;
                    }
                    let stream = self.voices[&id].request.stream;
                    if stream {
                        if self.stream_openings.len() >= MAX_STREAM_OPENS
                            || self
                                .stream_openings
                                .values()
                                .any(|opening| opening.voice == id)
                        {
                            continue;
                        }
                        let start_frame = self.position_frames(&self.voices[&id]) as u64;
                        self.ensure_stream_open(id, start_frame);
                    } else {
                        self.start_clip(id);
                    }
                    transitions += 1;
                }
                _ => {}
            }
        }
        self.flush_mixer();
    }

    fn try_start_immediately(&mut self, id: VoiceId) {
        let Some(voice) = self.voices.get(&id) else {
            return;
        };
        if voice.status != VoiceStatus::Virtual
            || voice.stop_seconds.is_some()
            || self.has_pending_immediate_stop()
        {
            return;
        }
        let Some(metadata) = &voice.metadata else {
            return;
        };
        let position = self.position_frames(voice);
        let envelope = envelope_gain(&metadata.envelope, position, metadata.sample_rate);
        let emitter = self
            .spatial
            .emitter_at(voice.emitter)
            .unwrap_or_else(world_origin);
        let listener = self.spatial.listener().unwrap_or_default();
        let gain = audibility(
            listener.offset_to(emitter),
            listener.local(),
            voice.request.spatial,
            voice.request.spatial_blend,
            voice.request.rolloff,
            voice.request.volume * self.group_gain(voice.request.group) * envelope,
        );
        if select(&[Candidate {
            voice: id,
            gain,
            current: false,
        }])
        .is_empty()
            || self.mixer.is_none()
            || self.mixer_voice_count() >= VOICE_SLOTS
            || !self.has_playback_capacity()
            || self.immediate_transitions >= MAX_TRANSITIONS_PER_TICK
        {
            return;
        }
        if voice.request.stream {
            if self.stream_openings.len() >= MAX_STREAM_OPENS
                || self
                    .stream_openings
                    .values()
                    .any(|opening| opening.voice == id)
            {
                return;
            }
            if let Some(voice) = self.voices.get_mut(&id) {
                voice.want_real = true;
            }
            self.ensure_stream_open(id, 0);
        } else {
            self.start_clip(id);
        }
        if self
            .voices
            .get(&id)
            .is_some_and(|voice| voice.status != VoiceStatus::Virtual)
        {
            self.immediate_transitions += 1;
        }
    }

    fn has_pending_immediate_stop(&self) -> bool {
        self.voices.values().any(|voice| {
            voice.status.playback().is_some()
                && voice.stop_seconds.is_some_and(|seconds| {
                    seconds <= 0.005 && !voice.stop_fade_sent.is_some_and(|sent| seconds >= sent)
                })
        })
    }

    fn start_ready_streams(&mut self, mut transitions: usize) -> usize {
        while transitions < MAX_TRANSITIONS_PER_TICK {
            let Some(ready) = self.ready_streams.pop_front() else {
                break;
            };
            let matches = self.voices.get(&ready.voice).is_some_and(|voice| {
                voice.status == VoiceStatus::Opening(ready.playback_id) && voice.want_real
            });
            if !matches || self.mixer.is_none() {
                if let Some(voice) = self.voices.get_mut(&ready.voice)
                    && voice.status == VoiceStatus::Opening(ready.playback_id)
                {
                    voice.status = VoiceStatus::Virtual;
                }
                continue;
            }
            if self.mixer_voice_count() >= VOICE_SLOTS || !self.has_playback_capacity() {
                self.ready_streams.push_front(ready);
                break;
            }
            let current = self.position_frames(&self.voices[&ready.voice]);
            let initial_zero_start = {
                let voice = &self.voices[&ready.voice];
                !voice.started_before && ready.start_frame == 0
            };
            if self.is_finished(&self.voices[&ready.voice]) && !initial_zero_start {
                self.terminal_voice(ready.voice);
                continue;
            }
            let start = ready.start_frame;
            let duration = self.voices[&ready.voice]
                .metadata
                .as_ref()
                .map_or(0, |metadata| metadata.frames);
            let delta = if initial_zero_start {
                0
            } else if self.voices[&ready.voice].request.looping && duration > 0 {
                ((current as u64 % duration) + duration - start % duration) % duration
            } else {
                (current as u64).saturating_sub(start)
            };
            let mut ready = ready;
            if delta > 0 && !ready.reader.discard_frames(delta) {
                self.seek_stream(ready.voice, ready.playback_id, current as u64);
                transitions += 1;
                continue;
            }
            let (request, emitter) = {
                let voice = self
                    .voices
                    .get_mut(&ready.voice)
                    .expect("голос проверен выше");
                let mut request = voice.request;
                request.fade_in = if voice.started_before {
                    0.005
                } else {
                    request.fade_in
                };
                voice.started_before = true;
                if initial_zero_start {
                    voice.started_at = self.clock.elapsed;
                    voice.position_base_seconds = 0.0;
                }
                voice.status = VoiceStatus::Starting(ready.playback_id);
                (request, voice.emitter)
            };
            self.playbacks.insert(
                ready.playback_id,
                Playback {
                    voice: ready.voice,
                    location: PlaybackLocation::Starting,
                    ended: false,
                    retired: false,
                },
            );
            self.send_mixer(MixerCommand::PlayStream {
                voice: ready.voice,
                playback_id: ready.playback_id,
                emitter,
                stream: ready.reader,
                request,
            });
            transitions += 1;
        }
        transitions
    }

    fn start_clip(&mut self, voice_id: VoiceId) {
        let Some(voice) = self.voices.get(&voice_id) else {
            return;
        };
        let path = voice.path.clone();
        let position = self.position_frames(voice);
        let mut request = voice.request;
        request.fade_in = if voice.started_before {
            0.005
        } else {
            request.fade_in
        };
        let emitter = voice.emitter;
        let Some(clip) = self.cache.get(&path).cloned() else {
            return;
        };
        let playback_id = self.allocate_playback_id();
        let start_frame = position.max(0.0).min(u64::MAX as f64) as u64;
        if let Some(voice) = self.voices.get_mut(&voice_id) {
            voice.started_before = true;
            voice.status = VoiceStatus::Starting(playback_id);
        }
        self.playbacks.insert(
            playback_id,
            Playback {
                voice: voice_id,
                location: PlaybackLocation::Starting,
                ended: false,
                retired: true,
            },
        );
        self.send_mixer(MixerCommand::Play {
            voice: voice_id,
            playback_id,
            emitter,
            clip,
            request,
            start_frame,
        });
    }

    fn finish_elapsed_voices(&mut self) {
        let ids: Vec<_> = self
            .voices
            .iter()
            .filter_map(|(&id, voice)| self.is_finished(voice).then_some(id))
            .collect();
        for id in ids {
            let status = self.voices[&id].status;
            match status {
                VoiceStatus::Virtual | VoiceStatus::Loading | VoiceStatus::Opening(_) => {
                    self.terminal_voice(id);
                }
                VoiceStatus::Real(_)
                | VoiceStatus::Starting(_)
                | VoiceStatus::Transition(_)
                | VoiceStatus::Stopping(_) => {}
            }
        }
    }

    fn is_finished(&self, voice: &LogicalVoice) -> bool {
        let Some(metadata) = &voice.metadata else {
            return false;
        };
        if metadata.frames == 0 {
            return true;
        }
        if !voice.started_before {
            return false;
        }
        !voice.request.looping && self.position_frames(voice) >= metadata.frames as f64
    }

    fn position_frames(&self, voice: &LogicalVoice) -> f64 {
        let Some(metadata) = &voice.metadata else {
            return 0.0;
        };
        let position = self.position_seconds(voice) * f64::from(metadata.sample_rate);
        if voice.request.looping && metadata.frames > 0 {
            position % metadata.frames as f64
        } else {
            position.min(metadata.frames as f64)
        }
    }

    fn position_seconds(&self, voice: &LogicalVoice) -> f64 {
        let elapsed = self
            .clock
            .elapsed
            .saturating_sub(voice.started_at)
            .as_secs_f64();
        let pitch = if voice.request.pitch.is_finite() && voice.request.pitch > 0.0 {
            f64::from(voice.request.pitch)
        } else {
            1.0
        };
        voice.position_base_seconds + elapsed * pitch
    }

    fn mixer_voice_count(&self) -> usize {
        self.playbacks
            .values()
            .filter(|playback| {
                !playback.ended
                    && matches!(
                        playback.location,
                        PlaybackLocation::Starting
                            | PlaybackLocation::Real
                            | PlaybackLocation::Stopping
                    )
            })
            .count()
    }

    fn tail_count(&self) -> usize {
        self.playbacks
            .values()
            .filter(|playback| !playback.ended && playback.location == PlaybackLocation::Tail)
            .count()
    }

    /// Keeps callback attempts within the retired-stream capacity until both return events arrive.
    fn has_playback_capacity(&self) -> bool {
        self.playbacks.len() < RETIRED_CAPACITY
    }

    fn next_schedule_in(&self, now: Instant) -> Option<Duration> {
        (!self.voices.is_empty()).then(|| self.next_schedule.saturating_duration_since(now))
    }

    fn has_work(&self) -> bool {
        !self.voices.is_empty()
            || !self.loading.is_empty()
            || !self.mix_loading.is_empty()
            || !self.decoding.is_empty()
            || !self.stream_probes.is_empty()
            || !self.stream_openings.is_empty()
            || !self.ready_streams.is_empty()
            || self.mixer.is_some()
    }
}

/// Открытие выходного устройства: получает концы колец и сигналы callback-а, возвращает владельца потока.
#[cfg(feature = "device")]
type OpenOutput<O> = Box<dyn FnMut(Channels, Signals) -> Result<O, String>>;

/// Выходное устройство: открытие, потеря и повторные попытки. Открытие передаётся замыканием,
/// поэтому тесты подменяют устройство, а время приходит аргументом.
#[cfg(feature = "device")]
struct Device<O> {
    /// `None`, если вывод отключён (`output: false`): попыток нет.
    open: Option<OpenOutput<O>>,
    /// Открытое устройство. Дроп `output` останавливает callback.
    active: Option<Active<O>>,
    reconnect: Reconnect,
    /// Эпизод потери или отказа уже сообщён `Failed`; сбрасывается, когда открытый поток отработал.
    reported: bool,
    events: Sender<AudioEvent>,
}

#[cfg(feature = "device")]
struct Active<O> {
    output: O,
    signals: Signals,
    ended: Consumer<crate::mixer::PlaybackEvent>,
    retired: Consumer<RetiredStream>,
}

#[cfg(feature = "device")]
impl<O> Device<O> {
    fn new(open: Option<OpenOutput<O>>, events: Sender<AudioEvent>, now: Instant) -> Self {
        let mut reconnect = Reconnect::default();
        if open.is_some() {
            reconnect.schedule(now);
        }
        Self {
            open,
            active: None,
            reconnect,
            reported: false,
            events,
        }
    }

    /// Сколько ждать до следующей попытки открытия; `None`, если устройство открыто или попытка не запланирована.
    fn retry_in(&self, now: Instant) -> Option<Duration> {
        if self.active.is_some() {
            return None;
        }
        self.reconnect.wait(now)
    }

    /// Проверяет сигналы callback-а и открывает устройство, когда пришло время попытки.
    fn poll(&mut self, now: Instant, core: &mut Core) {
        let (lost, alive) = self.active.as_ref().map_or((false, false), |active| {
            (
                active.signals.lost.load(Ordering::Acquire),
                active.signals.alive.load(Ordering::Acquire),
            )
        });
        if lost {
            self.lose(now, core);
        } else if alive {
            self.reconnect.alive();
            self.reported = false;
        }
        if self.active.is_none() && self.reconnect.due(now) {
            self.attempt(now, core);
        }
    }

    /// Переносит завершённые голоса и освобождает кольца стрим-голосов. Кольцо `retired`
    /// освобождается здесь, а не в callback.
    fn drain(&mut self, core: &mut Core) {
        if let Some(active) = self.active.as_mut() {
            drain_rings(&mut active.ended, &mut active.retired, core);
        }
    }

    fn lose(&mut self, now: Instant, core: &mut Core) {
        let Some(Active {
            output,
            mut ended,
            mut retired,
            ..
        }) = self.active.take()
        else {
            return;
        };
        // Сначала останавливаем поток: после этого callback не пишет в кольца.
        drop(output);
        drain_rings(&mut ended, &mut retired, core);
        core.device_lost();
        self.reconnect.schedule(now);
        self.report("устройство вывода потеряно; звук вернётся автоматически".to_owned());
    }

    fn attempt(&mut self, now: Instant, core: &mut Core) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let (mixer_tx, commands) = RingBuffer::new(MIXER_CAPACITY);
        let (ended_tx, ended) = RingBuffer::new(mixer::ENDED_CAPACITY);
        let (retired_tx, retired) = RingBuffer::new(RETIRED_CAPACITY);
        let signals = Signals::default();
        let channels = Channels {
            commands,
            ended: ended_tx,
            retired: retired_tx,
        };
        match open(channels, signals.clone()) {
            Ok(output) => {
                self.reconnect.opened();
                self.active = Some(Active {
                    output,
                    signals,
                    ended,
                    retired,
                });
                core.device_opened(mixer_tx);
                log::info!("звук: устройство вывода открыто");
            }
            Err(error) => {
                self.reconnect.failed(now);
                self.report(format!(
                    "звук отключён: {error}; попытки открыть устройство продолжатся автоматически"
                ));
            }
        }
    }

    /// Сообщает об эпизоде один раз; повторные неудачи попадают только в журнал.
    fn report(&mut self, message: String) {
        if self.reported {
            log::debug!("{message}");
            return;
        }
        self.reported = true;
        log::warn!("{message}");
        let _ = self.events.send(AudioEvent::Failed(message));
    }
}

#[cfg(feature = "device")]
fn drain_rings(
    ended: &mut Consumer<crate::mixer::PlaybackEvent>,
    retired: &mut Consumer<RetiredStream>,
    core: &mut Core,
) {
    while let Ok(reader) = retired.pop() {
        core.playback_retired(reader.playback_id);
        drop(reader.reader);
    }
    while let Ok(event) = ended.pop() {
        core.playback_event(event);
    }
}

fn decode_loop(jobs: Receiver<DecodeJob>, results: Sender<Decoded>, cancel: &AtomicBool) {
    for DecodeJob { path, bytes } in jobs {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let extension = Path::new(&path)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_owned();
        let result = decode(&extension, &bytes, cancel);
        if matches!(result, Err(DecodeError::Cancelled)) {
            break;
        }
        if results.send(Decoded { path, result }).is_err() {
            break;
        }
    }
}

/// Диапазоны файла ресурсов для потока стриминга; ожидание блокирует только этот поток.
struct ResourceBytes {
    resources: ResourceHandle,
    path: String,
    len: u64,
}

impl ByteSource for ResourceBytes {
    fn size(&self) -> u64 {
        self.len
    }

    fn read(&mut self, range: Range<u64>) -> Result<Vec<u8>, String> {
        self.resources
            .read_range(&self.path, range)
            .and_then(|request| request.wait())
            .map_err(|error| error.to_string())
    }
}

fn stream_source(resources: Option<ResourceHandle>) -> OpenSource {
    match resources {
        Some(resources) => Box::new(move |path: &str| {
            let stat = resources
                .stat(path)
                .and_then(|request| request.wait())
                .map_err(|error| error.to_string())?;
            Ok(Box::new(ResourceBytes {
                resources: resources.clone(),
                path: path.to_owned(),
                len: stat.size,
            }) as Box<dyn ByteSource>)
        }),
        None => Box::new(|_path: &str| Err("ресурсы проекта не подключены".to_owned())),
    }
}

fn read_source(resources: Option<ResourceHandle>, max_bytes: u64) -> ReadSource {
    match resources {
        Some(resources) => Box::new(move |path: &str| {
            let mut stat = resources.stat(path).map_err(|error| error.to_string())?;
            let size = move || match stat.try_receive() {
                Ok(None) => None,
                Ok(Some(stat)) => Some(Ok(stat.size)),
                Err(error) => Some(Err(error.to_string())),
            };
            let reader = resources.clone();
            let path = path.to_owned();
            let read = move || {
                reader
                    .read_all(&path)
                    .map(poll_request)
                    .map_err(|error| error.to_string())
            };
            Ok(guarded_read(size, read, max_bytes))
        }),
        None => Box::new(|_path: &str| Err("ресурсы проекта не подключены".to_owned())),
    }
}

/// Чтение клипа в два шага: сначала размер, затем байты. Файл больше [`MAX_CLIP_FILE_BYTES`]
/// отклоняется до чтения, чтобы не держать в памяти заведомо отвергаемые байты.
fn guarded_read(
    mut size: impl FnMut() -> Option<Result<u64, String>> + 'static,
    start_read: impl FnOnce() -> Result<ReadPoll, String> + 'static,
    max_bytes: u64,
) -> ReadPoll {
    let mut start_read = Some(start_read);
    let mut read: Option<ReadPoll> = None;
    Box::new(move || {
        if let Some(poll) = read.as_mut() {
            return poll();
        }
        let size = match size() {
            None => return None,
            Some(Err(message)) => return Some(Err(message)),
            Some(Ok(size)) => size,
        };
        if size > max_bytes {
            return Some(Err(format!(
                "файл {size} байт больше лимита {max_bytes} байт"
            )));
        }
        // Чтение стартует один раз: после этого ветка `read` выше обрабатывает все опросы.
        let start = start_read.take()?;
        match start() {
            Ok(poll) => {
                read = Some(poll);
                None
            }
            Err(message) => Some(Err(message)),
        }
    })
}

fn poll_request(mut request: ResourceRequest<Vec<u8>>) -> ReadPoll {
    Box::new(move || match request.try_receive() {
        Ok(None) => None,
        Ok(Some(bytes)) => Some(Ok(bytes)),
        Err(error) => Some(Err(error.to_string())),
    })
}

#[cfg(feature = "device")]
fn steam_simulator_factory(
    context: Arc<steam::backend::SteamContext>,
) -> acoustics::SimulatorFactory {
    Box::new(move |sample_rate, generation| {
        steam::simulation::SteamSimulator::new(Arc::clone(&context), sample_rate, generation)
            .map(|simulator| Box::new(simulator) as Box<dyn acoustics::AcousticSimulator>)
    })
}

/// Reads `.rveacoustic` materials for `rve-acoustics`; blocking is fine off the callback.
#[cfg(feature = "device")]
fn acoustic_material_loader(resources: Option<ResourceHandle>) -> acoustics::MaterialLoader {
    Box::new(move |path: &str| {
        let resources = resources
            .as_ref()
            .ok_or_else(|| "ресурсы проекта не подключены".to_owned())?;
        let bytes = resources
            .read_all(path)
            .and_then(|request| request.wait())
            .map_err(|error| error.to_string())?;
        if bytes.len() > engine_scene::MAX_ACOUSTIC_MATERIAL_BYTES {
            return Err(format!(
                "файл больше {} байт",
                engine_scene::MAX_ACOUSTIC_MATERIAL_BYTES
            ));
        }
        let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
        engine_scene::AcousticMaterialAsset::parse(format!("/{path}"), &text)
            .map_err(|error| error.to_string())
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn steam_audio_test_guard() -> std::sync::MutexGuard<'static, ()> {
    // Parallel native SDK tests intermittently returned unoccluded direct output or an empty
    // reflection IR from independent contexts; keep the ignored Steam Audio tests deterministic.
    static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    GATE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
