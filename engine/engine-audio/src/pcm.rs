//! Воспроизведение готового PCM-буфера на устройстве по умолчанию в обход микшера.
//!
//! Нужен для звука вне игрового `AudioEngine`, например у видео-сплешскринов до запуска
//! сцены. Буфер interleaved `f32` пересэмплируется линейной интерполяцией под частоту
//! устройства; каналы источника раскладываются на каналы устройства по порядку, моно
//! дублируется во все каналы.

use std::sync::Arc;

/// Позиция чтения PCM-буфера с пересэмплированием в частоту устройства.
#[derive(Clone, Debug)]
pub struct PcmCursor {
    samples: Arc<[f32]>,
    channels: usize,
    /// Позиция в кадрах источника.
    position: f64,
    /// Кадров источника на один кадр устройства.
    step: f64,
}

impl PcmCursor {
    /// `start_seconds` пропускает начало буфера, например если устройство открылось позже видео.
    pub fn new(
        samples: Arc<[f32]>,
        source_rate: u32,
        source_channels: u16,
        device_rate: u32,
        start_seconds: f32,
    ) -> Self {
        Self {
            samples,
            channels: usize::from(source_channels.max(1)),
            position: f64::from(start_seconds.max(0.0)) * f64::from(source_rate),
            step: f64::from(source_rate) / f64::from(device_rate.max(1)),
        }
    }

    /// Буфер прочитан до конца.
    pub fn finished(&self) -> bool {
        self.position >= self.frames() as f64
    }

    fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }

    /// Заполняет interleaved `output` с `device_channels` каналами; после конца — тишина.
    pub fn fill(&mut self, output: &mut [f32], device_channels: usize) {
        let frames = self.frames();
        for frame in output.chunks_mut(device_channels.max(1)) {
            let index = self.position.floor() as usize;
            if index >= frames {
                frame.fill(0.0);
                continue;
            }
            let next = (index + 1).min(frames - 1);
            let fraction = (self.position - index as f64) as f32;
            for (channel, sample) in frame.iter_mut().enumerate() {
                let source = if self.channels == 1 { 0 } else { channel };
                *sample = if source < self.channels {
                    let a = self.samples[index * self.channels + source];
                    let b = self.samples[next * self.channels + source];
                    a + (b - a) * fraction
                } else {
                    0.0
                };
            }
            self.position += self.step;
        }
    }
}

#[cfg(feature = "device")]
pub use device::{PcmPlayback, play_pcm};

#[cfg(feature = "device")]
mod device {
    use super::PcmCursor;
    use crate::output::choose_config;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
    use std::sync::Arc;

    /// Идущее воспроизведение; drop останавливает поток устройства.
    pub struct PcmPlayback {
        _stream: cpal::Stream,
    }

    /// Начинает воспроизведение буфера с `start_seconds` на устройстве по умолчанию.
    pub fn play_pcm(
        samples: Arc<[f32]>,
        sample_rate: u32,
        channels: u16,
        start_seconds: f32,
    ) -> Result<PcmPlayback, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "устройство вывода не найдено".to_owned())?;
        let default = device
            .default_output_config()
            .map_err(|error| error.to_string());
        let ranges = device
            .supported_output_configs()
            .map(|ranges| ranges.collect::<Vec<_>>())
            .map_err(|error| error.to_string());
        let config = choose_config(default, ranges)?;
        let stream_config = config.config();
        let cursor = PcmCursor::new(
            samples,
            sample_rate,
            channels,
            stream_config.sample_rate,
            start_seconds,
        );
        let stream = match config.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, stream_config, cursor),
            SampleFormat::I32 => build::<i32>(&device, stream_config, cursor),
            SampleFormat::I16 => build::<i16>(&device, stream_config, cursor),
            SampleFormat::U16 => build::<u16>(&device, stream_config, cursor),
            other => return Err(format!("формат сэмплов {other:?} не поддерживается")),
        }
        .map_err(|error| format!("поток вывода: {error}"))?;
        stream
            .play()
            .map_err(|error| format!("запуск потока: {error}"))?;
        Ok(PcmPlayback { _stream: stream })
    }

    fn build<T>(
        device: &cpal::Device,
        config: StreamConfig,
        mut cursor: PcmCursor,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = usize::from(config.channels);
        // Буфер выделяется до запуска потока: callback не выделяет память.
        let mut scratch = vec![0.0f32; 8192 * channels.max(1)];
        device.build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                for chunk in data.chunks_mut(scratch.len()) {
                    let buffer = &mut scratch[..chunk.len()];
                    cursor.fill(buffer, channels);
                    for (sample, value) in chunk.iter_mut().zip(buffer.iter()) {
                        *sample = T::from_sample(*value);
                    }
                }
            },
            |error: cpal::Error| log::warn!("звук сплешскрина: {error}"),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_is_duplicated_and_resampled_linearly() {
        let mut cursor = PcmCursor::new(Arc::from([0.0, 1.0, 0.0]), 2, 1, 4, 0.0);
        let mut output = [9.0; 8];
        cursor.fill(&mut output, 2);
        assert_eq!(output, [0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 0.5, 0.5]);
        assert!(!cursor.finished());
        let mut tail = [9.0; 6];
        cursor.fill(&mut tail, 2);
        assert_eq!(tail, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(cursor.finished());
    }

    #[test]
    fn stereo_channels_map_in_order_and_extra_device_channels_are_silent() {
        let mut cursor = PcmCursor::new(Arc::from([0.1, 0.2, 0.3, 0.4]), 10, 2, 10, 0.0);
        let mut output = [9.0; 6];
        cursor.fill(&mut output, 3);
        assert_eq!(output, [0.1, 0.2, 0.0, 0.3, 0.4, 0.0]);
    }

    #[test]
    fn start_offset_skips_the_beginning() {
        let mut cursor = PcmCursor::new(Arc::from([1.0, 2.0, 3.0, 4.0]), 2, 1, 2, 1.0);
        let mut output = [0.0; 2];
        cursor.fill(&mut output, 1);
        assert_eq!(output, [3.0, 4.0]);
        assert!(cursor.finished());
    }
}
