//! Микшер голосов без устройства: фиксированный пул, линейный ресемплинг, затухание,
//! constant-power панорама, группы громкости с эффектами шины, fade-in и fade-out.
//!
//! Всё, что вызывается из audio callback ([`Mixer::apply`], [`Mixer::render`]), не выделяет
//! память, не берёт блокировок и не освобождает клипы: голос держит `Arc<Clip>`, а кеш
//! загрузчика хранит ту же ссылку. Кольцо стрим-голоса возвращается потоку `rve-audio`
//! через [`Mixer::drain_retired`]. Граница с потоком `rve-audio` — SPSC-кольца `rtrb`.

use crate::acoustic::{
    ACOUSTIC_BLOCK_FRAMES, ACOUSTIC_DSP_SLOTS, AcousticBackend, DirectParams,
    MAX_STEAM_AUDIO_VOICES, ReverbIr, Spatializer,
};
use crate::decode::Clip;
use crate::effects::Bus;
use crate::stream::{Frame, PlaybackId, Pull, StreamReader};
use crate::virtual_voices::{MAX_TRANSITIONS_PER_TICK, MAX_VIRTUAL_VOICES};
use engine_scene::{AudioGroup, AudioGroupEffects, VoiceId, WorldPosition};
use std::f32::consts::FRAC_PI_4;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex, PoisonError};

/// Число голосов, одновременно звучащих в callback.
pub const VOICE_SLOTS: usize = 64;
/// Длина блока внутреннего микширования в кадрах.
const BLOCK_FRAMES: usize = 256;
/// Длительность fade-out при остановке голоса и наименьшее затухание по запросу.
const FADE_SECONDS: f32 = 0.005;
/// Виртуализированные голоса затухают здесь, не занимая слоты микшера.
const TAIL_SLOTS: usize = VOICE_SLOTS;
/// Излучатель затухающего хвоста заморожен и больше не читается.
const NO_EMITTER: usize = usize::MAX;
/// Стрим-голоса, которые callback держит до возврата потоку `rve-audio`.
pub const RETIRED_CAPACITY: usize = VOICE_SLOTS + TAIL_SLOTS;
const GROUPS: usize = 4;
/// Сколько раз callback перечитывает позицию, пока писатель её меняет; дальше берётся прежняя.
const SEQ_READ_ATTEMPTS: usize = 4;
/// An existing acoustic voice stays selected until a newcomer is 10% louder, avoiding threshold churn.
const ACOUSTIC_SELECTION_HYSTERESIS: f32 = 0.10;
/// Очередь завершённых попыток, которую callback держит, пока кольцо к потоку `rve-audio` полно.
/// Core ограничивает незавершённые попытки ёмкостью пула возврата; здесь остаётся запас на две
/// волны голосов и переходы, не выделяя память и не блокируя callback.
pub const ENDED_CAPACITY: usize = (VOICE_SLOTS + TAIL_SLOTS) * 2 + MAX_TRANSITIONS_PER_TICK * 2;

/// Расстояния пространственного голоса: полная громкость до `min`, тишина от `max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Distances {
    pub min: f32,
    pub max: f32,
}

/// Кривая затухания пространственного голоса.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rolloff {
    /// `(min/d)·(max−d)/(max−min)`: прежняя кривая, по умолчанию для совместимости.
    #[default]
    Inverse,
    /// Линейно: 1 на `min`, 0 на `max`.
    Linear,
}

/// Параметры запуска голоса.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayRequest {
    pub group: AudioGroup,
    pub volume: f32,
    pub looping: bool,
    /// Дистанции пространственного голоса; `None` — 2D-звук без затухания и панорамы.
    pub spatial: Option<Distances>,
    /// Доля 3D-микширования `0..=1` при заданных `spatial`: `0` — 2D, `1` — полностью 3D.
    pub spatial_blend: f32,
    /// Share of the spatial signal sent to the acoustic reverb bus, `0..=1`.
    pub reverb_send: f32,
    pub rolloff: Rolloff,
    /// Множитель скорости воспроизведения (и высоты тона), конечный и больше нуля.
    pub pitch: f32,
    /// Сводит стерео-клип к моно до панорамы.
    pub force_mono: bool,
    /// Плавное появление в секундах; `0` — сразу на полной громкости.
    pub fade_in: f32,
    /// Декодировать по частям в потоке стриминга вместо загрузки клипа в кеш.
    pub stream: bool,
}

/// Команды от потока `rve-audio` к callback.
#[derive(Debug)]
pub(crate) enum MixerCommand {
    Play {
        voice: VoiceId,
        playback_id: PlaybackId,
        emitter: usize,
        clip: Arc<Clip>,
        request: PlayRequest,
        start_frame: u64,
    },
    /// Стрим-голос: кольцо уже заполнено потоком стриминга.
    PlayStream {
        voice: VoiceId,
        playback_id: PlaybackId,
        emitter: usize,
        stream: StreamReader,
        request: PlayRequest,
    },
    /// Убирает текущую попытку из голосового пула и затухает в пуле хвостов.
    Virtualize {
        playback_id: PlaybackId,
    },
    Stop {
        playback_id: PlaybackId,
    },
    /// Остановка с затуханием `seconds`; короче [`FADE_SECONDS`] — как `Stop`.
    FadeOut {
        playback_id: PlaybackId,
        seconds: f32,
    },
    SetPaused(bool),
    SetVoiceVolume {
        voice: VoiceId,
        volume: f32,
    },
    SetVoicePitch {
        voice: VoiceId,
        pitch: f32,
    },
    SetGroupVolume {
        group: AudioGroup,
        volume: f32,
    },
    /// Восстанавливает громкость при открытии устройства без рампы.
    SetGroupVolumeImmediate {
        group: AudioGroup,
        volume: f32,
    },
    /// Меняет эффективную громкость и эффекты группы с рампой в сэмплах.
    SetGroupState {
        group: AudioGroup,
        volume: f32,
        effects: AudioGroupEffects,
        fade_seconds: f32,
    },
    /// Сводит весь вывод к моно; применяется к следующему блоку.
    SetMonoOutput(bool),
    SetSpatializer(Spatializer),
    /// Фильтры и реверберация шины группы; `Master` обрабатывает общую сумму.
    SetGroupEffects {
        group: AudioGroup,
        effects: AudioGroupEffects,
    },
}

pub(crate) struct RetiredStream {
    pub playback_id: PlaybackId,
    pub reader: StreamReader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackEvent {
    Ended(PlaybackId),
    StartRejected(PlaybackId),
}

/// Позиция, правая и передняя оси слушателя относительно выбранного начала координат.
pub(crate) type Listener = ([f32; 3], [f32; 3], [f32; 3]);

/// Слушатель с точной мировой позицией.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WorldListener {
    pub position: WorldPosition,
    pub right: [f32; 3],
    pub forward: [f32; 3],
}

impl WorldListener {
    /// Слушатель в координатах относительно `origin`.
    pub fn at(&self, origin: WorldPosition) -> Listener {
        (offset_from(self.position, origin), self.right, self.forward)
    }

    /// Слушатель в начале собственных координат: пара к [`Self::offset_to`].
    pub fn local(&self) -> Listener {
        ([0.0; 3], self.right, self.forward)
    }

    pub fn offset_to(&self, emitter: WorldPosition) -> [f32; 3] {
        offset_from(emitter, self.position)
    }
}

impl Default for WorldListener {
    fn default() -> Self {
        Self {
            position: world_origin(),
            right: [0.0; 3],
            forward: [0.0; 3],
        }
    }
}

pub(crate) fn world_origin() -> WorldPosition {
    WorldPosition::from_parts([0; 3], [0.0; 3]).expect("начало мира представимо")
}

/// Точная разность позиций, округлённая до `f32` один раз.
pub(crate) fn offset_from(position: WorldPosition, origin: WorldPosition) -> [f32; 3] {
    position.relative_to(origin).map(|value| value as f32)
}

/// Точная позиция по метрам `f32`. Значение за краем мира прижимается к краю: там звук всё равно
/// не слышен. `None` для нечислового значения.
pub(crate) fn position_from_meters(meters: [f32; 3]) -> Option<WorldPosition> {
    let edge = f64::from(i32::MAX) * 1024.0;
    if !meters.iter().all(|value| value.is_finite()) {
        return None;
    }
    WorldPosition::from_meters(meters.map(|value| f64::from(value).clamp(-edge, edge)))
}

/// Сдвиг за одну запись, после которого прежние результаты симуляции непригодны.
const JUMP_DISTANCE: f64 = 64.0;

fn jumped(previous: WorldPosition, next: WorldPosition) -> bool {
    next.relative_to(previous)
        .iter()
        .map(|value| value * value)
        .sum::<f64>()
        > JUMP_DISTANCE * JUMP_DISTANCE
}

const POSITION_WORDS: usize = 6;

fn position_words(position: WorldPosition) -> [u32; POSITION_WORDS] {
    let (sector, offset) = position.parts();
    std::array::from_fn(|index| match index {
        0..3 => sector[index] as u32,
        _ => offset[index - 3].to_bits(),
    })
}

fn position_from_words(words: &[u32]) -> Option<WorldPosition> {
    WorldPosition::from_parts(
        std::array::from_fn(|axis| words[axis] as i32),
        std::array::from_fn(|axis| f32::from_bits(words[axis + 3])),
    )
}

/// Затухание за спиной слушателя: доля громкости, которую убирают при полностью заднем звуке.
const BEHIND_ATTENUATION: f32 = 0.25;
/// Коэффициент one-pole low-pass за спиной: при полностью заднем звуке `alpha = 1 - 0.8 = 0.2`.
const BEHIND_CUTOFF: f32 = 0.8;

