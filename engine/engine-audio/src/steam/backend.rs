use super::ffi::*;
use super::loader::SteamApi;
use crate::acoustic::{
    ACOUSTIC_BLOCK_FRAMES, ACOUSTIC_DSP_SLOTS, AcousticBackend, DirectParams, ListenerAxes,
    REVERB_AMBISONICS_ORDER, REVERB_CHANNELS, ReverbIr, Spatializer, reverb_ir_size,
};
use std::ptr;
use std::sync::Arc;

/// Steam Audio context shared by the callback DSP and the `rve-acoustics` simulator, so the
/// simulator's IRs are applied by effects of the same context. Released by the last owner,
/// which is never the audio callback: backends are returned to Core before they are dropped.
pub(crate) struct SteamContext {
    pub(crate) api: Arc<SteamApi>,
    pub(crate) handle: IPLContext,
}

// The context is internally synchronized by Steam Audio and only released on drop.
unsafe impl Send for SteamContext {}
unsafe impl Sync for SteamContext {}

impl SteamContext {
    pub(crate) fn new(api: Arc<SteamApi>) -> Result<Arc<Self>, String> {
        let mut settings = IPLContextSettings {
            version: STEAMAUDIO_VERSION,
            log_callback: None,
            allocate_callback: None,
            free_callback: None,
            simd_level: IPLSIMDLevel::IPL_SIMDLEVEL_SSE2,
            flags: 0,
        };
        let mut handle = ptr::null_mut();
        let status = unsafe { (api.context_create)(&mut settings, &mut handle) };
        check_status("iplContextCreate", status)?;
        Ok(Arc::new(Self { api, handle }))
    }
}

impl Drop for SteamContext {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.api.context_release)(&mut self.handle) };
        }
    }
}

pub(crate) struct SteamBackend {
    /// Keeps the context alive until this backend's objects are released in `drop`.
    _shared: Arc<SteamContext>,
    api: Arc<SteamApi>,
    context: IPLContext,
    hrtf: IPLHRTF,
    /// One direct effect per spatializer mode, so a mode transition filters both inputs with
    /// the current parameters without mixing their histories.
    direct_effects: [[IPLDirectEffect; ACOUSTIC_DSP_SLOTS]; 2],
    binaural_effects: [IPLBinauralEffect; ACOUSTIC_DSP_SLOTS],
    panning_effects: [IPLPanningEffect; ACOUSTIC_DSP_SLOTS],
    input: IPLAudioBuffer,
    direct_output: IPLAudioBuffer,
    stereo_output: IPLAudioBuffer,
    reflection_effect: IPLReflectionEffect,
    ambisonics_decode: IPLAmbisonicsDecodeEffect,
    reverb_input: IPLAudioBuffer,
    ambisonics: IPLAudioBuffer,
    reverb_ir_size: i32,
    sample_rate: u32,
    generation: u64,
}

// The handles are uniquely owned by this backend. They are created on Core, used only by the
// single output callback after the move, and released after that callback has stopped.
unsafe impl Send for SteamBackend {}

impl SteamBackend {
    pub(crate) fn new(
        shared: Arc<SteamContext>,
        sample_rate: u32,
        generation: u64,
    ) -> Result<Self, String> {
        let mut backend = Self {
            api: Arc::clone(&shared.api),
            context: shared.handle,
            _shared: shared,
            hrtf: ptr::null_mut(),
            direct_effects: [[ptr::null_mut(); ACOUSTIC_DSP_SLOTS]; 2],
            binaural_effects: [ptr::null_mut(); ACOUSTIC_DSP_SLOTS],
            panning_effects: [ptr::null_mut(); ACOUSTIC_DSP_SLOTS],
            input: empty_buffer(),
            direct_output: empty_buffer(),
            stereo_output: empty_buffer(),
            reflection_effect: ptr::null_mut(),
            ambisonics_decode: ptr::null_mut(),
            reverb_input: empty_buffer(),
            ambisonics: empty_buffer(),
            reverb_ir_size: reverb_ir_size(sample_rate),
            sample_rate,
            generation,
        };
        backend.create_objects()?;
        Ok(backend)
    }

