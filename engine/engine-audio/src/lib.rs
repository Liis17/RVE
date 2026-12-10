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

pub mod bridge;
pub mod decode;
mod effects;
pub mod mixer;
#[cfg(feature = "device")]
pub mod output;
pub mod prepared;
pub mod stream;
pub mod virtual_voices;

pub use bridge::AudioBridge;
pub use decode::{Clip, DecodeError};
pub use mixer::{Distances, PlayRequest, Rolloff};
pub use virtual_voices::MAX_VIRTUAL_VOICES;

use decode::{MAX_CLIP_FILE_BYTES, decode};
use engine_resources::{ResourceHandle, ResourceRequest};
use engine_scene::{AudioGroup, AudioGroupEffects, VoiceId};
use flume::Selector;
use flume::{Receiver, Sender, TrySendError};
#[cfg(feature = "device")]
use mixer::RetiredStream;
use mixer::{MixerCommand, RETIRED_CAPACITY, Spatial, VOICE_SLOTS};
#[cfg(feature = "device")]
use output::{Channels, Reconnect, Signals};
#[cfg(feature = "device")]
use rtrb::{Consumer, RingBuffer};
use rtrb::{Producer, PushError};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// Кольцо команд микшера (поток `rve-audio` → callback).
const MIXER_CAPACITY: usize = 1024;

#[derive(Clone, Debug, Default)]
pub struct AudioConfig {
    /// Ресурсы проекта для чтения клипов. Без них клипы не загружаются.
    pub resources: Option<ResourceHandle>,
    /// Открывать устройство вывода. `false` — микширование без звука (CI, тесты).
    pub output: bool,
    /// Сводить весь вывод к моно (настройка проекта `mono_output`).
    pub mono_output: bool,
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
    Stop(VoiceId),
    FadeOut {
        voice: VoiceId,
        seconds: f32,
    },
    StopAll,
    SetPaused(bool),
    SetMonoOutput(bool),
    SetVoiceVolume {
        voice: VoiceId,
        volume: f32,
    },
    SetGroupVolume {
        group: AudioGroup,
        volume: f32,
    },
    SetGroupEffects {
        group: AudioGroup,
        effects: AudioGroupEffects,
    },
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
}

impl Lanes {
    /// Выделяет слот излучателя, не вытесняя уже живой логический голос.
    fn allocate(&mut self, voice: VoiceId) -> Result<usize, AudioError> {
        if self.slots.iter().flatten().any(|slot| slot.voice == voice) {
            return Err(AudioError::NoFreeVoice);
        }
        let index = self
            .slots
            .iter()
            .position(Option::is_none)
            .ok_or(AudioError::NoFreeVoice)?;
        self.slots[index] = Some(LaneSlot { voice });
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
        self.start(voice, path, request, Some(position))
    }