/// Значение из нескольких слов под seqlock: писатель меняет его под блокировкой [`Spatial`],
/// читатель (callback) повторяет чтение не больше [`SEQ_READ_ATTEMPTS`] раз.
struct SeqSlot<const N: usize> {
    seq: AtomicU32,
    data: [AtomicU32; N],
}

impl<const N: usize> SeqSlot<N> {
    fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            data: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }

    fn store_bits(&self, values: [u32; N]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (cell, value) in self.data.iter().zip(values) {
            cell.store(value, Ordering::Relaxed);
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Возвращает согласованное значение или `None`, если писатель не успел закончить запись.
    fn try_load_bits(&self) -> Option<[u32; N]> {
        for _ in 0..SEQ_READ_ATTEMPTS {
            let before = self.seq.load(Ordering::Acquire);
            if before & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let values = std::array::from_fn(|index| self.data[index].load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return Some(values);
            }
        }
        None
    }
}

/// Tag that ties a direct-path result to one lane owner and one output device. A lane owner
/// is a logical voice; every clip it plays (including `.rvesound` children) shares the lane.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DirectTag {
    pub lane_generation: u32,
    /// Counts the lane's position jumps.
    pub emitter_generation: u32,
    pub listener: ListenerEpoch,
    pub device_generation: u64,
}

/// World and listener state a simulation result was computed for. A result from another epoch
/// describes another place and is dropped by the callback.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ListenerEpoch {
    /// Counts world replacements.
    pub scene: u32,
    /// Counts listener position jumps.
    pub listener: u32,
    /// Counts changes of the simulated scene: coordinate origin, meshes and probe batch.
    pub scene_state: u32,
}

const DIRECT_WORDS: usize = 14;
const REVERB_WORDS: usize = 11;

fn split(value: u64) -> [u32; 2] {
    [value as u32, (value >> 32) as u32]
}

fn join(low: u32, high: u32) -> u64 {
    u64::from(low) | (u64::from(high) << 32)
}

/// Последние позиции излучателей и слушателя. Не очередь: новые значения перезаписывают старые.
/// Здесь же лежат последние результаты акустической симуляции для callback.
pub struct Spatial {
    /// Точные позиции: три номера сектора и три смещения.
    emitters: [SeqSlot<POSITION_WORDS>; MAX_VIRTUAL_VOICES],
    /// Растёт при скачке излучателя; пишется после позиции, читается до неё.
    emitter_generations: [AtomicU32; MAX_VIRTUAL_VOICES],
    /// Растёт при каждом выделении полосы; отсекает результаты прежнего владельца.
    lane_generations: [AtomicU32; MAX_VIRTUAL_VOICES],
    /// Позиция излучателя записана после последнего выделения полосы.
    positioned: [AtomicBool; MAX_VIRTUAL_VOICES],
    /// Direct-path results per lane; the only writer is `rve-acoustics`.
    direct: [SeqSlot<DIRECT_WORDS>; MAX_VIRTUAL_VOICES],
    /// Latest reverb IR; the only writer is `rve-acoustics`.
    reverb: SeqSlot<REVERB_WORDS>,
    /// Serial of the newest reverb IR the callback has switched to.
    reverb_ack: AtomicU64,
    /// Точная позиция слушателя, его правая и передняя оси.
    listener: SeqSlot<{ POSITION_WORDS + 6 }>,
    /// Растёт при скачке слушателя; пишется после позиции, читается до неё.
    listener_generation: AtomicU32,
    /// Растёт при замене мира.
    scene_generation: AtomicU32,
    /// Состояние акустической сцены, для которого уже опубликованы прямые результаты. Все три
    /// состояния пишет только `rve-acoustics`.
    direct_scene_state: AtomicU32,
    /// Состояние, для которого callback берёт новую реверберацию; меняется вместе со сценой.
    reverb_scene_state: AtomicU32,
    /// Самое раннее состояние, взятая реверберация которого ещё звучит. Движение геометрии его
    /// не меняет.
    reverb_kept_since: AtomicU32,
    /// Писатели (игровой поток, редактор, любые клоны хендла) выстраиваются в очередь здесь.
    /// Callback только читает и эту блокировку не берёт.
    writers: Mutex<()>,
}

impl Spatial {
    pub fn new() -> Self {
        Self {
            emitters: std::array::from_fn(|_| SeqSlot::new()),
            emitter_generations: std::array::from_fn(|_| AtomicU32::new(0)),
            lane_generations: std::array::from_fn(|_| AtomicU32::new(0)),
            positioned: std::array::from_fn(|_| AtomicBool::new(false)),
            direct: std::array::from_fn(|_| SeqSlot::new()),
            reverb: SeqSlot::new(),
            reverb_ack: AtomicU64::new(0),
            listener: SeqSlot::new(),
            listener_generation: AtomicU32::new(0),
            scene_generation: AtomicU32::new(0),
            direct_scene_state: AtomicU32::new(0),
            reverb_scene_state: AtomicU32::new(0),
            reverb_kept_since: AtomicU32::new(0),
            writers: Mutex::new(()),
        }
    }

    /// Пишет позицию излучателя и сообщает, был ли это скачок. Писатели сериализуются
    /// блокировкой `writers`.
    pub(crate) fn set_emitter_at(&self, lane: usize, position: WorldPosition) -> bool {
        let _writer = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(slot) = self.emitters.get(lane) else {
            return false;
        };
        let jump = self.positioned[lane].load(Ordering::Acquire)
            && self
                .emitter_at(lane)
                .is_some_and(|previous| jumped(previous, position));
        slot.store_bits(position_words(position));
        self.positioned[lane].store(true, Ordering::Release);
        if jump {
            self.emitter_generations[lane].fetch_add(1, Ordering::AcqRel);
        }
        jump
    }

    /// Пишет позицию излучателя в метрах; нечисловая позиция игнорируется.
    pub fn set_emitter(&self, lane: usize, position: [f32; 3]) {
        if let Some(position) = position_from_meters(position) {
            self.set_emitter_at(lane, position);
        }
    }

    /// Позиция излучателя, если её записали после последнего выделения полосы.
    pub(crate) fn fresh_emitter(&self, lane: usize) -> Option<WorldPosition> {
        if !self.positioned.get(lane)?.load(Ordering::Acquire) {
            return None;
        }
        self.emitter_at(lane)
    }

    /// Позиция излучателя; `None`, если писатель сейчас меняет её (вызывающий берёт прежнюю).
    pub(crate) fn emitter_at(&self, lane: usize) -> Option<WorldPosition> {
        position_from_words(&self.emitters.get(lane)?.try_load_bits()?)
    }

    /// Как [`Self::emitter_at`], в метрах `f32`.
    pub fn emitter(&self, lane: usize) -> Option<[f32; 3]> {
        self.emitter_at(lane)
            .map(|position| offset_from(position, world_origin()))
    }

    /// Пишет слушателя и сообщает, был ли это скачок. Писатели сериализуются блокировкой
    /// `writers`.
    pub(crate) fn set_listener_at(&self, listener: WorldListener) -> bool {
        let _writer = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let jump = self
            .listener()
            .is_some_and(|previous| jumped(previous.position, listener.position));
        let position = position_words(listener.position);
        self.listener
            .store_bits(std::array::from_fn(|index| match index {
                0..6 => position[index],
                6..9 => listener.right[index - 6].to_bits(),
                _ => listener.forward[index - 9].to_bits(),
            }));
        if jump {
            self.listener_generation.fetch_add(1, Ordering::AcqRel);
        }
        jump
    }

    /// Пишет слушателя с позицией в метрах; нечисловая позиция игнорируется.
    pub fn set_listener(&self, position: [f32; 3], right: [f32; 3], forward: [f32; 3]) {
        if let Some(position) = position_from_meters(position) {
            self.set_listener_at(WorldListener {
                position,
                right,
                forward,
            });
        }
    }

    pub(crate) fn listener(&self) -> Option<WorldListener> {
        let words = self.listener.try_load_bits()?;
        let axis = |start: usize| std::array::from_fn(|index| f32::from_bits(words[start + index]));
        Some(WorldListener {
            position: position_from_words(&words)?,
            right: axis(6),
            forward: axis(9),
        })
    }

