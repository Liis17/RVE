//! Block-based spatial audio processing for the output mixer.

use crate::mixer::ListenerEpoch;

/// Output mode used for spatial voices when an acoustic backend is available.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Spatializer {
    /// HRTF binaural processing, intended for headphones.
    #[default]
    Hrtf,
    /// Speaker panning.
    Panning,
}

/// One DSP block processed by an acoustic backend.
pub const ACOUSTIC_BLOCK_FRAMES: usize = 256;

/// Maximum number of audible spatial voices that use Steam Audio DSP per block.
///
/// The limit bounds callback cost; other real voices keep the mixer's existing panning path.
pub const MAX_STEAM_AUDIO_VOICES: usize = 32;

/// Length of the simulated listener-centric reverb IR, in seconds. One second covers typical
/// rooms while keeping the convolution cost in the callback bounded.
pub const REVERB_DURATION_SECONDS: f32 = 1.0;
/// Ambisonics order of the reverb IR: first order (4 channels) gives a diffuse, directional
/// tail at the lowest convolution cost.
pub const REVERB_AMBISONICS_ORDER: i32 = 1;
/// Channels of a first-order ambisonics IR.
pub const REVERB_CHANNELS: i32 = (REVERB_AMBISONICS_ORDER + 1) * (REVERB_AMBISONICS_ORDER + 1);

/// IR length in samples for a device rate.
pub(crate) fn reverb_ir_size(sample_rate: u32) -> i32 {
    (REVERB_DURATION_SECONDS * sample_rate as f32).ceil() as i32
}

/// Listener orientation for ambisonics decoding: right, up and ahead axes in world space.
pub type ListenerAxes = ([f32; 3], [f32; 3], [f32; 3]);

/// Listener-centric reverb impulse response published by `rve-acoustics`.
///
/// `ir` points into the triple buffer of a Steam Audio source owned by `rve-acoustics`; the
/// source stays alive until the callback acknowledges a newer `serial` or the thread stops.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReverbIr {
    pub ir: usize,
    pub num_channels: i32,
    pub ir_size: i32,
    pub serial: u64,
    pub device_generation: u64,
    /// World and listener state the IR was simulated for.
    pub epoch: ListenerEpoch,
}

/// DSP slot capacity for real voices and their fade-out tails.
pub(crate) const ACOUSTIC_DSP_SLOTS: usize = 128;

/// Direct-path parameters produced by acoustic simulation for one voice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectParams {
    /// Fraction of the direct sound that reaches the listener unobstructed, `0..=1`.
    pub occlusion: f32,
    /// Fraction transmitted through occluders per band (400 Hz, 2.5 kHz, 15 kHz), `0..=1`.
    pub transmission: [f32; 3],
    /// Air absorption gain per band, `0..=1`.
    pub air_absorption: [f32; 3],
}

impl DirectParams {
    /// Parameters that leave the signal unchanged.
    pub const NEUTRAL: Self = Self {
        occlusion: 1.0,
        transmission: [1.0; 3],
        air_absorption: [1.0; 3],
    };

    /// Broadband gain estimate used to rank voices: the occluded share passes through
    /// transmission, as in Steam Audio's frequency-dependent direct effect, then air absorption.
    pub fn audibility(&self) -> f32 {
        let mean = |values: [f32; 3]| (values[0] + values[1] + values[2]) / 3.0;
        let occlusion = self.occlusion.clamp(0.0, 1.0);
        let passed = occlusion + (1.0 - occlusion) * mean(self.transmission).clamp(0.0, 1.0);
        let gain = passed * mean(self.air_absorption).clamp(0.0, 1.0);
        if gain.is_finite() { gain } else { 1.0 }
    }
}

impl Default for DirectParams {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// DSP that is created and destroyed by the `rve-audio` Core thread and applied by the callback.
/// Implementations must not allocate or lock in processing or reset methods.
pub trait AcousticBackend: Send {
    /// Sample rate used to create this backend.
    fn sample_rate(&self) -> u32;

    /// Generation of the output-device configuration that owns this backend.
    fn device_generation(&self) -> u64;

    /// Clears state before a mixer slot is assigned to a new voice.
    fn reset_slot(&mut self, slot: usize);

    /// Clears one spatializer's state, including its own direct stage, before switching a live
    /// slot to it.
    fn reset_effect(&mut self, slot: usize, spatializer: Spatializer);

    /// Processes one mono spatial share into interleaved stereo samples.
    fn process_voice(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
        direct: &DirectParams,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    );

    /// Processes both mode-specific inputs during a one-block spatializer transition. Each mode
    /// has its own direct stage, so both inputs receive the current direct parameters without
    /// sharing filter history.
    #[allow(clippy::too_many_arguments)]
    fn process_voice_pair(
        &mut self,
        slot: usize,
        previous: Spatializer,
        current: Spatializer,
        direction: [f32; 3],
        direct: &DirectParams,
        inputs: (&[f32; ACOUSTIC_BLOCK_FRAMES], &[f32; ACOUSTIC_BLOCK_FRAMES]),
        outputs: (
            &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
            &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
        ),
    );