    fn start(
        &self,
        voice: VoiceId,
        path: &str,
        request: PlayRequest,
        position: Option<[f32; 3]>,
    ) -> Result<(), AudioError> {
        let mut lanes = self.locked();
        let emitter = lanes.allocate(voice)?;
        if let Some(position) = position {
            self.spatial.set_emitter(emitter, position);
        }
        let sent = self.send(Command::Play {
            voice,
            emitter,
            path: path.to_owned(),
            request,
        });
        if sent.is_err() {
            lanes.rollback(emitter, voice);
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

    pub fn set_voice_volume(&self, voice: VoiceId, volume: f32) -> Result<(), AudioError> {
        self.send(Command::SetVoiceVolume { voice, volume })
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
        let lanes = self.locked();
        if let Some(emitter) = lanes.slot_of(voice) {
            self.spatial.set_emitter(emitter, position);
        }
    }

    /// Пишет позицию, правую и переднюю оси слушателя.
    pub fn set_listener(&self, position: [f32; 3], right: [f32; 3], forward: [f32; 3]) {
        self.spatial.set_listener(position, right, forward);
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
}

/// Поток `rve-audio`. Создаётся вместе с [`AudioHandle`], запускается через [`AudioEngine::run`].
pub struct AudioEngine {
    config: AudioConfig,
    commands: Receiver<Command>,
    events_tx: Sender<AudioEvent>,
    lanes: Arc<Mutex<Lanes>>,
    spatial: Arc<Spatial>,
    stopping: Arc<AtomicBool>,
}

impl AudioEngine {
    pub fn new(config: AudioConfig) -> (Self, AudioHandle) {
        let (command_tx, commands) = flume::bounded(COMMAND_CAPACITY);
        let (events_tx, events_rx) = flume::unbounded();
        let lanes = Arc::new(Mutex::new(Lanes::default()));
        let spatial = Arc::new(Spatial::new());
        let stopping = Arc::new(AtomicBool::new(false));
        let handle = AudioHandle {
            commands: command_tx,
            events: events_rx,
            lanes: Arc::clone(&lanes),
            spatial: Arc::clone(&spatial),
            stopping: Arc::clone(&stopping),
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
        } = self;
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

        let read = read_source(config.resources);
        // Открытие устройства передаётся замыканием: тесты подставляют своё.
        #[cfg(feature = "device")]
        let open: Option<OpenOutput<output::Output>> = config.output.then(|| {
            let spatial = Arc::clone(&spatial);
            Box::new(move |channels: Channels, signals: Signals| {
                output::open_device(channels, Arc::clone(&spatial), signals)
            }) as OpenOutput<output::Output>
        });

        let now = Instant::now();
        let mut core = Core::new(
            lanes,
            spatial,
            read,
            events_tx.clone(),
            decode_tx,
            streamer.is_ok().then_some(stream_tx),
            now,
        );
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
    metadata: Option<VoiceMetadata>,
    status: VoiceStatus,
    want_real: bool,
    stop_seconds: Option<f32>,
    stop_fade_sent: Option<f32>,
    started_before: bool,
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
    loading: HashMap<String, ReadPoll>,
    decoding: HashSet<String>,
    cache: HashMap<String, Arc<Clip>>,
    cache_bytes: usize,
    failed: HashSet<String>,
    voices: HashMap<VoiceId, LogicalVoice>,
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
    volumes: Vec<(AudioGroup, f32)>,
    effects: Vec<(AudioGroup, AudioGroupEffects)>,
}

impl MixerSettings {
    fn group_gain(&self, group: AudioGroup) -> f32 {
        let volume = |group| {
            self.volumes
                .iter()
                .find_map(|&(entry, value)| (entry == group).then_some(value))
                .unwrap_or(1.0)
        };
        volume(AudioGroup::Master) * volume(group)
    }

    fn commands(&self) -> Vec<MixerCommand> {
        let mut commands = vec![
            MixerCommand::SetPaused(self.paused),
            MixerCommand::SetMonoOutput(self.mono),
        ];
        commands.extend(
            self.volumes
                .iter()
                .map(|&(group, volume)| MixerCommand::SetGroupVolume { group, volume }),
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

impl Core {
    fn new(
        lanes: Arc<Mutex<Lanes>>,
        spatial: Arc<Spatial>,
        read: ReadSource,
        events: Sender<AudioEvent>,
        decode_tx: Sender<DecodeJob>,
        stream_tx: Option<Sender<StreamJob>>,
        now: Instant,
    ) -> Self {
        Self {
            lanes,
            spatial,
            read,
            loading: HashMap::new(),
            decoding: HashSet::new(),
            cache: HashMap::new(),
            cache_bytes: 0,
            failed: HashSet::new(),
            voices: HashMap::new(),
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
            Command::Stop(voice) => self.stop(voice, 0.005),
            Command::FadeOut { voice, seconds } => {
                self.stop(voice, seconds.max(0.005));
            }
            Command::StopAll => {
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
            Command::SetVoiceVolume { voice, volume } => {
                if let Some(voice) = self.voices.get_mut(&voice) {
                    voice.request.volume = volume;
                }
                self.send_mixer(MixerCommand::SetVoiceVolume { voice, volume });
            }
            Command::SetGroupVolume { group, volume } => {
                remember(&mut self.settings.volumes, group, volume);
                self.send_mixer(MixerCommand::SetGroupVolume { group, volume });
            }
            Command::SetGroupEffects { group, effects } => {
                remember(&mut self.settings.effects, group, effects);
                self.send_mixer(MixerCommand::SetGroupEffects { group, effects });
            }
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

    fn allocate_playback_id(&mut self) -> PlaybackId {
        let id = PlaybackId(self.next_playback_id);
        self.next_playback_id = self.next_playback_id.wrapping_add(1);
        id
    }

    fn play(&mut self, voice: VoiceId, emitter: usize, path: String, request: PlayRequest) {
        if self.voices.contains_key(&voice) {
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

    fn stop(&mut self, id: VoiceId, seconds: f32) {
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
        let _ = self.events.send(AudioEvent::VoiceEnded(voice));
        self.release_if_idle(voice);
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

    fn device_lost(&mut self) {
        self.mixer = None;
        self.outbox.clear();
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
        }
    }

    fn device_opened(&mut self, mixer: Producer<MixerCommand>) {
        self.mixer = Some(mixer);
        for command in self.settings.commands() {
            self.send_mixer(command);
        }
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
        let listener = self
            .spatial
            .listener()
            .unwrap_or(([0.0; 3], [0.0; 3], [0.0; 3]));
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
                let emitter = self.spatial.emitter(voice.emitter).unwrap_or([0.0; 3]);
                let gain = audibility(
                    emitter,
                    listener,
                    voice.request.spatial,
                    voice.request.spatial_blend,
                    voice.request.rolloff,
                    voice.request.volume * self.settings.group_gain(voice.request.group) * envelope,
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
        let emitter = self.spatial.emitter(voice.emitter).unwrap_or([0.0; 3]);
        let listener = self
            .spatial
            .listener()
            .unwrap_or(([0.0; 3], [0.0; 3], [0.0; 3]));
        let gain = audibility(
            emitter,
            listener,
            voice.request.spatial,
            voice.request.spatial_blend,
            voice.request.rolloff,
            voice.request.volume * self.settings.group_gain(voice.request.group) * envelope,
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
        let position = elapsed * f64::from(metadata.sample_rate) * pitch;
        if voice.request.looping && metadata.frames > 0 {
            position % metadata.frames as f64
        } else {
            position.min(metadata.frames as f64)
        }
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

fn read_source(resources: Option<ResourceHandle>) -> ReadSource {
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
            Ok(guarded_read(size, read))
        }),
        None => Box::new(|_path: &str| Err("ресурсы проекта не подключены".to_owned())),
    }
}

/// Чтение клипа в два шага: сначала размер, затем байты. Файл больше [`MAX_CLIP_FILE_BYTES`]
/// отклоняется до чтения, чтобы не держать в памяти заведомо отвергаемые байты.
fn guarded_read(
    mut size: impl FnMut() -> Option<Result<u64, String>> + 'static,
    start_read: impl FnOnce() -> Result<ReadPoll, String> + 'static,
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
        if size > MAX_CLIP_FILE_BYTES {
            return Some(Err(format!(
                "файл {size} байт больше лимита {MAX_CLIP_FILE_BYTES} байт"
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

#[cfg(test)]
mod tests;

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