    fn create_objects(&mut self) -> Result<(), String> {
        let mut audio_settings = IPLAudioSettings {
            sampling_rate: self.sample_rate as i32,
            frame_size: ACOUSTIC_BLOCK_FRAMES as i32,
        };
        let mut hrtf_settings = IPLHRTFSettings {
            hrtf_type: IPLHRTFType::IPL_HRTFTYPE_DEFAULT,
            sofa_file_name: ptr::null(),
            sofa_data: ptr::null(),
            sofa_data_size: 0,
            volume: 1.0,
            norm_type: IPLHRTFNormType::IPL_HRTFNORMTYPE_RMS,
        };
        let status = unsafe {
            (self.api.hrtf_create)(
                self.context,
                &mut audio_settings,
                &mut hrtf_settings,
                &mut self.hrtf,
            )
        };
        check_status("iplHRTFCreate", status)?;

        allocate_buffer(&self.api, self.context, 1, &mut self.input)?;
        allocate_buffer(&self.api, self.context, 1, &mut self.direct_output)?;
        allocate_buffer(&self.api, self.context, 2, &mut self.stereo_output)?;
        allocate_buffer(&self.api, self.context, 1, &mut self.reverb_input)?;
        allocate_buffer(
            &self.api,
            self.context,
            REVERB_CHANNELS,
            &mut self.ambisonics,
        )?;

        let direct_settings = IPLDirectEffectSettings { num_channels: 1 };
        let binaural_settings = IPLBinauralEffectSettings { hrtf: self.hrtf };
        let mut speakers = [
            IPLVector3 {
                x: -1.0,
                y: 0.0,
                z: 0.0,
            },
            IPLVector3 {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
        ];
        let panning_settings = IPLPanningEffectSettings {
            speaker_layout: IPLSpeakerLayout {
                layout_type: IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_STEREO,
                num_speakers: 2,
                speakers: speakers.as_mut_ptr(),
            },
        };
        for slot in 0..ACOUSTIC_DSP_SLOTS {
            for mode in 0..2 {
                let mut direct = direct_settings;
                let status = unsafe {
                    (self.api.direct_effect_create)(
                        self.context,
                        &mut audio_settings,
                        &mut direct,
                        &mut self.direct_effects[mode][slot],
                    )
                };
                check_status("iplDirectEffectCreate", status)?;
            }

            let mut binaural = binaural_settings;
            let status = unsafe {
                (self.api.binaural_effect_create)(
                    self.context,
                    &mut audio_settings,
                    &mut binaural,
                    &mut self.binaural_effects[slot],
                )
            };
            check_status("iplBinauralEffectCreate", status)?;

            let mut panning = panning_settings;
            let status = unsafe {
                (self.api.panning_effect_create)(
                    self.context,
                    &mut audio_settings,
                    &mut panning,
                    &mut self.panning_effects[slot],
                )
            };
            check_status("iplPanningEffectCreate", status)?;
        }

        let mut reflection_settings = IPLReflectionEffectSettings {
            reflection_type: IPL_REFLECTIONEFFECTTYPE_CONVOLUTION,
            ir_size: self.reverb_ir_size,
            num_channels: REVERB_CHANNELS,
        };
        let status = unsafe {
            (self.api.reflection_effect_create)(
                self.context,
                &mut audio_settings,
                &mut reflection_settings,
                &mut self.reflection_effect,
            )
        };
        check_status("iplReflectionEffectCreate", status)?;
        let mut decode_settings = IPLAmbisonicsDecodeEffectSettings {
            speaker_layout: IPLSpeakerLayout {
                layout_type: IPLSpeakerLayoutType::IPL_SPEAKERLAYOUTTYPE_STEREO,
                num_speakers: 2,
                speakers: speakers.as_mut_ptr(),
            },
            hrtf: self.hrtf,
            max_order: REVERB_AMBISONICS_ORDER,
        };
        let status = unsafe {
            (self.api.ambisonics_decode_effect_create)(
                self.context,
                &mut audio_settings,
                &mut decode_settings,
                &mut self.ambisonics_decode,
            )
        };
        check_status("iplAmbisonicsDecodeEffectCreate", status)?;
        Ok(())
    }

    fn interleave_stereo_output(&self, output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2]) {
        unsafe {
            let left = std::slice::from_raw_parts(*self.stereo_output.data, ACOUSTIC_BLOCK_FRAMES);
            let right =
                std::slice::from_raw_parts(*self.stereo_output.data.add(1), ACOUSTIC_BLOCK_FRAMES);
            for frame in 0..ACOUSTIC_BLOCK_FRAMES {
                output[frame * 2] = left[frame];
                output[frame * 2 + 1] = right[frame];
            }
        }
    }

