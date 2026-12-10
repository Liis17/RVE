//! Микшер голосов без устройства: фиксированный пул, линейный ресемплинг, затухание,
//! constant-power панорама, группы громкости с эффектами шины, fade-in и fade-out.
//!
//! Всё, что вызывается из audio callback ([`Mixer::apply`], [`Mixer::render`]), не выделяет
//! память, не берёт блокировок и не освобождает клипы: голос держит `Arc<Clip>`, а кеш
//! загрузчика хранит ту же ссылку. Кольцо стрим-голоса возвращается потоку `rve-audio`
//! через [`Mixer::drain_retired`]. Граница с потоком `rve-audio` — SPSC-кольца `rtrb`.

use crate::decode::Clip;
use crate::effects::Bus;
use crate::stream::{Frame, PlaybackId, Pull, StreamReader};
use crate::virtual_voices::{MAX_TRANSITIONS_PER_TICK, MAX_VIRTUAL_VOICES};
use engine_scene::{AudioGroup, AudioGroupEffects, VoiceId};
use std::f32::consts::FRAC_PI_4;
use std::sync::atomic::{AtomicU32, Ordering, fence};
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

/// Позиция, правая и передняя оси слушателя.
pub(crate) type Listener = ([f32; 3], [f32; 3], [f32; 3]);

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

    fn store(&self, values: [f32; N]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (cell, value) in self.data.iter().zip(values) {
            cell.store(value.to_bits(), Ordering::Relaxed);
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Возвращает согласованное значение или `None`, если писатель не успел закончить запись.
    fn try_load(&self) -> Option<[f32; N]> {
        for _ in 0..SEQ_READ_ATTEMPTS {
            let before = self.seq.load(Ordering::Acquire);
            if before & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let values = std::array::from_fn(|index| {
                f32::from_bits(self.data[index].load(Ordering::Relaxed))
            });
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return Some(values);
            }
        }
        None
    }
}

/// Последние позиции излучателей и слушателя. Не очередь: новые значения перезаписывают старые.
pub struct Spatial {
    emitters: [SeqSlot<3>; MAX_VIRTUAL_VOICES],
    /// Позиция слушателя, его правая и передняя оси (`[px, py, pz, rx, ry, rz, fx, fy, fz]`).
    listener: SeqSlot<9>,
    /// Писатели (игровой поток, редактор, любые клоны хендла) выстраиваются в очередь здесь.
    /// Callback только читает и эту блокировку не берёт.
    writers: Mutex<()>,
}

impl Spatial {
    pub fn new() -> Self {
        Self {
            emitters: std::array::from_fn(|_| SeqSlot::new()),
            listener: SeqSlot::new(),
            writers: Mutex::new(()),
        }
    }

    /// Пишет позицию излучателя. Писатели сериализуются блокировкой `writers`.
    pub fn set_emitter(&self, lane: usize, position: [f32; 3]) {
        let _writer = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = self.emitters.get(lane) {
            slot.store(position);
        }
    }

    /// Позиция излучателя; `None`, если писатель сейчас меняет её (вызывающий берёт прежнюю).
    pub fn emitter(&self, lane: usize) -> Option<[f32; 3]> {
        self.emitters.get(lane)?.try_load()
    }

    /// Пишет слушателя. Писатели сериализуются блокировкой `writers`.
    pub fn set_listener(&self, position: [f32; 3], right: [f32; 3], forward: [f32; 3]) {
        let _writer = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        self.listener.store([
            position[0],
            position[1],
            position[2],
            right[0],
            right[1],
            right[2],
            forward[0],
            forward[1],
            forward[2],
        ]);
    }

