//! Эффекты шины группы: low-pass и high-pass (biquad второго порядка) и реверберация Freeverb.
//!
//! Буферы реверберации выделяются в [`Bus::new`] до запуска устройства; обработка в callback
//! не выделяет память и не берёт блокировок.

use engine_scene::{AudioGroupEffects, AudioReverb};
use std::f32::consts::{FRAC_1_SQRT_2, PI};

/// Задержки гребенчатых фильтров Freeverb при 44.1 kHz.
const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
/// Задержки всепропускающих фильтров Freeverb при 44.1 kHz.
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
/// Сдвиг задержек правого канала для стереобазы.
const STEREO_SPREAD: usize = 23;
const FIXED_GAIN: f32 = 0.015;
const SCALE_ROOM: f32 = 0.28;
const OFFSET_ROOM: f32 = 0.7;
const SCALE_DAMP: f32 = 0.4;
const ALLPASS_FEEDBACK: f32 = 0.5;
/// Значения хвоста меньше этого обнуляются: затухающие субнормальные числа резко замедляют
/// арифметику на x86 и могли бы привести к underrun в callback.
const DENORMAL_FLOOR: f32 = 1.0e-20;

fn flush_denormal(value: f32) -> f32 {
    if value.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        value
    }
}

/// Biquad (RBJ cookbook, direct form I) по двум каналам.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    state: [[f32; 4]; 2],
}

#[derive(Clone, Copy)]
enum FilterKind {
    LowPass,
    HighPass,
}

impl Biquad {
    fn new(kind: FilterKind, cutoff: f32, rate: u32) -> Self {
        let nyquist_guard = rate as f32 * 0.45;
        let cutoff = cutoff.clamp(1.0, nyquist_guard);
        let omega = 2.0 * PI * cutoff / rate as f32;
        let (sin, cos) = omega.sin_cos();
        let alpha = sin / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match kind {
            FilterKind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            FilterKind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            state: [[0.0; 4]; 2],
        }
    }

    fn process(&mut self, channel: usize, input: f32) -> f32 {
        let [x1, x2, y1, y2] = &mut self.state[channel];
        let output =
            self.b0 * input + self.b1 * *x1 + self.b2 * *x2 - self.a1 * *y1 - self.a2 * *y2;
        *x2 = *x1;
        *x1 = input;
        *y2 = *y1;
        *y1 = output;
        // Нечисловое состояние не восстанавливается само: сбрасываем фильтр.
        if !output.is_finite() {
            self.state[channel] = [0.0; 4];
            return 0.0;
        }
        output
    }

    fn set_cutoff(&mut self, kind: FilterKind, cutoff: f32, rate: u32) {
        let state = self.state;
        *self = Self::new(kind, cutoff, rate);
        self.state = state;
    }
}

struct Comb {
    buffer: Box<[f32]>,
    index: usize,
    filter_store: f32,
}

impl Comb {
    fn new(length: usize) -> Self {
        Self {
            buffer: vec![0.0; length.max(1)].into_boxed_slice(),
            index: 0,
            filter_store: 0.0,
        }
    }

    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let output = self.buffer[self.index];
        self.filter_store = flush_denormal(output * (1.0 - damp) + self.filter_store * damp);
        self.buffer[self.index] = flush_denormal(input + self.filter_store * feedback);
        self.index = (self.index + 1) % self.buffer.len();
        output
    }

    fn clear(&mut self) {
        self.buffer.fill(0.0);
        self.filter_store = 0.0;
    }
}

struct Allpass {
    buffer: Box<[f32]>,
    index: usize,
}

impl Allpass {
    fn new(length: usize) -> Self {
        Self {
            buffer: vec![0.0; length.max(1)].into_boxed_slice(),
            index: 0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let output = delayed - input;
        self.buffer[self.index] = flush_denormal(input + delayed * ALLPASS_FEEDBACK);
        self.index = (self.index + 1) % self.buffer.len();
        output
    }

    fn clear(&mut self) {
        self.buffer.fill(0.0);
    }
}

/// Стерео-реверберация Freeverb: 8 гребенчатых и 4 всепропускающих фильтра на канал.
struct Reverb {
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<Allpass>; 2],
}

impl Reverb {
    fn new(rate: u32) -> Self {
        let scale = |samples: usize| samples * rate as usize / 44_100;
        let channel = |spread: usize| {
            (
                COMB_TUNING
                    .iter()
                    .map(|&length| Comb::new(scale(length + spread)))
                    .collect(),
                ALLPASS_TUNING
                    .iter()
                    .map(|&length| Allpass::new(scale(length + spread)))
                    .collect(),
            )
        };
        let (left_combs, left_allpasses) = channel(0);
        let (right_combs, right_allpasses) = channel(STEREO_SPREAD);
        Self {
            combs: [left_combs, right_combs],
            allpasses: [left_allpasses, right_allpasses],
        }
    }