    fn apply_direct(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        params: &DirectParams,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
    ) {
        unsafe {
            ptr::copy_nonoverlapping(input.as_ptr(), *self.input.data, ACOUSTIC_BLOCK_FRAMES);
        }
        let mut direct_params = direct_effect_params(params);
        unsafe {
            (self.api.direct_effect_apply)(
                self.direct_effects[spatializer as usize][slot],
                &mut direct_params,
                &mut self.input,
                &mut self.direct_output,
            );
        }
    }

    fn apply_spatializer(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        direction: IPLVector3,
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        match spatializer {
            Spatializer::Hrtf => {
                let mut params = IPLBinauralEffectParams {
                    direction,
                    interpolation: IPLHRTFInterpolation::IPL_HRTFINTERPOLATION_BILINEAR,
                    spatial_blend: 1.0,
                    hrtf: self.hrtf,
                    peak_delays: ptr::null_mut(),
                };
                unsafe {
                    (self.api.binaural_effect_apply)(
                        self.binaural_effects[slot],
                        &mut params,
                        &mut self.direct_output,
                        &mut self.stereo_output,
                    );
                }
            }
            Spatializer::Panning => {
                let mut params = IPLPanningEffectParams { direction };
                unsafe {
                    (self.api.panning_effect_apply)(
                        self.panning_effects[slot],
                        &mut params,
                        &mut self.direct_output,
                        &mut self.stereo_output,
                    );
                }
            }
        }
        self.interleave_stereo_output(output);
    }
}

impl AcousticBackend for SteamBackend {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn device_generation(&self) -> u64 {
        self.generation
    }

    fn reset_slot(&mut self, slot: usize) {
        if slot >= ACOUSTIC_DSP_SLOTS {
            return;
        }
        reset_slot_effects(
            slot,
            [self.direct_effects[0][slot], self.direct_effects[1][slot]],
            self.binaural_effects[slot],
            self.panning_effects[slot],
            self.api.direct_effect_reset,
            self.api.binaural_effect_reset,
            self.api.panning_effect_reset,
        );
    }

    fn reset_effect(&mut self, slot: usize, spatializer: Spatializer) {
        if slot >= ACOUSTIC_DSP_SLOTS {
            return;
        }
        reset_spatializer_effect(
            slot,
            spatializer,
            self.direct_effects[spatializer as usize][slot],
            self.binaural_effects[slot],
            self.panning_effects[slot],
            self.api.direct_effect_reset,
            self.api.binaural_effect_reset,
            self.api.panning_effect_reset,
        );
    }

    fn process_voice(
        &mut self,
        slot: usize,
        spatializer: Spatializer,
        direction: [f32; 3],
        direct: &DirectParams,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        if slot >= ACOUSTIC_DSP_SLOTS {
            output.fill(0.0);
            return;
        }
        self.apply_direct(slot, spatializer, direct, input);
        self.apply_spatializer(
            slot,
            spatializer,
            IPLVector3 {
                x: direction[0],
                y: direction[1],
                z: direction[2],
            },
            output,
        );
    }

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
    ) {
        let (previous_input, current_input) = inputs;
        let (previous_output, current_output) = outputs;
        if slot >= ACOUSTIC_DSP_SLOTS {
            previous_output.fill(0.0);
            current_output.fill(0.0);
            return;
        }
        let direction = IPLVector3 {
            x: direction[0],
            y: direction[1],
            z: direction[2],
        };
        self.apply_direct(slot, previous, direct, previous_input);
        self.apply_spatializer(slot, previous, direction, previous_output);
        self.apply_direct(slot, current, direct, current_input);
        self.apply_spatializer(slot, current, direction, current_output);
    }

    fn process_reverb(
        &mut self,
        ir: &ReverbIr,
        spatializer: Spatializer,
        listener: ListenerAxes,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        self.apply_reverb(ir, spatializer, listener, input, output);
    }
}