    /// Convolves the mono reverb send with the listener-centric IR and decodes it to stereo
    /// (binaural for HRTF, panning for speakers). The IR stays owned by `rve-acoustics`.
    fn process_reverb(
        &mut self,
        ir: &ReverbIr,
        spatializer: Spatializer,
        listener: ListenerAxes,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        let _ = (ir, spatializer, listener, input);
        output.fill(0.0);
    }
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StatefulAcousticEvent {
    ResetSlot(usize),
    ResetEffect(usize, Spatializer),
    Process(usize, Spatializer, [f32; 3]),
    ProcessPair(usize, Spatializer, Spatializer, [f32; 3]),
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct StatefulAcousticProbe {
    events: std::sync::Arc<std::sync::Mutex<Vec<StatefulAcousticEvent>>>,
    direct_applications: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Последний сэмпл входа, который получил direct-этап каждого режима (f32 в битах).
    last_direct_input: std::sync::Arc<[std::sync::atomic::AtomicU32; 2]>,
}

#[cfg(test)]
impl StatefulAcousticProbe {
    pub(crate) fn last_direct_input(&self, spatializer: Spatializer) -> f32 {
        f32::from_bits(
            self.last_direct_input[spatializer as usize].load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub(crate) fn events(&self) -> Vec<StatefulAcousticEvent> {
        self.events.lock().unwrap().clone()
    }

    pub(crate) fn clear_events(&self) {
        self.events.lock().unwrap().clear();
    }

    pub(crate) fn direct_applications(&self) -> usize {
        self.direct_applications
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Test backend with two-tap histories in its per-spatializer direct and spatializer stages.
#[cfg(test)]
pub(crate) struct StatefulAcousticBackend {
    sample_rate: u32,
    generation: u64,
    probe: StatefulAcousticProbe,
    direct_history: [[f32; ACOUSTIC_DSP_SLOTS]; 2],
    hrtf_history: [f32; ACOUSTIC_DSP_SLOTS],
    panning_history: [f32; ACOUSTIC_DSP_SLOTS],
}

#[cfg(test)]
impl StatefulAcousticBackend {
    pub(crate) fn new(sample_rate: u32, generation: u64) -> (Self, StatefulAcousticProbe) {
        let probe = StatefulAcousticProbe::default();
        (
            Self {
                sample_rate,
                generation,
                probe: probe.clone(),
                direct_history: [[0.0; ACOUSTIC_DSP_SLOTS]; 2],
                hrtf_history: [0.0; ACOUSTIC_DSP_SLOTS],
                panning_history: [0.0; ACOUSTIC_DSP_SLOTS],
            },
            probe,
        )
    }

    fn record(&self, event: StatefulAcousticEvent) {
        self.probe.events.lock().unwrap().push(event);
    }

    fn apply_direct(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        params: &DirectParams,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        direct: &mut [f32; ACOUSTIC_BLOCK_FRAMES],
    ) {
        self.probe
            .direct_applications
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.probe.last_direct_input[spatializer as usize].store(
            input[ACOUSTIC_BLOCK_FRAMES - 1].to_bits(),
            std::sync::atomic::Ordering::Relaxed,
        );
        let gain = params.audibility();
        let history = &mut self.direct_history[spatializer as usize][slot];
        for (source, output) in input.iter().copied().zip(direct.iter_mut()) {
            *output = (source + *history) * 0.5 * gain;
            *history = source;
        }
    }

    fn apply_spatializer(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
        direct: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        let history = match spatializer {
            Spatializer::Hrtf => &mut self.hrtf_history[slot],
            Spatializer::Panning => &mut self.panning_history[slot],
        };
        let angle = (direction[0].clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let (left, right) = (angle.cos(), angle.sin());
        let mode_gain = if spatializer == Spatializer::Hrtf {
            0.75
        } else {
            1.0
        };
        for (frame, sample) in direct.iter().copied().enumerate() {
            let processed = (sample + *history) * 0.5 * mode_gain;
            *history = sample;
            output[frame * 2] = processed * left;
            output[frame * 2 + 1] = processed * right;
        }
    }
}

#[cfg(test)]
impl AcousticBackend for StatefulAcousticBackend {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn device_generation(&self) -> u64 {
        self.generation
    }

    fn reset_slot(&mut self, slot: usize) {
        if slot < ACOUSTIC_DSP_SLOTS {
            self.direct_history[0][slot] = 0.0;
            self.direct_history[1][slot] = 0.0;
            self.hrtf_history[slot] = 0.0;
            self.panning_history[slot] = 0.0;
            self.record(StatefulAcousticEvent::ResetSlot(slot));
        }
    }

    fn reset_effect(&mut self, slot: usize, spatializer: Spatializer) {
        if slot >= ACOUSTIC_DSP_SLOTS {
            return;
        }
        self.direct_history[spatializer as usize][slot] = 0.0;
        match spatializer {
            Spatializer::Hrtf => self.hrtf_history[slot] = 0.0,
            Spatializer::Panning => self.panning_history[slot] = 0.0,
        }
        self.record(StatefulAcousticEvent::ResetEffect(slot, spatializer));
    }

    fn process_voice(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
        params: &DirectParams,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        if slot >= ACOUSTIC_DSP_SLOTS {
            output.fill(0.0);
            return;
        }
        let mut direct = [0.0; ACOUSTIC_BLOCK_FRAMES];
        self.apply_direct(slot, spatializer, params, input, &mut direct);
        self.apply_spatializer(slot, spatializer, direction, &direct, output);
        self.record(StatefulAcousticEvent::Process(slot, spatializer, direction));
    }

    fn process_voice_pair(
        &mut self,
        slot: usize,
        previous: Spatializer,
        current: Spatializer,
        direction: [f32; 3],
        params: &DirectParams,
        inputs: (&[f32; ACOUSTIC_BLOCK_FRAMES], &[f32; ACOUSTIC_BLOCK_FRAMES]),
        outputs: (
            &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
            &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
        ),
    ) {
        let (previous_input, current_input) = inputs;
        let (previous_output, current_output) = outputs;
        if slot >= ACOUSTIC_DSP_SLOTS {
            previous_output.fill(0.0);
            current_output.fill(0.0);
            return;
        }
        let mut direct = [0.0; ACOUSTIC_BLOCK_FRAMES];
        self.apply_direct(slot, previous, params, previous_input, &mut direct);
        self.apply_spatializer(slot, previous, direction, &direct, previous_output);
        self.apply_direct(slot, current, params, current_input, &mut direct);
        self.apply_spatializer(slot, current, direction, &direct, current_output);
        self.record(StatefulAcousticEvent::ProcessPair(
            slot, previous, current, direction,
        ));
    }
}

#[cfg(test)]
pub(crate) struct TestAcousticBackend {
    sample_rate: u32,
    device_generation: u64,
    /// Serial of the last reverb IR applied, `0` before the first.
    pub(crate) reverb_serial: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Peak of the last reverb bus block (`f32` bits).
    pub(crate) reverb_input_peak: std::sync::Arc<std::sync::atomic::AtomicU32>,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    last_block_frames: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    resets: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl TestAcousticBackend {
    pub(crate) fn new(
        sample_rate: u32,
        device_generation: u64,
    ) -> (
        Self,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let last_block_frames = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let resets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (
            Self {
                sample_rate,
                device_generation,
                reverb_serial: std::sync::Arc::default(),
                reverb_input_peak: std::sync::Arc::default(),
                calls: std::sync::Arc::clone(&calls),
                last_block_frames: std::sync::Arc::clone(&last_block_frames),
                resets: std::sync::Arc::clone(&resets),
            },
            calls,
            last_block_frames,
            resets,
        )
    }
}

#[cfg(test)]
impl AcousticBackend for TestAcousticBackend {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn device_generation(&self) -> u64 {
        self.device_generation
    }

    fn reset_slot(&mut self, _slot: usize) {
        self.resets
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn reset_effect(&mut self, _slot: usize, _spatializer: Spatializer) {
        self.resets
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn process_voice(
        &mut self,
        _slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
        params: &DirectParams,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.last_block_frames
            .store(input.len(), std::sync::atomic::Ordering::Relaxed);
        let pan = direction[0].clamp(-1.0, 1.0);
        let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        let left = angle.cos();
        let right = angle.sin();
        let mode_gain = if spatializer == Spatializer::Hrtf {
            0.75
        } else {
            1.0
        } * params.audibility();
        for (frame, sample) in input.iter().copied().enumerate() {
            output[frame * 2] = sample * left * mode_gain;
            output[frame * 2 + 1] = sample * right * mode_gain;
        }
    }

    fn process_voice_pair(
        &mut self,
        slot: usize,
        previous: Spatializer,
        current: Spatializer,
        direction: [f32; 3],
        params: &DirectParams,
        inputs: (&[f32; ACOUSTIC_BLOCK_FRAMES], &[f32; ACOUSTIC_BLOCK_FRAMES]),
        outputs: (
            &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
            &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
        ),
    ) {
        let (previous_input, current_input) = inputs;
        let (previous_output, current_output) = outputs;
        self.process_voice(
            slot,
            previous,
            direction,
            params,
            previous_input,
            previous_output,
        );
        self.process_voice(
            slot,
            current,
            direction,
            params,
            current_input,
            current_output,
        );
    }

    /// Reverb stand-in: the send at half level in both channels, tagged by IR serial.
    fn process_reverb(
        &mut self,
        ir: &ReverbIr,
        _spatializer: Spatializer,
        _listener: ListenerAxes,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        self.reverb_serial
            .store(ir.serial, std::sync::atomic::Ordering::Relaxed);
        let peak = input
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        self.reverb_input_peak
            .store(peak.to_bits(), std::sync::atomic::Ordering::Relaxed);
        for (frame, sample) in input.iter().enumerate() {
            output[frame * 2] = sample * 0.5;
            output[frame * 2 + 1] = sample * 0.5;
        }
    }
}