    fn clear(&mut self) {
        self.combs.iter_mut().flatten().for_each(Comb::clear);
        self.allpasses.iter_mut().flatten().for_each(Allpass::clear);
    }

    /// Возвращает обработанный сигнал для одного кадра; вход — моно-сумма каналов.
    fn process(&mut self, input: f32, params: AudioReverb) -> [f32; 2] {
        let feedback = params.room_size * SCALE_ROOM + OFFSET_ROOM;
        let damp = params.damping * SCALE_DAMP;
        let input = input * FIXED_GAIN;
        let mut out = [0.0; 2];
        for (channel, value) in out.iter_mut().enumerate() {
            let mut sum = 0.0;
            for comb in &mut self.combs[channel] {
                sum += comb.process(input, feedback, damp);
            }
            for allpass in &mut self.allpasses[channel] {
                sum = allpass.process(sum);
            }
            *value = sum;
        }
        out
    }
}

const LOWPASS_TRANSPARENT_HZ: f32 = 22_000.0;
const HIGHPASS_TRANSPARENT_HZ: f32 = 10.0;

struct FilterRamp {
    filter: Option<Biquad>,
    current_hz: f32,
    target_hz: f32,
    mix: f32,
    target_mix: f32,
    remaining: u32,
    disable_after: bool,
}

impl FilterRamp {
    fn new(transparent_hz: f32) -> Self {
        Self {
            filter: None,
            current_hz: transparent_hz,
            target_hz: transparent_hz,
            mix: 0.0,
            target_mix: 0.0,
            remaining: 0,
            disable_after: false,
        }
    }

    fn set(&mut self, kind: FilterKind, cutoff: f32, rate: u32, frames: u32) {
        let enabled = cutoff.is_finite() && cutoff > 0.0;
        let transparent = match kind {
            FilterKind::LowPass => LOWPASS_TRANSPARENT_HZ,
            FilterKind::HighPass => HIGHPASS_TRANSPARENT_HZ,
        };
        if enabled && self.filter.is_none() {
            self.current_hz = transparent;
            self.filter = Some(Biquad::new(kind, transparent, rate));
            self.mix = 0.0;
        }
        if !enabled && self.filter.is_none() {
            self.current_hz = transparent;
            self.target_hz = transparent;
            self.remaining = 0;
            return;
        }
        let target_hz = if enabled { cutoff } else { transparent };
        let target_mix = if enabled { 1.0 } else { 0.0 };
        let disable_after = !enabled;
        if self.target_hz == target_hz
            && self.target_mix == target_mix
            && self.disable_after == disable_after
        {
            return;
        }
        self.target_hz = target_hz;
        self.target_mix = target_mix;
        self.remaining = frames;
        self.disable_after = disable_after;
        if frames == 0 {
            self.current_hz = self.target_hz;
            if self.disable_after {
                self.filter = None;
                self.mix = 0.0;
                self.disable_after = false;
            } else if let Some(filter) = self.filter.as_mut() {
                filter.set_cutoff(kind, self.current_hz, rate);
                self.mix = 1.0;
            }
        }
    }

    fn advance(&mut self, kind: FilterKind, rate: u32) {
        if self.remaining > 0 {
            self.current_hz += (self.target_hz - self.current_hz) / self.remaining as f32;
            self.mix += (self.target_mix - self.mix) / self.remaining as f32;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current_hz = self.target_hz;
            }
            if let Some(filter) = self.filter.as_mut() {
                filter.set_cutoff(kind, self.current_hz, rate);
            }
        }
    }

    fn finish_frame(&mut self) {
        if self.remaining == 0 && self.disable_after {
            self.filter = None;
            self.mix = 0.0;
            self.target_mix = 0.0;
            self.disable_after = false;
        }
    }

    fn process(&mut self, channel: usize, input: f32) -> f32 {
        self.filter.as_mut().map_or(input, |filter| {
            let filtered = filter.process(channel, input);
            input + (filtered - input) * self.mix
        })
    }

    fn is_bypassed(&self) -> bool {
        self.filter.is_none()
    }
}

struct ReverbRamp {
    current: Option<AudioReverb>,
    target: Option<AudioReverb>,
    remaining: u32,
    disable_after: bool,
}