impl SteamBackend {
    /// Applies the convolution reverb and the first-order ambisonics decode. The IR pointer is
    /// the source's triple buffer published by `rve-acoustics`; Steam Audio swaps its read side
    /// inside apply without allocating.
    fn apply_reverb(
        &mut self,
        ir: &ReverbIr,
        spatializer: Spatializer,
        listener: ListenerAxes,
        input: &[f32; ACOUSTIC_BLOCK_FRAMES],
        output: &mut [f32; ACOUSTIC_BLOCK_FRAMES * 2],
    ) {
        if ir.ir == 0 || ir.num_channels != REVERB_CHANNELS || ir.ir_size != self.reverb_ir_size {
            output.fill(0.0);
            return;
        }
        unsafe {
            ptr::copy_nonoverlapping(
                input.as_ptr(),
                *self.reverb_input.data,
                ACOUSTIC_BLOCK_FRAMES,
            );
        }
        let mut reflection = IPLReflectionEffectParams {
            reflection_type: IPL_REFLECTIONEFFECTTYPE_CONVOLUTION,
            ir: ir.ir as IPLReflectionEffectIR,
            reverb_times: [0.0; IPL_NUM_BANDS],
            eq: [1.0; IPL_NUM_BANDS],
            delay: 0,
            num_channels: REVERB_CHANNELS,
            ir_size: self.reverb_ir_size,
            tan_device: ptr::null_mut(),
            tan_slot: 0,
        };
        let vector = |value: [f32; 3]| IPLVector3 {
            x: value[0],
            y: value[1],
            z: value[2],
        };
        let mut decode = IPLAmbisonicsDecodeEffectParams {
            order: REVERB_AMBISONICS_ORDER,
            hrtf: self.hrtf,
            orientation: IPLCoordinateSpace3 {
                right: vector(listener.0),
                up: vector(listener.1),
                ahead: vector(listener.2),
                origin: vector([0.0; 3]),
            },
            binaural: if spatializer == Spatializer::Hrtf {
                IPL_TRUE
            } else {
                IPL_FALSE
            },
        };
        unsafe {
            (self.api.reflection_effect_apply)(
                self.reflection_effect,
                &mut reflection,
                &mut self.reverb_input,
                &mut self.ambisonics,
                ptr::null_mut(),
            );
            (self.api.ambisonics_decode_effect_apply)(
                self.ambisonics_decode,
                &mut decode,
                &mut self.ambisonics,
                &mut self.stereo_output,
            );
        }
        self.interleave_stereo_output(output);
    }
}

fn reset_slot_effects(
    slot: usize,
    direct: [IPLDirectEffect; 2],
    binaural: IPLBinauralEffect,
    panning: IPLPanningEffect,
    direct_reset: IplDirectEffectResetFn,
    binaural_reset: IplBinauralEffectResetFn,
    panning_reset: IplPanningEffectResetFn,
) {
    if slot >= ACOUSTIC_DSP_SLOTS {
        return;
    }
    unsafe {
        direct_reset(direct[0]);
        direct_reset(direct[1]);
        binaural_reset(binaural);
        panning_reset(panning);
    }
}

#[allow(clippy::too_many_arguments)]
fn reset_spatializer_effect(
    slot: usize,
    spatializer: Spatializer,
    direct: IPLDirectEffect,
    binaural: IPLBinauralEffect,
    panning: IPLPanningEffect,
    direct_reset: IplDirectEffectResetFn,
    binaural_reset: IplBinauralEffectResetFn,
    panning_reset: IplPanningEffectResetFn,
) {
    if slot >= ACOUSTIC_DSP_SLOTS {
        return;
    }
    unsafe {
        direct_reset(direct);
        match spatializer {
            Spatializer::Hrtf => binaural_reset(binaural),
            Spatializer::Panning => panning_reset(panning),
        }
    }
}