    /// Отмечает замену мира; результаты прежнего мира сразу становятся чужими.
    pub(crate) fn replace_scene(&self) -> u32 {
        self.scene_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    /// Эпоха, прямые результаты которой callback принимает.
    pub(crate) fn direct_epoch(&self) -> ListenerEpoch {
        self.epoch(&self.direct_scene_state)
    }

    /// Эпоха, новую реверберацию которой callback принимает.
    pub(crate) fn reverb_epoch(&self) -> ListenerEpoch {
        self.epoch(&self.reverb_scene_state)
    }

    fn epoch(&self, scene_state: &AtomicU32) -> ListenerEpoch {
        ListenerEpoch {
            scene: self.scene_generation.load(Ordering::Acquire),
            listener: self.listener_generation.load(Ordering::Acquire),
            scene_state: scene_state.load(Ordering::Acquire),
        }
    }

    /// Объявляет прямые результаты прежних состояний акустической сцены устаревшими. Вызывается
    /// после публикации новых, поэтому callback не остаётся без результата между ними.
    pub(crate) fn accept_direct(&self, scene_state: u32) {
        self.direct_scene_state
            .store(scene_state, Ordering::Release);
    }

    /// Запрещает callback впервые брать реверберацию прежних состояний. Взятую не обрывает.
    pub(crate) fn expire_reverb(&self, scene_state: u32) {
        self.reverb_scene_state
            .store(scene_state, Ordering::Release);
    }

    /// Обрывает и взятую реверберацию состояний до `scene_state`. Вызывается после публикации
    /// новой, как [`Self::accept_direct`].
    pub(crate) fn keep_reverb_since(&self, scene_state: u32) {
        self.reverb_kept_since.store(scene_state, Ordering::Release);
    }

    pub(crate) fn reverb_kept_since(&self) -> u32 {
        self.reverb_kept_since.load(Ordering::Acquire)
    }

    pub(crate) fn emitter_generation(&self, lane: usize) -> u32 {
        self.emitter_generations
            .get(lane)
            .map_or(0, |generation| generation.load(Ordering::Acquire))
    }

    /// Marks a lane as newly allocated; results for its previous owner become stale.
    pub(crate) fn renew_lane(&self, lane: usize) {
        if let Some(generation) = self.lane_generations.get(lane) {
            self.positioned[lane].store(false, Ordering::Release);
            generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub(crate) fn lane_generation(&self, lane: usize) -> u32 {
        self.lane_generations
            .get(lane)
            .map_or(0, |generation| generation.load(Ordering::Acquire))
    }

    pub(crate) fn publish_direct(&self, lane: usize, tag: DirectTag, params: DirectParams) {
        let Some(slot) = self.direct.get(lane) else {
            return;
        };
        let [device_low, device_high] = split(tag.device_generation);
        slot.store_bits([
            params.occlusion.to_bits(),
            params.transmission[0].to_bits(),
            params.transmission[1].to_bits(),
            params.transmission[2].to_bits(),
            params.air_absorption[0].to_bits(),
            params.air_absorption[1].to_bits(),
            params.air_absorption[2].to_bits(),
            tag.lane_generation,
            tag.emitter_generation,
            tag.listener.scene,
            tag.listener.listener,
            device_low,
            device_high,
            tag.listener.scene_state,
        ]);
    }

    pub(crate) fn direct(&self, lane: usize) -> Option<(DirectTag, DirectParams)> {
        let words = self.direct.get(lane)?.try_load_bits()?;
        let float = |index: usize| f32::from_bits(words[index]);
        Some((
            DirectTag {
                lane_generation: words[7],
                emitter_generation: words[8],
                listener: ListenerEpoch {
                    scene: words[9],
                    listener: words[10],
                    scene_state: words[13],
                },
                device_generation: join(words[11], words[12]),
            },
            DirectParams {
                occlusion: float(0),
                transmission: [float(1), float(2), float(3)],
                air_absorption: [float(4), float(5), float(6)],
            },
        ))
    }

    pub(crate) fn publish_reverb(&self, ir: ReverbIr) {
        let [ir_low, ir_high] = split(ir.ir as u64);
        let [serial_low, serial_high] = split(ir.serial);
        let [device_low, device_high] = split(ir.device_generation);
        self.reverb.store_bits([
            ir_low,
            ir_high,
            ir.num_channels as u32,
            ir.ir_size as u32,
            serial_low,
            serial_high,
            device_low,
            device_high,
            ir.epoch.scene,
            ir.epoch.listener,
            ir.epoch.scene_state,
        ]);
    }

    pub(crate) fn reverb(&self) -> Option<ReverbIr> {
        let words = self.reverb.try_load_bits()?;
        let serial = join(words[4], words[5]);
        (serial != 0).then(|| ReverbIr {
            ir: join(words[0], words[1]) as usize,
            num_channels: words[2] as i32,
            ir_size: words[3] as i32,
            serial,
            device_generation: join(words[6], words[7]),
            epoch: ListenerEpoch {
                scene: words[8],
                listener: words[9],
                scene_state: words[10],
            },
        })
    }

    pub(crate) fn acknowledge_reverb(&self, serial: u64) {
        self.reverb_ack.fetch_max(serial, Ordering::AcqRel);
    }

    pub(crate) fn reverb_acknowledged(&self) -> u64 {
        self.reverb_ack.load(Ordering::Acquire)
    }
}

impl Default for Spatial {
    fn default() -> Self {
        Self::new()
    }
}

/// Откуда голос берёт кадры.
enum Source {
    Clip {
        clip: Arc<Clip>,
        /// Позиция в кадрах клипа.
        position: f64,
    },
    Stream {
        reader: StreamReader,
        /// Два соседних кадра для интерполяции и доля между ними.
        window: [Frame; 2],
        fraction: f64,
    },
}

/// Состояние голоса внутри микшера.
struct Voice {
    id: VoiceId,
    playback_id: PlaybackId,
    source: Source,
    /// Кадров клипа на кадр устройства.
    step: f64,
    pitch: f32,
    looping: bool,
    group: AudioGroup,
    volume: f32,
    distances: Option<Distances>,
    spatial_blend: f32,
    reverb_send: f32,
    rolloff: Rolloff,
    force_mono: bool,
    /// DSP slot belongs to the voice and follows it into the virtual fade-out tail.
    dsp_slot: usize,
    /// Whether this voice used the acoustic route in the previous rendered block.
    acoustic_selected: bool,
    /// Latest direct-path simulation result accepted for this voice.
    direct: DirectParams,
    /// Место и владелец, для которых действует `direct`.
    direct_tag: DirectTag,
    /// Whether the voice has produced any output, so its first acoustic block has no route fade.
    has_rendered: bool,
    emitter_slot: usize,
    /// Lane generation when the voice started; matches direct results for this lane owner.
    lane_generation: u32,
    /// Текущий (сглаженный) множитель громкости; меняется линейно внутри блока.
    gain: f32,
    /// Состояние one-pole low-pass по левому и правому каналу за спиной слушателя.
    lowpass: [f32; 2],
    /// Состояние low-pass для dry-доли стерео-источника в панорамном акустическом пути.
    dry_lowpass: [f32; 2],
    /// Fade-in при запуске и fade-out при остановке.
    envelope: Envelope,
    /// Последняя прочитанная позиция излучателя: используется, пока писатель её меняет.
    emitter_position: WorldPosition,
}

/// Огибающая голоса: множитель `0..=1`, который меняется на `step` за кадр.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Envelope {
    level: f32,
    step: f32,
    /// Кадров до тишины после остановки; `None`, пока голос не останавливают.
    stopping: Option<u32>,
}

impl Envelope {
    fn start(fade_in_frames: u32) -> Self {
        if fade_in_frames == 0 {
            Self {
                level: 1.0,
                step: 0.0,
                stopping: None,
            }
        } else {
            Self {
                level: 0.0,
                step: 1.0 / fade_in_frames as f32,
                stopping: None,
            }
        }
    }

    /// Начинает затухание от текущего уровня до нуля за `frames` кадров. Повторная остановка
    /// может только ускорить уже идущее затухание.
    fn stop(&mut self, frames: u32) {
        let frames = frames.max(1);
        if self.stopping.is_some_and(|left| left <= frames) {
            return;
        }
        self.step = -self.level / frames as f32;
        self.stopping = Some(frames);
    }

    /// Голос остановлен и уже затих.
    fn silent(&self) -> bool {
        self.stopping.is_some() && self.level <= 0.0
    }

    /// Сдвигает уровень на кадр; возвращает `true`, когда остановленный голос затих.
    fn advance(&mut self) -> bool {
        match self.stopping.as_mut() {
            Some(left) => {
                *left -= 1;
                self.level = (self.level + self.step).max(0.0);
                if *left == 0 {
                    self.level = 0.0;
                    return true;
                }
            }
            None if self.step > 0.0 => {
                self.level += self.step;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.step = 0.0;
                }
            }
            None => {}
        }
        false
    }
}

/// Завершённые голоса, которые ещё не переданы потоку `rve-audio`.
struct EndedQueue {
    items: [Option<PlaybackEvent>; ENDED_CAPACITY],
    deadlines: [u64; ENDED_CAPACITY],
    len: usize,
}

#[derive(Clone, Copy)]
struct GainRamp {
    current: f32,
    target: f32,
    remaining: u32,
}

impl Default for GainRamp {
    fn default() -> Self {
        Self {
            current: 1.0,
            target: 1.0,
            remaining: 0,
        }
    }
}

impl GainRamp {
    fn set(&mut self, target: f32, frames: u32) {
        if self.target == target {
            return;
        }
        self.target = target;
        self.remaining = frames;
        if frames == 0 {
            self.current = target;
        }
    }

    fn next(&mut self) -> f32 {
        if self.remaining > 0 {
            self.current += (self.target - self.current) / self.remaining as f32;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            }
        }
        self.current
    }
}