impl ReverbRamp {
    fn new() -> Self {
        Self {
            current: None,
            target: None,
            remaining: 0,
            disable_after: false,
        }
    }

    fn set(&mut self, mut target: Option<AudioReverb>, frames: u32, reverb: &mut Reverb) {
        if (target.is_none() && self.disable_after)
            || (target.is_some() && !self.disable_after && target == self.target)
        {
            return;
        }
        if self.current.is_none()
            && let Some(mut start) = target
        {
            reverb.clear();
            start.wet = 0.0;
            self.current = Some(start);
        }
        if self.current.is_none() {
            self.target = None;
            self.remaining = 0;
            self.disable_after = false;
            return;
        }
        self.disable_after = target.is_none();
        if target.is_none()
            && let Some(mut stop) = self.current
        {
            stop.wet = 0.0;
            target = Some(stop);
        }
        self.target = target;
        self.remaining = frames;
        if frames == 0 {
            self.current = if self.disable_after { None } else { target };
            self.disable_after = false;
        }
    }

    fn advance(&mut self) -> Option<AudioReverb> {
        if let (Some(current), Some(target)) = (self.current.as_mut(), self.target)
            && self.remaining > 0
        {
            current.room_size += (target.room_size - current.room_size) / self.remaining as f32;
            current.damping += (target.damping - current.damping) / self.remaining as f32;
            current.wet += (target.wet - current.wet) / self.remaining as f32;
            self.remaining -= 1;
            if self.remaining == 0 {
                *current = target;
            }
        }
        self.current
    }

    fn finish_frame(&mut self) {
        if self.remaining == 0 && self.disable_after {
            self.current = None;
            self.target = None;
            self.disable_after = false;
        }
    }

    fn is_bypassed(&self) -> bool {
        self.current.is_none()
    }
}

/// Шина группы: фиксированные DSP-состояния и рампы параметров.
pub struct Bus {
    rate: u32,
    lowpass: FilterRamp,
    highpass: FilterRamp,
    reverb: Reverb,
    reverb_ramp: ReverbRamp,
}

impl Bus {
    /// Выделяет буферы реверберации для частоты устройства. Вызывать вне callback.
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            lowpass: FilterRamp::new(LOWPASS_TRANSPARENT_HZ),
            highpass: FilterRamp::new(HIGHPASS_TRANSPARENT_HZ),
            reverb: Reverb::new(rate),
            reverb_ramp: ReverbRamp::new(),
        }
    }

    /// Меняет эффекты немедленно, сохраняя совместимость базового API.
    pub fn set(&mut self, effects: AudioGroupEffects) {
        self.set_with_fade(effects, 0);
    }

    /// Рампа частот и реверберации выполняется сэмпл за сэмплом без аллокаций.
    pub fn set_with_fade(&mut self, effects: AudioGroupEffects, frames: u32) {
        self.lowpass
            .set(FilterKind::LowPass, effects.lowpass_hz, self.rate, frames);
        self.highpass
            .set(FilterKind::HighPass, effects.highpass_hz, self.rate, frames);
        self.reverb_ramp
            .set(effects.reverb, frames, &mut self.reverb);
    }

    #[cfg(test)]
    pub(crate) fn ramps_remaining(&self) -> (u32, u32, u32) {
        (
            self.lowpass.remaining,
            self.highpass.remaining,
            self.reverb_ramp.remaining,
        )
    }

    /// Шина без эффектов пропускает сигнал без изменений.
    pub fn is_bypassed(&self) -> bool {
        self.lowpass.is_bypassed() && self.highpass.is_bypassed() && self.reverb_ramp.is_bypassed()
    }

    /// Обрабатывает interleaved-стерео блок на месте.
    pub fn process(&mut self, stereo: &mut [f32]) {
        if self.is_bypassed() {
            return;
        }
        for frame in stereo.as_chunks_mut::<2>().0 {
            self.lowpass.advance(FilterKind::LowPass, self.rate);
            self.highpass.advance(FilterKind::HighPass, self.rate);
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = self.lowpass.process(channel, *sample);
                *sample = self.highpass.process(channel, *sample);
            }
            if let Some(params) = self.reverb_ramp.advance() {
                let input = (frame[0] + frame[1]) * 0.5;
                let wet = self.reverb.process(input, params);
                frame[0] += wet[0] * params.wet;
                frame[1] += wet[1] * params.wet;
            }
            self.lowpass.finish_frame();
            self.highpass.finish_frame();
            self.reverb_ramp.finish_frame();
        }
    }
}

#[cfg(test)]
mod tests;