impl Drop for SteamBackend {
    fn drop(&mut self) {
        unsafe {
            if !self.ambisonics_decode.is_null() {
                (self.api.ambisonics_decode_effect_release)(&mut self.ambisonics_decode);
            }
            if !self.reflection_effect.is_null() {
                (self.api.reflection_effect_release)(&mut self.reflection_effect);
            }
            for buffer in [&mut self.ambisonics, &mut self.reverb_input] {
                if !buffer.data.is_null() {
                    (self.api.audio_buffer_free)(self.context, buffer);
                }
            }
            for effect in self.panning_effects.iter_mut().rev() {
                if !effect.is_null() {
                    (self.api.panning_effect_release)(effect);
                }
            }
            for effect in self.binaural_effects.iter_mut().rev() {
                if !effect.is_null() {
                    (self.api.binaural_effect_release)(effect);
                }
            }
            for effect in self.direct_effects.iter_mut().flatten().rev() {
                if !effect.is_null() {
                    (self.api.direct_effect_release)(effect);
                }
            }
            if !self.stereo_output.data.is_null() {
                (self.api.audio_buffer_free)(self.context, &mut self.stereo_output);
            }
            if !self.direct_output.data.is_null() {
                (self.api.audio_buffer_free)(self.context, &mut self.direct_output);
            }
            if !self.input.data.is_null() {
                (self.api.audio_buffer_free)(self.context, &mut self.input);
            }
            if !self.hrtf.is_null() {
                (self.api.hrtf_release)(&mut self.hrtf);
            }
        }
        // `_shared` releases the context after every object above.
    }
}

fn empty_buffer() -> IPLAudioBuffer {
    IPLAudioBuffer {
        num_channels: 0,
        num_samples: 0,
        data: ptr::null_mut(),
    }
}

/// Distance attenuation stays in the mixer (event min/max/rolloff); Steam Audio applies the
/// simulated air absorption, occlusion and frequency-dependent transmission.
fn direct_effect_params(params: &DirectParams) -> IPLDirectEffectParams {
    IPLDirectEffectParams {
        flags: IPL_DIRECTEFFECTFLAGS_APPLYAIRABSORPTION
            | IPL_DIRECTEFFECTFLAGS_APPLYOCCLUSION
            | IPL_DIRECTEFFECTFLAGS_APPLYTRANSMISSION,
        transmission_type: IPL_TRANSMISSIONTYPE_FREQDEPENDENT,
        distance_attenuation: 1.0,
        air_absorption: params.air_absorption.map(|value| value.clamp(0.0, 1.0)),
        directivity: 1.0,
        occlusion: params.occlusion.clamp(0.0, 1.0),
        transmission: params.transmission.map(|value| value.clamp(0.0, 1.0)),
    }
}

fn allocate_buffer(
    api: &SteamApi,
    context: IPLContext,
    channels: i32,
    buffer: &mut IPLAudioBuffer,
) -> Result<(), String> {
    let status = unsafe {
        (api.audio_buffer_allocate)(context, channels, ACOUSTIC_BLOCK_FRAMES as i32, buffer)
    };
    check_status("iplAudioBufferAllocate", status)
}