pub struct Mixer {
    device_rate: u32,
    fade_frames: u32,
    spatial: Arc<Spatial>,
    voices: [Option<Voice>; VOICE_SLOTS],
    /// Вытесненные голоса, которые доигрывают fade-out без полосы и без `VoiceEnded`.
    tails: [Option<Voice>; TAIL_SLOTS],
    /// Индексы [`AudioGroup`]: Master, Music, Effects, Ambient.
    group_gains: [GainRamp; GROUPS],
    /// Шины групп с эффектами; индекс 0 (Master) обрабатывает общую сумму.
    buses: [Bus; GROUPS],
    /// Сумма голосов каждой группы за блок.
    bus_buffers: [[f32; BLOCK_FRAMES * 2]; GROUPS],
    paused: bool,
    mono_output: bool,
    spatializer: Spatializer,
    previous_spatializer: Spatializer,
    spatializer_crossfade: usize,
    acoustic: Option<Box<dyn AcousticBackend>>,
    acoustic_fifo: [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    acoustic_fifo_read: usize,
    acoustic_sample_position: u64,
    /// Mono reverb send of spatial voices for the current block.
    reverb_bus: [f32; ACOUSTIC_BLOCK_FRAMES],
    /// Reverb IR the callback currently uses; its source is held by `rve-acoustics`.
    reverb_ir: Option<ReverbIr>,
    /// The current IR belongs to the current world and listener place.
    reverb_current: bool,
    ended: EndedQueue,
    /// Кольца стрим-голосов, которые ждут возврата потоку `rve-audio`.
    retired: [Option<RetiredStream>; RETIRED_CAPACITY],
    /// Последний согласованный слушатель: используется, пока писатель его меняет.
    listener: WorldListener,
    #[cfg(test)]
    retired_overflows: usize,
    #[cfg(test)]
    ended_overflows: usize,
}

impl Mixer {
    /// Выделяет буферы шин; вызывать до запуска устройства, не в callback.
    pub fn new(device_rate: u32, spatial: Arc<Spatial>) -> Self {
        let fade_frames = seconds_to_frames(FADE_SECONDS, device_rate).max(1);
        Self {
            device_rate,
            fade_frames,
            spatial,
            voices: std::array::from_fn(|_| None),
            tails: std::array::from_fn(|_| None),
            group_gains: [GainRamp::default(); GROUPS],
            buses: std::array::from_fn(|_| Bus::new(device_rate)),
            bus_buffers: [[0.0; BLOCK_FRAMES * 2]; GROUPS],
            paused: false,
            mono_output: false,
            spatializer: Spatializer::Hrtf,
            previous_spatializer: Spatializer::Hrtf,
            spatializer_crossfade: 0,
            acoustic: None,
            acoustic_fifo: [0.0; ACOUSTIC_BLOCK_FRAMES * 2],
            acoustic_fifo_read: ACOUSTIC_BLOCK_FRAMES,
            acoustic_sample_position: 0,
            reverb_bus: [0.0; ACOUSTIC_BLOCK_FRAMES],
            reverb_ir: None,
            reverb_current: false,
            ended: EndedQueue {
                items: [None; ENDED_CAPACITY],
                deadlines: [0; ENDED_CAPACITY],
                len: 0,
            },
            retired: std::array::from_fn(|_| None),
            listener: WorldListener::default(),
            #[cfg(test)]
            retired_overflows: 0,
            #[cfg(test)]
            ended_overflows: 0,
        }
    }

    /// Builds a mixer with pre-created DSP objects; this constructor is called on `rve-audio` Core.
    pub(crate) fn with_acoustic_backend(
        device_rate: u32,
        spatial: Arc<Spatial>,
        spatializer: Spatializer,
        acoustic: Box<dyn AcousticBackend>,
    ) -> Self {
        debug_assert_eq!(acoustic.sample_rate(), device_rate);
        let mut mixer = Self::new(device_rate, spatial);
        mixer.spatializer = spatializer;
        mixer.previous_spatializer = spatializer;
        mixer.acoustic = Some(acoustic);
        mixer
    }

    pub(crate) fn has_acoustic_backend(&self) -> bool {
        self.acoustic.is_some()
    }

    pub(crate) fn acoustic_fifo_empty(&self) -> bool {
        self.acoustic_fifo_read == ACOUSTIC_BLOCK_FRAMES
    }

    pub(crate) fn render_with_commands(
        &mut self,
        out: &mut [f32],
        channels: usize,
        mut apply_commands: impl FnMut(&mut Self),
    ) {
        if self.acoustic.is_none() {
            apply_commands(self);
            self.render_legacy(out, channels);
            return;
        }
        if channels == 0 {
            return;
        }
        out.fill(0.0);
        let frames = out.len() / channels;
        let mut done = 0;
        while done < frames {
            if self.acoustic_fifo_empty() {
                apply_commands(self);
                self.render_acoustic_block();
            }
            let available = ACOUSTIC_BLOCK_FRAMES - self.acoustic_fifo_read;
            let count = (frames - done).min(available);
            for index in 0..count {
                let source = (self.acoustic_fifo_read + index) * 2;
                let (mut left, mut right) =
                    (self.acoustic_fifo[source], self.acoustic_fifo[source + 1]);
                if self.mono_output || channels == 1 {
                    left = (left + right) * 0.5;
                    right = left;
                }
                let start = (done + index) * channels;
                let frame = &mut out[start..start + channels];
                frame[0] = sanitize(left);
                if channels > 1 {
                    frame[1] = sanitize(right);
                }
            }
            self.acoustic_fifo_read += count;
            self.acoustic_sample_position =
                self.acoustic_sample_position.saturating_add(count as u64);
            done += count;
        }
    }

    fn render_legacy(&mut self, out: &mut [f32], channels: usize) {
        if channels == 0 {
            return;
        }
        out.fill(0.0);
        let frames = out.len() / channels;
        let mut scratch = [0.0f32; BLOCK_FRAMES * 2];
        let mut done = 0;
        while done < frames {
            let count = (frames - done).min(BLOCK_FRAMES);
            let stereo = &mut scratch[..count * 2];
            self.render_block(stereo);
            for index in 0..count {
                let (mut left, mut right) = (stereo[index * 2], stereo[index * 2 + 1]);
                if self.mono_output || channels == 1 {
                    left = (left + right) * 0.5;
                    right = left;
                }
                let start = (done + index) * channels;
                let frame = &mut out[start..start + channels];
                if channels == 1 {
                    frame[0] = sanitize(left);
                } else {
                    frame[0] = sanitize(left);
                    frame[1] = sanitize(right);
                }
            }
            done += count;
        }
    }

    fn render_acoustic_block(&mut self) {
        let mut block = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        self.render_block(&mut block);
        self.acoustic_fifo.copy_from_slice(&block);
        self.acoustic_fifo_read = 0;
    }

    /// Применяет команду потока `rve-audio`.
    pub(crate) fn apply(&mut self, command: MixerCommand) {
        match command {
            MixerCommand::Play {
                voice,
                playback_id,
                emitter,
                clip,
                request,
                start_frame,
            } => {
                let frames = clip.frames() as u64;
                let position = if request.looping && frames > 0 {
                    start_frame % frames
                } else {
                    start_frame.min(frames)
                } as f64;
                let source = Source::Clip { clip, position };
                self.start(voice, playback_id, emitter, source, request);
            }
            MixerCommand::PlayStream {
                voice,
                playback_id,
                emitter,
                mut stream,
                request,
            } => {
                let first = pull_frame(&mut stream);
                let second = pull_frame(&mut stream);
                let source = Source::Stream {
                    reader: stream,
                    window: [first, second],
                    fraction: 0.0,
                };
                self.start(voice, playback_id, emitter, source, request);
            }
            MixerCommand::Virtualize { playback_id } => self.virtualize(playback_id),
            MixerCommand::Stop { playback_id } => self.begin_fade(playback_id, self.fade_frames),
            MixerCommand::FadeOut {
                playback_id,
                seconds,
            } => {
                let frames = seconds_to_frames(seconds, self.device_rate).max(self.fade_frames);
                self.begin_fade(playback_id, frames);
            }
            MixerCommand::SetPaused(paused) => self.paused = paused,
            MixerCommand::SetVoiceVolume { voice, volume } => {
                if let Some(voice) = self.find_mut(voice) {
                    voice.volume = volume;
                }
            }
            MixerCommand::SetVoicePitch { voice, pitch } => {
                if let Some(voice) = self.find_mut(voice)
                    && pitch.is_finite()
                    && pitch > 0.0
                    && voice.pitch > 0.0
                {
                    voice.step *= f64::from(pitch / voice.pitch);
                    voice.pitch = pitch;
                }
            }
            MixerCommand::SetGroupVolume { group, volume } => {
                self.group_gains[group_index(group)].set(volume, self.fade_frames);
            }
            MixerCommand::SetGroupVolumeImmediate { group, volume } => {
                self.group_gains[group_index(group)].set(volume, 0);
            }
            MixerCommand::SetGroupState {
                group,
                volume,
                effects,
                fade_seconds,
            } => {
                let index = group_index(group);
                self.group_gains[index]
                    .set(volume, seconds_to_frames(fade_seconds, self.device_rate));
                self.buses[index]
                    .set_with_fade(effects, seconds_to_frames(fade_seconds, self.device_rate));
            }
            MixerCommand::SetMonoOutput(mono) => self.mono_output = mono,
            MixerCommand::SetSpatializer(spatializer) => {
                if self.spatializer != spatializer {
                    if self.spatializer_crossfade > 0 && spatializer == self.previous_spatializer {
                        self.spatializer = spatializer;
                        self.spatializer_crossfade = 0;
                    } else {
                        self.previous_spatializer = self.spatializer;
                        self.spatializer = spatializer;
                        self.spatializer_crossfade = ACOUSTIC_BLOCK_FRAMES;
                    }
                }
            }
            MixerCommand::SetGroupEffects { group, effects } => {
                self.buses[group_index(group)].set(effects);
            }
        }
    }

