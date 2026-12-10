//! Block-based spatial audio processing for the output mixer.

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

/// DSP slot capacity for real voices and their fade-out tails.
pub(crate) const ACOUSTIC_DSP_SLOTS: usize = 128;

/// DSP that is created and destroyed by the `rve-audio` Core thread and applied by the callback.
/// Implementations must not allocate or lock in `process_voice` or `reset_slot`.
pub trait AcousticBackend: Send {
    /// Sample rate used to create this backend.
    fn sample_rate(&self) -> u32;

    /// Generation of the output-device configuration that owns this backend.
    fn device_generation(&self) -> u64;

    /// Clears state before a mixer slot is assigned to a new voice.
    fn reset_slot(&mut self, slot: usize);

    /// Processes one mono spatial share into interleaved stereo samples.
    fn process_voice(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    );
}

#[cfg(test)]
pub(crate) struct TestAcousticBackend {
    sample_rate: u32,
    device_generation: u64,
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

    fn process_voice(
        &mut self,
        _slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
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
        };
        for (frame, sample) in input.iter().copied().enumerate() {
            output[frame * 2] = sample * left * mode_gain;
            output[frame * 2 + 1] = sample * right * mode_gain;
        }
    }
}