fn check_status(function: &str, status: i32) -> Result<(), String> {
    if status == IPL_STATUS_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "Steam Audio {function} failed with status {status}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIRECT_RESETS: AtomicUsize = AtomicUsize::new(0);
    static BINAURAL_RESETS: AtomicUsize = AtomicUsize::new(0);
    static PANNING_RESETS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn record_direct_reset(effect: IPLDirectEffect) {
        assert!(effect.is_null());
        DIRECT_RESETS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "C" fn record_binaural_reset(effect: IPLBinauralEffect) {
        assert!(effect.is_null());
        BINAURAL_RESETS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "C" fn record_panning_reset(effect: IPLPanningEffect) {
        assert!(effect.is_null());
        PANNING_RESETS.fetch_add(1, Ordering::Relaxed);
    }

    #[test]
    fn resetting_a_slot_calls_reset_functions_without_running_effects() {
        DIRECT_RESETS.store(0, Ordering::Relaxed);
        BINAURAL_RESETS.store(0, Ordering::Relaxed);
        PANNING_RESETS.store(0, Ordering::Relaxed);
        reset_slot_effects(
            0,
            [ptr::null_mut(); 2],
            ptr::null_mut(),
            ptr::null_mut(),
            record_direct_reset,
            record_binaural_reset,
            record_panning_reset,
        );
        assert_eq!(DIRECT_RESETS.load(Ordering::Relaxed), 2);
        assert_eq!(BINAURAL_RESETS.load(Ordering::Relaxed), 1);
        assert_eq!(PANNING_RESETS.load(Ordering::Relaxed), 1);

        reset_spatializer_effect(
            0,
            Spatializer::Hrtf,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            record_direct_reset,
            record_binaural_reset,
            record_panning_reset,
        );
        reset_spatializer_effect(
            0,
            Spatializer::Panning,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            record_direct_reset,
            record_binaural_reset,
            record_panning_reset,
        );
        reset_slot_effects(
            ACOUSTIC_DSP_SLOTS,
            [ptr::null_mut(); 2],
            ptr::null_mut(),
            ptr::null_mut(),
            record_direct_reset,
            record_binaural_reset,
            record_panning_reset,
        );
        assert_eq!(DIRECT_RESETS.load(Ordering::Relaxed), 4);
        assert_eq!(BINAURAL_RESETS.load(Ordering::Relaxed), 2);
        assert_eq!(PANNING_RESETS.load(Ordering::Relaxed), 2);
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn steam_audio_hrtf_distinguishes_front_and_rear_directions() {
        let _test_guard = crate::steam_audio_test_guard();
        let path = std::env::var_os("RVE_STEAM_AUDIO_LIB")
            .expect("set RVE_STEAM_AUDIO_LIB to the official Steam Audio 4.8.1 library");
        let api = Arc::new(SteamApi::load(std::path::Path::new(&path)).unwrap());
        let context = SteamContext::new(api).unwrap();
        let mut backend = SteamBackend::new(context, 48_000, 1).unwrap();
        let input = std::array::from_fn(|frame| {
            let value = (frame as u32)
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            (value as i32 as f32) / i32::MAX as f32
        });
        let mut front = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        let mut rear = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        backend.process_voice(
            0,
            Spatializer::Hrtf,
            [0.0, 0.0, -1.0],
            &DirectParams::NEUTRAL,
            &input,
            &mut front,
        );
        backend.reset_effect(0, Spatializer::Hrtf);
        backend.process_voice(
            0,
            Spatializer::Hrtf,
            [0.0, 0.0, 1.0],
            &DirectParams::NEUTRAL,
            &input,
            &mut rear,
        );

        let channel_energy = |samples: &[f32; ACOUSTIC_BLOCK_FRAMES * 2], channel: usize| {
            samples
                .iter()
                .skip(channel)
                .step_by(2)
                .map(|sample| sample * sample)
                .sum::<f32>()
                / ACOUSTIC_BLOCK_FRAMES as f32
        };
        let front_left = channel_energy(&front, 0).sqrt();
        let front_right = channel_energy(&front, 1).sqrt();
        let left_right_difference = (front_left - front_right).abs();
        assert!(
            left_right_difference < front_left.max(front_right) * 0.05,
            "front source should be symmetric: left={front_left}, right={front_right}"
        );
        let difference = front
            .iter()
            .zip(rear.iter())
            .map(|(front, rear)| (front - rear) * (front - rear))
            .sum::<f32>()
            .sqrt();
        assert!(difference > 0.01, "front and rear outputs were too similar");
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn steam_audio_hrtf_places_a_right_sine_in_the_right_channel() {
        let _test_guard = crate::steam_audio_test_guard();
        let path = std::env::var_os("RVE_STEAM_AUDIO_LIB")
            .expect("set RVE_STEAM_AUDIO_LIB to the official Steam Audio 4.8.1 library");
        let api = Arc::new(SteamApi::load(std::path::Path::new(&path)).unwrap());
        let context = SteamContext::new(api).unwrap();
        let mut backend = SteamBackend::new(context, 48_000, 1).unwrap();
        let input = std::array::from_fn(|frame| (TAU * 440.0 * frame as f32 / 48_000.0).sin());
        let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        backend.process_voice(
            0,
            Spatializer::Hrtf,
            [1.0, 0.0, 0.0],
            &DirectParams::NEUTRAL,
            &input,
            &mut output,
        );

        let left = output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| frame[0] * frame[0])
            .sum::<f32>();
        let right = output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| frame[1] * frame[1])
            .sum::<f32>();
        assert!(right > left, "right={right}, left={left}");
    }
}