    fn start(
        &mut self,
        id: VoiceId,
        playback_id: PlaybackId,
        emitter: usize,
        source: Source,
        request: PlayRequest,
    ) {
        let Some(lane) = self.voices.iter().position(Option::is_none) else {
            self.retire_source(playback_id, source);
            self.push_rejected(playback_id);
            return;
        };
        let Some(dsp_slot) = self.free_acoustic_slot() else {
            self.retire_source(playback_id, source);
            self.push_rejected(playback_id);
            return;
        };
        if let Some(acoustic) = self.acoustic.as_deref_mut() {
            acoustic.reset_slot(dsp_slot);
        }
        // Некорректный pitch не должен сделать шаг NaN: голос без конца. Вызовы его уже отклоняют.
        let pitch = if request.pitch.is_finite() && request.pitch > 0.0 {
            request.pitch
        } else {
            1.0
        };
        let sample_rate = match &source {
            Source::Clip { clip, .. } => clip.sample_rate,
            Source::Stream { reader, .. } => reader.sample_rate,
        };
        let step = f64::from(sample_rate) / f64::from(self.device_rate) * f64::from(pitch);
        let fade_in = seconds_to_frames(request.fade_in, self.device_rate);
        self.voices[lane] = Some(Voice {
            id,
            playback_id,
            source,
            step,
            pitch,
            looping: request.looping,
            group: request.group,
            volume: request.volume,
            distances: request.spatial,
            spatial_blend: request.spatial_blend.clamp(0.0, 1.0),
            reverb_send: request.reverb_send.clamp(0.0, 1.0),
            rolloff: request.rolloff,
            force_mono: request.force_mono,
            dsp_slot,
            acoustic_selected: false,
            direct: DirectParams::NEUTRAL,
            direct_tag: DirectTag::default(),
            has_rendered: false,
            emitter_slot: emitter,
            lane_generation: self.spatial.lane_generation(emitter),
            gain: 0.0,
            lowpass: [0.0; 2],
            dry_lowpass: [0.0; 2],
            envelope: Envelope::start(fade_in),
            emitter_position: world_origin(),
        });
    }

    fn virtualize(&mut self, playback_id: PlaybackId) {
        let Some(tail_slot) = self.tails.iter().position(Option::is_none) else {
            return;
        };
        let Some(lane) = self.voices.iter().position(|voice| {
            voice
                .as_ref()
                .is_some_and(|voice| voice.playback_id == playback_id)
        }) else {
            return;
        };
        let mut voice = self.voices[lane].take().expect("попытка найдена выше");
        voice.envelope.stop(self.fade_frames);
        voice.emitter_slot = NO_EMITTER;
        self.tails[tail_slot] = Some(voice);
    }

    fn free_acoustic_slot(&self) -> Option<usize> {
        let mut used = [false; ACOUSTIC_DSP_SLOTS];
        for voice in self.voices.iter().chain(self.tails.iter()).flatten() {
            used[voice.dsp_slot] = true;
        }
        used.iter().position(|used| !used)
    }

    fn begin_fade(&mut self, playback_id: PlaybackId, frames: u32) {
        if let Some(voice) = self.find_playback_mut(playback_id) {
            voice.envelope.stop(frames);
        }
    }

    /// Освобождает голос: кольцо стрима уходит в очередь возврата, ссылку на клип держит кеш.
    fn retire(&mut self, voice: Voice) {
        self.retire_source(voice.playback_id, voice.source);
    }

    fn retire_source(&mut self, playback_id: PlaybackId, source: Source) {
        let Source::Stream { reader, .. } = source else {
            return;
        };
        let Some(slot) = self.retired.iter_mut().find(|slot| slot.is_none()) else {
            #[cfg(test)]
            {
                self.retired_overflows += 1;
            }
            std::mem::forget(reader);
            debug_assert!(
                false,
                "пул возврата рассчитан на все активные и затухающие стримы"
            );
            return;
        };
        *slot = Some(RetiredStream {
            playback_id,
            reader,
        });
    }

    /// Передаёт кольца завершённых стрим-голосов в `send`; отклонённые остаются в очереди.
    pub(crate) fn drain_retired(
        &mut self,
        mut send: impl FnMut(RetiredStream) -> Result<(), RetiredStream>,
    ) {
        for slot in &mut self.retired {
            let Some(reader) = slot.take() else {
                continue;
            };
            if let Err(reader) = send(reader) {
                *slot = Some(reader);
                return;
            }
        }
    }

    fn find_mut(&mut self, id: VoiceId) -> Option<&mut Voice> {
        self.voices
            .iter_mut()
            .flatten()
            .chain(self.tails.iter_mut().flatten())
            .find(|voice| voice.id == id)
    }

    fn find_playback_mut(&mut self, id: PlaybackId) -> Option<&mut Voice> {
        self.voices
            .iter_mut()
            .flatten()
            .chain(self.tails.iter_mut().flatten())
            .find(|voice| voice.playback_id == id)
    }

    /// Заполняет interleaved-буфер устройства. Моно получает `(L+R)/2`, каналы сверх двух — нули.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        self.render_with_commands(out, channels, |_| {});
    }