    pub(crate) fn listener(&self) -> Option<Listener> {
        let [px, py, pz, rx, ry, rz, fx, fy, fz] = self.listener.try_load()?;
        Some(([px, py, pz], [rx, ry, rz], [fx, fy, fz]))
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
    rolloff: Rolloff,
    force_mono: bool,
    emitter_slot: usize,
    /// Текущий (сглаженный) множитель громкости; меняется линейно внутри блока.
    gain: f32,
    /// Состояние one-pole low-pass по левому и правому каналу за спиной слушателя.
    lowpass: [f32; 2],
    /// Fade-in при запуске и fade-out при остановке.
    envelope: Envelope,
    /// Последняя прочитанная позиция излучателя: используется, пока писатель её меняет.
    emitter_position: [f32; 3],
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
    ended: EndedQueue,
    /// Кольца стрим-голосов, которые ждут возврата потоку `rve-audio`.
    retired: [Option<RetiredStream>; RETIRED_CAPACITY],
    /// Последний согласованный слушатель: используется, пока писатель его меняет.
    listener: Listener,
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
            ended: EndedQueue {
                items: [None; ENDED_CAPACITY],
                len: 0,
            },
            retired: std::array::from_fn(|_| None),
            listener: ([0.0; 3], [0.0; 3], [0.0; 3]),
            #[cfg(test)]
            retired_overflows: 0,
            #[cfg(test)]
            ended_overflows: 0,
        }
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
            rolloff: request.rolloff,
            force_mono: request.force_mono,
            emitter_slot: emitter,
            gain: 0.0,
            lowpass: [0.0; 2],
            envelope: Envelope::start(fade_in),
            emitter_position: [0.0; 3],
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
        for buffer in &mut self.bus_buffers {
            buffer[..samples].fill(0.0);
        }
        for slot in 0..VOICE_SLOTS {
            let Some(voice) = self.voices[slot].as_mut() else {
                continue;
            };
            let group = group_index(voice.group);
            let bus = &mut self.bus_buffers[group][..samples];
            if mix_voice(voice, bus, frames, 1.0, &self.spatial, listener) {
                let voice = self.voices[slot].take().expect("голос найден выше");
                self.push_ended(voice.playback_id);
                self.retire(voice);
            }
        }
        for slot in 0..TAIL_SLOTS {
            let Some(voice) = self.tails[slot].as_mut() else {
                continue;
            };
            let group = group_index(voice.group);
            let bus = &mut self.bus_buffers[group][..samples];
            if mix_voice(voice, bus, frames, 1.0, &self.spatial, listener) {
                let voice = self.tails[slot].take().expect("хвост найден выше");
                self.push_ended(voice.playback_id);
                self.retire(voice);
            }
        }
        // Голоса группы Master идут прямо в сумму; шина Master обрабатывает её целиком.
        for (out, value) in stereo.iter_mut().zip(&self.bus_buffers[0][..samples]) {
            *out += value;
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
            self.ended.items[self.ended.len] = Some(PlaybackEvent::Ended(id));
            self.ended.len += 1;
        } else {
            #[cfg(test)]
            {
                self.ended_overflows += 1;
            }
        }
    }

    fn push_rejected(&mut self, id: PlaybackId) {
        if self.ended.len < ENDED_CAPACITY {
            self.ended.items[self.ended.len] = Some(PlaybackEvent::StartRejected(id));
            self.ended.len += 1;
        } else {
            #[cfg(test)]
            {
                self.ended_overflows += 1;
            }
        }
    }

    /// Передаёт завершённые голоса в `send`, пока тот возвращает `true`. Непереданные остаются в очереди.
    pub(crate) fn drain_ended(&mut self, mut send: impl FnMut(PlaybackEvent) -> bool) {
        let mut sent = 0;
        while sent < self.ended.len {
            let Some(id) = self.ended.items[sent] else {
                break;
            };
            if !send(id) {
                break;
            }
            sent += 1;
        }
        self.ended.items.copy_within(sent..self.ended.len, 0);
        for item in &mut self.ended.items[self.ended.len - sent..self.ended.len] {
            *item = None;
        }
        self.ended.len -= sent;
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

/// Mixes one voice into `stereo` and reports whether it has finished.
fn mix_voice(
    voice: &mut Voice,
    stereo: &mut [f32],
    frames: usize,
    base_gain: f32,
    spatial: &Spatial,
    listener: Listener,
) -> bool {
    let gains = match voice.distances {
        Some(distances) => {
            if let Some(emitter) = spatial.emitter(voice.emitter_slot) {
                voice.emitter_position = emitter;
            }
            spatial_gains(
                voice.emitter_position,
                listener,
                distances,
                voice.spatial_blend,
                voice.rolloff,
            )
        }
        None => SpatialGains::FLAT,
    };
    let target = base_gain * voice.volume * gains.attenuation;
    let start_gain = voice.gain;
    if voice.envelope.silent() {
        return true;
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
    let mut finished = false;

    for index in 0..frames {
        let ramp = (index + 1) as f32 / frames as f32;
        let gain = (start_gain + (target - start_gain) * ramp) * voice.envelope.level;
        let ((source_left, source_right), ended) = voice.next_frame();
        let mono = (source_left + source_right) * 0.5;
        let mut left = source_left + (mono - source_left) * mono_mix;
        let mut right = source_right + (mono - source_right) * mono_mix;
        left = voice.lowpass_step(0, left, gains.lowpass);
        right = voice.lowpass_step(1, right, gains.lowpass);
        stereo[index * 2] += left * gain * gains.left;
        stereo[index * 2 + 1] += right * gain * gains.right;

        if ended || voice.envelope.advance() {
            finished = true;
            break;
        }
    }
    voice.gain = target;
    finished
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
    pub(crate) attenuation: f32,
    /// Коэффициент one-pole фильтра; `1` — без фильтрации.
    lowpass: f32,
}

impl SpatialGains {
    /// 2D-голос: без панорамы, затухания и фильтра.
    const FLAT: Self = Self {
        left: 1.0,
        right: 1.0,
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
    let curve = match rolloff {
        Rolloff::Inverse => attenuation(distance, distances),
        Rolloff::Linear => linear_attenuation(distance, distances),
    };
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
        attenuation: mix(attenuated),
        lowpass: mix(lowpass),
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
mod tests;