    fn select_acoustic_voices(
        &mut self,
        listener: WorldListener,
    ) -> ([bool; VOICE_SLOTS], [bool; TAIL_SLOTS]) {
        let mut selected_voices = [false; VOICE_SLOTS];
        let mut selected_tails = [false; TAIL_SLOTS];
        let mut best_scores = [f32::NEG_INFINITY; MAX_STEAM_AUDIO_VOICES];
        let mut best_slots = [(false, 0usize); MAX_STEAM_AUDIO_VOICES];
        for (is_tail, voices) in [(false, &mut self.voices), (true, &mut self.tails)] {
            for (slot, voice) in voices.iter_mut().enumerate() {
                let Some(voice) = voice else { continue };
                if voice.spatial_blend <= 0.0 || voice.distances.is_none() {
                    continue;
                }
                if let Some(emitter) = self.spatial.emitter_at(voice.emitter_slot) {
                    voice.emitter_position = emitter;
                }
                let offset = listener.offset_to(voice.emitter_position);
                let gains = spatial_gains(
                    offset,
                    listener.local(),
                    voice.distances.expect("spatial voice checked above"),
                    voice.spatial_blend,
                    voice.rolloff,
                );
                let distance =
                    (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
                let hrtf_attenuation = 1.0
                    + (distance_curve(
                        distance,
                        voice.distances.expect("spatial voice checked above"),
                        voice.rolloff,
                    ) - 1.0)
                        * voice.spatial_blend;
                let attenuation = match self.spatializer {
                    Spatializer::Hrtf => hrtf_attenuation,
                    Spatializer::Panning => gains.attenuation,
                };
                let score =
                    (voice.volume * voice.envelope.level * attenuation * voice.direct.audibility())
                        .max(0.0)
                        * if voice.acoustic_selected {
                            1.0 + ACOUSTIC_SELECTION_HYSTERESIS
                        } else {
                            1.0
                        };
                if let Some(index) = best_scores.iter().position(|best| score > *best) {
                    for next in (index + 1..MAX_STEAM_AUDIO_VOICES).rev() {
                        best_scores[next] = best_scores[next - 1];
                        best_slots[next] = best_slots[next - 1];
                    }
                    best_scores[index] = score;
                    best_slots[index] = (is_tail, slot);
                }
            }
        }
        for (index, &(is_tail, slot)) in best_slots.iter().enumerate() {
            if best_scores[index] == f32::NEG_INFINITY {
                break;
            }
            if is_tail {
                selected_tails[slot] = true;
            } else {
                selected_voices[slot] = true;
            }
        }
        (selected_voices, selected_tails)
    }

    /// Takes the latest direct-path results and reverb IR published by `rve-acoustics`.
    /// Results for another voice, lane owner or output device are ignored.
    fn receive_simulation(&mut self) {
        let Some(backend) = self.acoustic.as_deref() else {
            return;
        };
        let device_generation = backend.device_generation();
        // Read before the results: a state accepted in between leaves the current ones in use.
        let epoch = self.spatial.direct_epoch();
        let kept_since = self.spatial.reverb_kept_since();
        let reverb_epoch = self.spatial.reverb_epoch();
        for voice in self.voices.iter_mut().flatten() {
            if voice.distances.is_none() || voice.emitter_slot == NO_EMITTER {
                continue;
            }
            let current = DirectTag {
                lane_generation: voice.lane_generation,
                emitter_generation: self.spatial.emitter_generation(voice.emitter_slot),
                listener: epoch,
                device_generation,
            };
            match self.spatial.direct(voice.emitter_slot) {
                Some((tag, params)) if tag == current => voice.direct = params,
                // The voice, listener or world jumped, or the simulated scene changed without a new
                // result for this voice: the last one is for another place.
                _ if voice.direct_tag != current => voice.direct = DirectParams::NEUTRAL,
                _ => {}
            }
            voice.direct_tag = current;
        }
        if let Some(ir) = self.spatial.reverb()
            && ir.device_generation == device_generation
            && ir.epoch == reverb_epoch
            && self.reverb_ir.map(|current| current.serial) != Some(ir.serial)
        {
            self.reverb_ir = Some(ir);
            self.spatial.acknowledge_reverb(ir.serial);
        }
        // New sound does not excite the room of another place; the tail already in it fades out.
        // Moved geometry does not cut the IR in use: the next planned run replaces it.
        self.reverb_current = self.reverb_ir.is_some_and(|ir| {
            (ir.epoch.scene, ir.epoch.listener) == (reverb_epoch.scene, reverb_epoch.listener)
                && ir.epoch.scene_state.wrapping_sub(kept_since) as i32 >= 0
        });
    }

    /// Sends the block's reverb bus through the listener-centric IR into the master mix.
    fn mix_reverb(&mut self, stereo: &mut [f32], listener: WorldListener) {
        let (Some(backend), Some(ir)) = (self.acoustic.as_deref_mut(), self.reverb_ir) else {
            return;
        };
        if !self.reverb_current {
            self.reverb_bus.fill(0.0);
        }
        let right = listener.right;
        let ahead = listener.forward;
        let up = [
            right[1] * ahead[2] - right[2] * ahead[1],
            right[2] * ahead[0] - right[0] * ahead[2],
            right[0] * ahead[1] - right[1] * ahead[0],
        ];
        let mut wet = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        backend.process_reverb(
            &ir,
            self.spatializer,
            (right, up, ahead),
            &self.reverb_bus,
            &mut wet,
        );
        for (out, value) in stereo.iter_mut().zip(wet) {
            *out += value;
        }
    }

    fn render_block(&mut self, stereo: &mut [f32]) {
        stereo.fill(0.0);
        if self.paused {
            return;
        }
        let frames = stereo.len() / 2;
        let samples = frames * 2;
        if let Some(listener) = self.spatial.listener() {
            self.listener = listener;
        }
        let listener = self.listener;
        let acoustic_active = self.acoustic.is_some() && frames == ACOUSTIC_BLOCK_FRAMES;
        if acoustic_active {
            self.receive_simulation();
        }
        self.reverb_bus.fill(0.0);
        let (selected_voices, selected_tails) = if acoustic_active {
            self.select_acoustic_voices(listener)
        } else {
            ([false; VOICE_SLOTS], [false; TAIL_SLOTS])
        };
        let spatializer = self.spatializer;
        for buffer in &mut self.bus_buffers {
            buffer[..samples].fill(0.0);
        }
        for (slot, &selected) in selected_voices.iter().enumerate() {
            let Some(voice) = self.voices[slot].as_mut() else {
                continue;
            };
            let dsp_slot = voice.dsp_slot;
            let group = group_index(voice.group);
            let group_gain = send_group_gain(&self.group_gains, group);
            let bus = &mut self.bus_buffers[group][..samples];
            let route_transition = if acoustic_active {
                self.acoustic.as_deref_mut().and_then(|backend| {
                    update_acoustic_route(voice, selected, backend, spatializer)
                })
            } else {
                None
            }
            .filter(|_| voice.has_rendered);
            let ended_at = if selected || route_transition.is_some() {
                mix_voice_acoustic(
                    voice,
                    bus,
                    &self.spatial,
                    listener,
                    self.acoustic.as_deref_mut().expect("backend selected"),
                    &mut self.reverb_bus,
                    AcousticMixConfig {
                        slot: dsp_slot,
                        spatializer: self.spatializer,
                        previous_spatializer: self.previous_spatializer,
                        crossfade_remaining: self.spatializer_crossfade,
                        route_transition,
                        group_gain,
                    },
                )
            } else if acoustic_active && voice.distances.is_some() {
                let direct = voice.direct.audibility();
                let reverb = Some((&mut self.reverb_bus, group_gain));
                mix_voice(
                    voice,
                    bus,
                    frames,
                    Some(direct),
                    &self.spatial,
                    listener,
                    reverb,
                )
            } else {
                mix_voice(voice, bus, frames, None, &self.spatial, listener, None)
            };
            voice.has_rendered = true;
            if let Some(ended_at) = ended_at {
                let voice = self.voices[slot].take().expect("голос найден выше");
                if acoustic_active {
                    self.push_ended_after(voice.playback_id, ended_at + 1);
                } else {
                    self.push_ended(voice.playback_id);
                }
                self.retire(voice);
            }
        }
        for (slot, &selected) in selected_tails.iter().enumerate() {
            let Some(voice) = self.tails[slot].as_mut() else {
                continue;
            };
            let dsp_slot = voice.dsp_slot;
            let group = group_index(voice.group);
            let group_gain = send_group_gain(&self.group_gains, group);
            let bus = &mut self.bus_buffers[group][..samples];
            let route_transition = if acoustic_active {
                self.acoustic.as_deref_mut().and_then(|backend| {
                    update_acoustic_route(voice, selected, backend, spatializer)
                })
            } else {
                None
            }
            .filter(|_| voice.has_rendered);
            let ended_at = if selected || route_transition.is_some() {
                mix_voice_acoustic(
                    voice,
                    bus,
                    &self.spatial,
                    listener,
                    self.acoustic.as_deref_mut().expect("backend selected"),
                    &mut self.reverb_bus,
                    AcousticMixConfig {
                        slot: dsp_slot,
                        spatializer: self.spatializer,
                        previous_spatializer: self.previous_spatializer,
                        crossfade_remaining: self.spatializer_crossfade,
                        route_transition,
                        group_gain,
                    },
                )
            } else if acoustic_active && voice.distances.is_some() {
                let direct = voice.direct.audibility();
                let reverb = Some((&mut self.reverb_bus, group_gain));
                mix_voice(
                    voice,
                    bus,
                    frames,
                    Some(direct),
                    &self.spatial,
                    listener,
                    reverb,
                )
            } else {
                mix_voice(voice, bus, frames, None, &self.spatial, listener, None)
            };
            voice.has_rendered = true;
            if let Some(ended_at) = ended_at {
                let voice = self.tails[slot].take().expect("хвост найден выше");
                if acoustic_active {
                    self.push_ended_after(voice.playback_id, ended_at + 1);
                } else {
                    self.push_ended(voice.playback_id);
                }
                self.retire(voice);
            }
        }
        if acoustic_active {
            self.spatializer_crossfade = self
                .spatializer_crossfade
                .saturating_sub(ACOUSTIC_BLOCK_FRAMES);
        }
        // Голоса группы Master идут прямо в сумму; шина Master обрабатывает её целиком.
        for (out, value) in stereo.iter_mut().zip(&self.bus_buffers[0][..samples]) {
            *out += value;
        }
        if acoustic_active {
            self.mix_reverb(stereo, listener);
        }
        for group in 1..GROUPS {
            let bus = &mut self.bus_buffers[group][..samples];
            for frame in 0..frames {
                let gain = self.group_gains[group].next();
                bus[frame * 2] *= gain;
                bus[frame * 2 + 1] *= gain;
            }
            self.buses[group].process(bus);
            for (out, value) in stereo.iter_mut().zip(bus.iter()) {
                *out += value;
            }
        }
        for frame in 0..frames {
            let gain = self.group_gains[0].next();
            stereo[frame * 2] *= gain;
            stereo[frame * 2 + 1] *= gain;
        }
        self.buses[0].process(stereo);
    }

    fn push_ended(&mut self, id: PlaybackId) {
        if self.ended.len < ENDED_CAPACITY {
            let index = self.ended.len;
            self.ended.items[index] = Some(PlaybackEvent::Ended(id));
            self.ended.deadlines[index] = 0;
            self.ended.len = index + 1;
        } else {
            #[cfg(test)]
            {
                self.ended_overflows += 1;
            }
        }
    }

    fn push_ended_after(&mut self, id: PlaybackId, frames: usize) {
        if self.ended.len < ENDED_CAPACITY {
            let index = self.ended.len;
            self.ended.items[index] = Some(PlaybackEvent::Ended(id));
            self.ended.deadlines[index] =
                self.acoustic_sample_position.saturating_add(frames as u64);
            self.ended.len = index + 1;
        } else {
            #[cfg(test)]
            {
                self.ended_overflows += 1;
            }
        }
    }

    fn push_rejected(&mut self, id: PlaybackId) {
        if self.ended.len < ENDED_CAPACITY {
            let index = self.ended.len;
            self.ended.items[index] = Some(PlaybackEvent::StartRejected(id));
            self.ended.deadlines[index] = self.acoustic_sample_position;
            self.ended.len = index + 1;
        } else {
            #[cfg(test)]
            {
                self.ended_overflows += 1;
            }
        }
    }

    /// Передаёт завершённые голоса в `send`, пока тот возвращает `true`. Непереданные остаются в очереди.
    pub(crate) fn drain_ended(&mut self, mut send: impl FnMut(PlaybackEvent) -> bool) {
        let mut read = 0;
        let mut write = 0;
        let mut can_send = true;
        while read < self.ended.len {
            let event = self.ended.items[read].expect("occupied ended queue slot");
            let eligible = self.ended.deadlines[read] <= self.acoustic_sample_position;
            let sent = eligible && can_send && send(event);
            if eligible && !sent {
                can_send = false;
            }
            if !sent {
                self.ended.items[write] = Some(event);
                self.ended.deadlines[write] = self.ended.deadlines[read];
                write += 1;
            }
            read += 1;
        }
        self.ended.items[write..self.ended.len].fill(None);
        self.ended.deadlines[write..self.ended.len].fill(0);
        self.ended.len = write;
    }

    /// Текущий множитель группы для тестов и отладки.
    #[cfg(test)]
    pub(crate) fn group_gain(&self, group: AudioGroup) -> f32 {
        self.group_gains[group_index(group)].current
    }

    #[cfg(test)]
    pub(crate) fn active_voices(&self) -> usize {
        self.voices.iter().flatten().count()
    }

    #[cfg(test)]
    pub(crate) fn fading_tails(&self) -> usize {
        self.tails.iter().flatten().count()
    }

    #[cfg(test)]
    pub(crate) fn retired_overflows(&self) -> usize {
        self.retired_overflows
    }

    #[cfg(test)]
    pub(crate) fn ended_overflows(&self) -> usize {
        self.ended_overflows
    }

    pub(crate) fn take_acoustic_backend(&mut self) -> Option<Box<dyn AcousticBackend>> {
        self.acoustic.take()
    }
}

fn seconds_to_frames(seconds: f32, rate: u32) -> u32 {
    if seconds.is_finite() && seconds > 0.0 {
        (seconds * rate as f32).ceil().min(u32::MAX as f32) as u32
    } else {
        0
    }
}

/// Кадр из кольца стрима; при опустошении — тишина.
fn pull_frame(reader: &mut StreamReader) -> Frame {
    match reader.pull() {
        Pull::Frame(frame) => frame,
        Pull::Underrun | Pull::End => [0.0; 2],
    }
}

/// Множитель группы голоса для посыла в reverb: wet-сигнал минует шины групп, кроме Master,
/// которая обрабатывает общую сумму вместе с ним.
fn send_group_gain(group_gains: &[GainRamp; GROUPS], group: usize) -> f32 {
    if group == 0 {
        1.0
    } else {
        group_gains[group].current
    }
}

/// Mixes one voice into `stereo` and reports whether it has finished. With acoustics active,
/// `spatial_direct` attenuates only the spatial share; the gain ramp stays before the direct
/// effect and `reverb` takes the same send whether the voice is in the acoustic pool or not.
fn mix_voice(
    voice: &mut Voice,
    stereo: &mut [f32],
    frames: usize,
    spatial_direct: Option<f32>,
    spatial: &Spatial,
    listener: WorldListener,
    mut reverb: Option<(&mut [f32; ACOUSTIC_BLOCK_FRAMES], f32)>,
) -> Option<usize> {
    let gains = match voice.distances {
        Some(distances) => {
            if let Some(emitter) = spatial.emitter_at(voice.emitter_slot) {
                voice.emitter_position = emitter;
            }
            spatial_gains(
                listener.offset_to(voice.emitter_position),
                listener.local(),
                distances,
                voice.spatial_blend,
                voice.rolloff,
            )
        }
        None => SpatialGains::FLAT,
    };
    let target = voice.volume * gains.attenuation;
    let start_gain = voice.gain;
    if voice.envelope.silent() {
        return Some(0);
    }
    // Доля моно-сведения до панорамы: force_mono — полностью; пространственный голос — по
    // spatial_blend, чтобы стерео плавно переходило в моно; 2D-голос сохраняет стерео.
    let mono_mix = if voice.force_mono {
        1.0
    } else if voice.distances.is_some() {
        voice.spatial_blend
    } else {
        0.0
    };
    let blend = if voice.distances.is_some() {
        voice.spatial_blend.clamp(0.0, 1.0)
    } else {
        0.0
    };
    for index in 0..frames {
        let ramp = (index + 1) as f32 / frames as f32;
        let gain = (start_gain + (target - start_gain) * ramp) * voice.envelope.level;
        let ((source_left, source_right), ended) = voice.next_frame();
        let mono = (source_left + source_right) * 0.5;
        let left = source_left + (mono - source_left) * mono_mix;
        let right = source_right + (mono - source_right) * mono_mix;
        if let Some(direct_gain) = spatial_direct {
            let dry_left = if voice.force_mono { mono } else { source_left };
            let dry_right = if voice.force_mono { mono } else { source_right };
            let (dry_left, pan_left) = voice.lowpass_step_pair(0, dry_left, left, gains.lowpass);
            let (dry_right, pan_right) =
                voice.lowpass_step_pair(1, dry_right, right, gains.lowpass);
            let pan_mono = (pan_left + pan_right) * 0.5;
            stereo[index * 2] += dry_left * (1.0 - blend) * gain
                + pan_mono * blend * gain * gains.pan_left * direct_gain;
            stereo[index * 2 + 1] += dry_right * (1.0 - blend) * gain
                + pan_mono * blend * gain * gains.pan_right * direct_gain;
        } else {
            let left = voice.lowpass_step(0, left, gains.lowpass);
            let right = voice.lowpass_step(1, right, gains.lowpass);
            stereo[index * 2] += left * gain * gains.left;
            stereo[index * 2 + 1] += right * gain * gains.right;
        }
        if let Some((reverb, group_gain)) = reverb.as_mut() {
            reverb[index] += mono
                * voice.spatial_blend
                * voice.volume
                * gains.attenuation
                * voice.envelope.level
                * *group_gain
                * voice.reverb_send;
        }

        if ended || voice.envelope.advance() {
            voice.gain = target;
            return Some(index);
        }
    }
    voice.gain = target;
    None
}

#[derive(Clone, Copy)]
struct AcousticRouteTransition {
    from: bool,
    to: bool,
}

fn update_acoustic_route(
    voice: &mut Voice,
    selected: bool,
    backend: &mut dyn AcousticBackend,
    spatializer: Spatializer,
) -> Option<AcousticRouteTransition> {
    let from = voice.acoustic_selected;
    if from == selected {
        return None;
    }
    if selected {
        backend.reset_effect(voice.dsp_slot, spatializer);
    }
    voice.acoustic_selected = selected;
    Some(AcousticRouteTransition { from, to: selected })
}

#[derive(Clone, Copy)]
struct AcousticMixConfig {
    slot: usize,
    spatializer: Spatializer,
    previous_spatializer: Spatializer,
    crossfade_remaining: usize,
    route_transition: Option<AcousticRouteTransition>,
    /// Group gain of the voice for its reverb send.
    group_gain: f32,
}

fn mix_voice_acoustic(
    voice: &mut Voice,
    stereo: &mut [f32],
    spatial: &Spatial,
    listener: WorldListener,
    backend: &mut dyn AcousticBackend,
    reverb: &mut [f32; ACOUSTIC_BLOCK_FRAMES],
    config: AcousticMixConfig,
) -> Option<usize> {
    let distances = voice.distances?;
    if let Some(emitter) = spatial.emitter_at(voice.emitter_slot) {
        voice.emitter_position = emitter;
    }
    let offset = listener.offset_to(voice.emitter_position);
    let gains = spatial_gains(
        offset,
        listener.local(),
        distances,
        voice.spatial_blend,
        voice.rolloff,
    );
    let distance = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
    let up = [
        listener.right[1] * listener.forward[2] - listener.right[2] * listener.forward[1],
        listener.right[2] * listener.forward[0] - listener.right[0] * listener.forward[2],
        listener.right[0] * listener.forward[1] - listener.right[1] * listener.forward[0],
    ];
    let direction = if distance > f32::EPSILON && distance.is_finite() {
        [
            dot(offset, listener.right) / distance,
            dot(offset, up) / distance,
            -dot(offset, listener.forward) / distance,
        ]
    } else {
        [0.0, 0.0, -1.0]
    };
    let blend = voice.spatial_blend.clamp(0.0, 1.0);
    let hrtf_curve = distance_curve(distance, distances, voice.rolloff);
    let hrtf_target = voice.volume * (1.0 + (hrtf_curve - 1.0) * blend);
    // Simulated occlusion is applied by the backend on the acoustic route; the panning
    // crossfade signal takes it as a scalar, like `mix_voice` outside the Steam Audio pool.
    let panning_target = voice.volume * gains.attenuation;
    let direct_gain = voice.direct.audibility();
    let acoustic_target = match config.spatializer {
        Spatializer::Hrtf => hrtf_target,
        Spatializer::Panning => panning_target,
    };
    let target = config
        .route_transition
        .filter(|transition| !transition.to)
        .map_or(acoustic_target, |_| panning_target);
    let start_gain = voice.gain;
    if voice.envelope.silent() {
        return Some(0);
    }

    let frames = stereo.len() / 2;
    let mut hrtf_input = [0.0; ACOUSTIC_BLOCK_FRAMES];
    let mut panning_input = [0.0; ACOUSTIC_BLOCK_FRAMES];
    let mut hrtf_dry = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    let mut panning_dry = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    let mut panning = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    let mut finished_at = None;
    for index in 0..frames {
        let ramp = (index + 1) as f32 / frames as f32;
        let hrtf_gain = (start_gain + (hrtf_target - start_gain) * ramp) * voice.envelope.level;
        let panning_gain =
            (start_gain + (panning_target - start_gain) * ramp) * voice.envelope.level;
        let ((source_left, source_right), ended) = voice.next_frame();
        let mono = (source_left + source_right) * 0.5;
        let dry_left = if voice.force_mono { mono } else { source_left };
        let dry_right = if voice.force_mono { mono } else { source_right };
        let mono_mix = if voice.force_mono { 1.0 } else { blend };
        let pan_source_left = source_left + (mono - source_left) * mono_mix;
        let pan_source_right = source_right + (mono - source_right) * mono_mix;
        let (dry_pan_left, pan_left) =
            voice.lowpass_step_pair(0, dry_left, pan_source_left, gains.lowpass);
        let (dry_pan_right, pan_right) =
            voice.lowpass_step_pair(1, dry_right, pan_source_right, gains.lowpass);
        let pan_mono = (pan_left + pan_right) * 0.5;
        panning[index * 2] = dry_pan_left * (1.0 - blend) * panning_gain
            + pan_mono * blend * panning_gain * gains.pan_left * direct_gain;
        panning[index * 2 + 1] = dry_pan_right * (1.0 - blend) * panning_gain
            + pan_mono * blend * panning_gain * gains.pan_right * direct_gain;
        hrtf_input[index] = mono * blend * hrtf_gain;
        hrtf_dry[index * 2] = dry_left * (1.0 - blend) * hrtf_gain;
        hrtf_dry[index * 2 + 1] = dry_right * (1.0 - blend) * hrtf_gain;
        panning_input[index] = pan_mono * blend * panning_gain;
        panning_dry[index * 2] = dry_pan_left * (1.0 - blend) * panning_gain;
        panning_dry[index * 2 + 1] = dry_pan_right * (1.0 - blend) * panning_gain;
        reverb[index] += mono
            * blend
            * panning_target
            * voice.envelope.level
            * config.group_gain
            * voice.reverb_send;
        if ended || voice.envelope.advance() {
            finished_at = Some(index);
            break;
        }
    }
    voice.gain = target;

    let spatializer_transition =
        config.crossfade_remaining > 0 && config.previous_spatializer != config.spatializer;
    if spatializer_transition
        && !config
            .route_transition
            .is_some_and(|transition| !transition.from && transition.to)
    {
        backend.reset_effect(config.slot, config.spatializer);
    }
    let mut processed = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    let mut previous = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
    let (previous_input, previous_dry) = match config.previous_spatializer {
        Spatializer::Hrtf => (&hrtf_input, &hrtf_dry),
        Spatializer::Panning => (&panning_input, &panning_dry),
    };
    let (current_input, current_dry) = match config.spatializer {
        Spatializer::Hrtf => (&hrtf_input, &hrtf_dry),
        Spatializer::Panning => (&panning_input, &panning_dry),
    };
    if spatializer_transition {
        backend.process_voice_pair(
            config.slot,
            config.previous_spatializer,
            config.spatializer,
            direction,
            &voice.direct,
            (previous_input, current_input),
            (&mut previous, &mut processed),
        );
    } else {
        backend.process_voice(
            config.slot,
            config.spatializer,
            direction,
            &voice.direct,
            current_input,
            &mut processed,
        );
    }
    let audible_frames = finished_at.map_or(frames, |frame| frame + 1);
    for index in 0..audible_frames {
        let spatializer_amount = if spatializer_transition {
            (ACOUSTIC_BLOCK_FRAMES - config.crossfade_remaining + index + 1) as f32
                / ACOUSTIC_BLOCK_FRAMES as f32
        } else {
            1.0
        };
        let dry_left = if spatializer_transition {
            previous_dry[index * 2]
                + (current_dry[index * 2] - previous_dry[index * 2]) * spatializer_amount
        } else {
            current_dry[index * 2]
        };
        let dry_right = if spatializer_transition {
            previous_dry[index * 2 + 1]
                + (current_dry[index * 2 + 1] - previous_dry[index * 2 + 1]) * spatializer_amount
        } else {
            current_dry[index * 2 + 1]
        };
        let acoustic_left = previous[index * 2]
            + (processed[index * 2] - previous[index * 2]) * spatializer_amount
            + dry_left;
        let acoustic_right = previous[index * 2 + 1]
            + (processed[index * 2 + 1] - previous[index * 2 + 1]) * spatializer_amount
            + dry_right;
        let route_amount = config.route_transition.map_or(1.0, |transition| {
            let amount = (index + 1) as f32 / ACOUSTIC_BLOCK_FRAMES as f32;
            match (transition.from, transition.to) {
                (false, true) => amount,
                (true, false) => 1.0 - amount,
                _ if transition.to => 1.0,
                _ => 0.0,
            }
        });
        stereo[index * 2] +=
            panning[index * 2] + (acoustic_left - panning[index * 2]) * route_amount;
        stereo[index * 2 + 1] +=
            panning[index * 2 + 1] + (acoustic_right - panning[index * 2 + 1]) * route_amount;
    }
    finished_at
}

fn sample(clip: &Clip, channels: usize, position: f64, looping: bool) -> (f32, f32) {
    let frames = clip.frames();
    if frames == 0 {
        return (0.0, 0.0);
    }
    let index = (position.floor() as usize).min(frames - 1);
    let fraction = (position - index as f64) as f32;
    let next = if index + 1 < frames {
        index + 1
    } else if looping {
        0
    } else {
        frames - 1
    };
    let read = |frame: usize, channel: usize| clip.samples[frame * channels + channel];
    let interpolate = |channel: usize| {
        read(index, channel) + (read(next, channel) - read(index, channel)) * fraction
    };
    if channels == 1 {
        let value = interpolate(0);
        (value, value)
    } else {
        (interpolate(0), interpolate(1))
    }
}

/// Множители голоса за блок: панорама по каналам, общее затухание и коэффициент low-pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpatialGains {
    pub(crate) left: f32,
    pub(crate) right: f32,
    pub(crate) pan_left: f32,
    pub(crate) pan_right: f32,
    pub(crate) attenuation: f32,
    /// Коэффициент one-pole фильтра; `1` — без фильтрации.
    lowpass: f32,
}

impl SpatialGains {
    /// 2D-голос: без панорамы, затухания и фильтра.
    const FLAT: Self = Self {
        left: 1.0,
        right: 1.0,
        pan_left: std::f32::consts::FRAC_1_SQRT_2,
        pan_right: std::f32::consts::FRAC_1_SQRT_2,
        attenuation: 1.0,
        lowpass: 1.0,
    };
}

/// Панорама, затухание и фильтр по позиции излучателя. `blend` смешивает результат с 2D:
/// `0` даёт [`SpatialGains::FLAT`], `1` — полностью пространственный звук.
pub(crate) fn spatial_gains(
    emitter: [f32; 3],
    listener: Listener,
    distances: Distances,
    blend: f32,
    rolloff: Rolloff,
) -> SpatialGains {
    let (position, right, forward) = listener;
    let offset = [
        emitter[0] - position[0],
        emitter[1] - position[1],
        emitter[2] - position[2],
    ];
    let distance = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
    let curve = distance_curve(distance, distances, rolloff);
    let (pan_left, pan_right, attenuated, lowpass) =
        if distance <= f32::EPSILON || distance.is_nan() {
            (
                std::f32::consts::FRAC_1_SQRT_2,
                std::f32::consts::FRAC_1_SQRT_2,
                curve,
                1.0,
            )
        } else {
            let dot_right = dot(offset, right) / distance;
            let angle = (dot_right.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
            // Звук за спиной: `front < 0`. Сила эффекта растёт от 0 у бока до 1 позади.
            let behind = (-dot(offset, forward) / distance).clamp(0.0, 1.0);
            (
                angle.cos(),
                angle.sin(),
                curve * (1.0 - BEHIND_ATTENUATION * behind),
                1.0 - BEHIND_CUTOFF * behind,
            )
        };
    let blend = if blend.is_finite() {
        blend.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |value: f32| 1.0 + (value - 1.0) * blend;
    SpatialGains {
        left: mix(pan_left),
        right: mix(pan_right),
        pan_left,
        pan_right,
        attenuation: mix(attenuated),
        lowpass: mix(lowpass),
    }
}

fn distance_curve(distance: f32, distances: Distances, rolloff: Rolloff) -> f32 {
    match rolloff {
        Rolloff::Inverse => attenuation(distance, distances),
        Rolloff::Linear => linear_attenuation(distance, distances),
    }
}

pub(crate) fn spatial_attenuation(
    emitter: [f32; 3],
    listener: Listener,
    distances: Distances,
    blend: f32,
    rolloff: Rolloff,
) -> f32 {
    spatial_gains(emitter, listener, distances, blend, rolloff).attenuation
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Линейное затухание: 1 у `min`, 0 у `max`.
pub fn linear_attenuation(distance: f32, distances: Distances) -> f32 {
    if distance <= distances.min {
        1.0
    } else if distance >= distances.max {
        0.0
    } else {
        (distances.max - distance) / (distances.max - distances.min)
    }
}

impl Voice {
    /// Текущий кадр источника; сдвигает позицию на шаг. Второе значение — источник закончился.
    fn next_frame(&mut self) -> ((f32, f32), bool) {
        match &mut self.source {
            Source::Clip { clip, position } => {
                let channels = usize::from(clip.channels);
                let value = sample(clip, channels, *position, self.looping);
                let frame_count = clip.frames() as f64;
                *position += self.step;
                if *position >= frame_count {
                    if self.looping && frame_count > 0.0 {
                        *position %= frame_count;
                    } else {
                        return (value, true);
                    }
                }
                (value, false)
            }
            Source::Stream {
                reader,
                window,
                fraction,
            } => {
                let t = *fraction as f32;
                let [a, b] = *window;
                let value = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
                *fraction += self.step;
                while *fraction >= 1.0 {
                    *fraction -= 1.0;
                    window[0] = window[1];
                    window[1] = match reader.pull() {
                        Pull::Frame(frame) => frame,
                        Pull::Underrun => [0.0; 2],
                        Pull::End => return (value, true),
                    };
                }
                (value, false)
            }
        }
    }

    /// One-pole low-pass по каналу. `alpha >= 1` пропускает вход без изменений и держит состояние
    /// равным входу, чтобы переход к фильтру не давал щелчка.
    fn lowpass_step(&mut self, channel: usize, input: f32, alpha: f32) -> f32 {
        let state = &mut self.lowpass[channel];
        // Нечисловое состояние не восстанавливается само: NaN оставался бы в фильтре навсегда.
        if !state.is_finite() {
            *state = input;
        }
        if alpha >= 1.0 {
            *state = input;
        } else {
            *state += alpha * (input - *state);
        }
        *state
    }

    /// Фильтрует dry-долю собственным состоянием `dry_lowpass`, панорамную — состоянием `lowpass`.
    /// Так установившийся dry не сходится к уровню панорамы с моно-смесью.
    fn lowpass_step_pair(
        &mut self,
        channel: usize,
        dry_input: f32,
        panning_input: f32,
        alpha: f32,
    ) -> (f32, f32) {
        let dry_state = &mut self.dry_lowpass[channel];
        if !dry_state.is_finite() {
            *dry_state = dry_input;
        }
        if alpha >= 1.0 {
            *dry_state = dry_input;
        } else {
            *dry_state += alpha * (dry_input - *dry_state);
        }
        let dry = *dry_state;
        (dry, self.lowpass_step(channel, panning_input, alpha))
    }
}

/// `d ≤ min` → 1; `d ≥ max` → 0; между ними `(min/d)·(max−d)/(max−min)`.
pub fn attenuation(distance: f32, distances: Distances) -> f32 {
    if distance <= distances.min {
        1.0
    } else if distance >= distances.max {
        0.0
    } else {
        (distances.min / distance) * (distances.max - distance) / (distances.max - distances.min)
    }
}

/// Выход устройства: конечные значения в пределах [-1, 1]; NaN и бесконечность дают тишину.
fn sanitize(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) fn group_index(group: AudioGroup) -> usize {
    match group {
        AudioGroup::Master => 0,
        AudioGroup::Music => 1,
        AudioGroup::Effects => 2,
        AudioGroup::Ambient => 3,
    }
}

#[cfg(test)]
pub(crate) mod tests;
