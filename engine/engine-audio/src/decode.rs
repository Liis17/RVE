//! Декодирование клипов в interleaved f32: свой разбор WAV и Ogg Vorbis через `lewton`.
//!
//! Поддерживаются моно и стерео. Декодированный клип ограничен [`MAX_CLIP_SAMPLES`]:
//! для WAV размер проверяется по заголовку до аллокации, для Ogg — по мере декодирования.
//! Сэмплы пишутся сразу в итоговый `Vec`; клип в кеше хранится за `Arc`, поэтому копии нет.

use lewton::inside_ogg::OggStreamReader;
use std::fmt;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};

/// Наибольший декодированный клип в сэмплах f32 (256 МБ).
pub const MAX_CLIP_SAMPLES: usize = 64 * 1024 * 1024;

/// Наибольший файл клипа, который читается целиком. Сэмплы занимают 4 байта, поэтому файл больше
/// этого размера не уложится в [`MAX_CLIP_SAMPLES`] даже как 32-битный float.
pub const MAX_CLIP_FILE_BYTES: u64 = (MAX_CLIP_SAMPLES * std::mem::size_of::<f32>()) as u64;

/// Декодированный клип; `samples` — interleaved, `channels` — 1 или 2.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
    /// Пиковая громкость каждого 10-миллисекундного участка, в шаге 0,5 дБ.
    pub envelope: Vec<u8>,
}

impl Clip {
    /// Число кадров (сэмплов на канал).
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }

    /// Размер сэмплов в памяти; используется для бюджета кеша.
    pub fn bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>() + self.envelope.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Unsupported(String),
    Corrupt(String),
    TooLarge {
        samples: u64,
    },
    /// Декодирование прервано: приложение завершает звуковой поток.
    Cancelled,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) => write!(f, "неподдерживаемый аудиоформат: {message}"),
            Self::Corrupt(message) => write!(f, "повреждённый аудиофайл: {message}"),
            Self::TooLarge { samples } => write!(
                f,
                "клип из {samples} сэмплов больше лимита {MAX_CLIP_SAMPLES}"
            ),
            Self::Cancelled => write!(f, "декодирование отменено"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Декодирует клип по расширению файла (`wav` или `ogg`, без учёта регистра).
/// `cancel` проверяется между пакетами Ogg; WAV разбирается за один проход.
pub fn decode(extension: &str, bytes: &[u8], cancel: &AtomicBool) -> Result<Clip, DecodeError> {
    if crate::prepared::is_prepared_audio(bytes) {
        return crate::prepared::decode(bytes);
    }
    match extension.to_ascii_lowercase().as_str() {
        "wav" => decode_wav(bytes),
        "ogg" => decode_ogg(bytes, cancel),
        other => Err(DecodeError::Unsupported(format!(
            "расширение .{other} не поддерживается"
        ))),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum WavSamples {
    Pcm { bits: u16 },
    Float,
}

#[derive(Clone, Copy)]
pub(crate) struct WavFormat {
    pub(crate) samples: WavSamples,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    pub(crate) bytes_per_sample: usize,
}

/// Разбирает RIFF/WAVE: PCM 8/16/24/32 бит и float32, включая WAVE_FORMAT_EXTENSIBLE.
pub fn decode_wav(bytes: &[u8]) -> Result<Clip, DecodeError> {
    let wav = parse_wav(bytes)?;
    read_data(wav.data, wav.format)
}

pub(crate) struct WavFile<'a> {
    pub(crate) format: WavFormat,
    pub(crate) data: &'a [u8],
}

pub(crate) fn parse_wav(bytes: &[u8]) -> Result<WavFile<'_>, DecodeError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(corrupt("нет заголовка RIFF/WAVE"));
    }
    let mut format = None;
    let mut position = 12;
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32_le(bytes, position + 4) as usize;
        let body = position + 8;
        let available = bytes.len() - body;
        if id == b"fmt " {
            if size > available || size < 16 {
                return Err(corrupt("обрезанный chunk fmt"));
            }
            format = Some(parse_fmt(&bytes[body..body + size])?);
        } else if id == b"data" {
            let format = format.ok_or_else(|| corrupt("chunk data раньше fmt"))?;
            if size > available {
                return Err(corrupt(&format!(
                    "data заявлено {size} байт, в файле {available}"
                )));
            }
            return Ok(WavFile {
                format,
                data: &bytes[body..body + size],
            });
        }
        position = body
            .checked_add(size)
            .and_then(|end| end.checked_add(size & 1))
            .ok_or_else(|| corrupt("размер chunk переполняет файл"))?;
    }
    Err(corrupt("нет chunk data"))
}

pub(crate) fn parse_fmt(body: &[u8]) -> Result<WavFormat, DecodeError> {
    let mut tag = u16::from_le_bytes([body[0], body[1]]);
    let channels = u16::from_le_bytes([body[2], body[3]]);
    let sample_rate = u32_le(body, 4);
    let bits = u16::from_le_bytes([body[14], body[15]]);
    if tag == 0xFFFE {
        // WAVE_FORMAT_EXTENSIBLE: настоящий формат — первые два байта GUID подформата.
        if body.len() < 26 {
            return Err(corrupt("обрезанный extensible fmt"));
        }
        tag = u16::from_le_bytes([body[24], body[25]]);
    }
    if !(1..=2).contains(&channels) {
        return Err(DecodeError::Unsupported(format!(
            "{channels} каналов; поддерживаются моно и стерео"
        )));
    }
    if sample_rate == 0 {
        return Err(corrupt("частота дискретизации 0"));
    }
    let samples = match (tag, bits) {
        (1, 8 | 16 | 24 | 32) => WavSamples::Pcm { bits },
        (3, 32) => WavSamples::Float,
        _ => {
            return Err(DecodeError::Unsupported(format!(
                "формат тега {tag:#x} с {bits} битами"
            )));
        }
    };
    Ok(WavFormat {
        samples,
        channels,
        sample_rate,
        bytes_per_sample: usize::from(bits / 8),
    })
}

fn read_data(data: &[u8], format: WavFormat) -> Result<Clip, DecodeError> {
    let frame_bytes = format.bytes_per_sample * usize::from(format.channels);
    if !data.len().is_multiple_of(frame_bytes) {
        return Err(corrupt("data не делится на целое число кадров"));
    }
    let samples = data.len() / format.bytes_per_sample;
    if samples > MAX_CLIP_SAMPLES {
        return Err(DecodeError::TooLarge {
            samples: samples as u64,
        });
    }
    let mut out = Vec::with_capacity(samples);
    let channels = usize::from(format.channels);
    let mut envelope = EnvelopeBuilder::new(
        format.sample_rate,
        format.channels,
        (samples / channels) as u64,
    )?;
    for frame in data.chunks_exact(frame_bytes) {
        let mut frame_samples = [0.0; 2];
        for (channel, chunk) in frame.chunks_exact(format.bytes_per_sample).enumerate() {
            let sample = convert(chunk, format.samples)?;
            out.push(sample);
            frame_samples[channel] = sample;
        }
        envelope.add_frame(&frame_samples[..channels])?;
    }
    Ok(Clip {
        sample_rate: format.sample_rate,
        channels: format.channels,
        samples: out,
        envelope: envelope.finish()?,
    })
}

pub(crate) fn convert(chunk: &[u8], kind: WavSamples) -> Result<f32, DecodeError> {
    Ok(match kind {
        WavSamples::Pcm { bits: 8 } => (f32::from(chunk[0]) - 128.0) / 128.0,
        WavSamples::Pcm { bits: 16 } => {
            f32::from(i16::from_le_bytes([chunk[0], chunk[1]])) / 32768.0
        }
        WavSamples::Pcm { bits: 24 } => {
            let raw =
                i32::from(chunk[0]) | (i32::from(chunk[1]) << 8) | (i32::from(chunk[2]) << 16);
            let signed = (raw << 8) >> 8;
            signed as f32 / 8_388_608.0
        }
        WavSamples::Pcm { .. } => {
            i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f32 / 2_147_483_648.0
        }
        WavSamples::Float => {
            let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            if !value.is_finite() {
                return Err(corrupt("нечисловой float-сэмпл"));
            }
            value
        }
    })
}

/// Декодирует Ogg Vorbis; пакеты добавляются по одному, лимит проверяется до роста буфера,
/// отмена — между пакетами.
pub fn decode_ogg(bytes: &[u8], cancel: &AtomicBool) -> Result<Clip, DecodeError> {
    let mut reader = OggStreamReader::new(Cursor::new(bytes))
        .map_err(|error| corrupt(&format!("ogg: {error}")))?;
    let channels = u16::from(reader.ident_hdr.audio_channels);
    let sample_rate = reader.ident_hdr.audio_sample_rate;
    if !(1..=2).contains(&channels) {
        return Err(DecodeError::Unsupported(format!(
            "{channels} каналов; поддерживаются моно и стерео"
        )));
    }
    let mut out: Vec<f32> = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DecodeError::Cancelled);
        }
        let packet = match reader.read_dec_packet_generic::<Vec<Vec<f32>>>() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => return Err(corrupt(&format!("ogg: {error}"))),
        };
        if packet.len() != usize::from(channels) {
            return Err(corrupt("число каналов пакета не совпадает с заголовком"));
        }
        let frames = packet.first().map_or(0, Vec::len);
        let added = frames * usize::from(channels);
        if out.len() + added > MAX_CLIP_SAMPLES {
            return Err(DecodeError::TooLarge {
                samples: (out.len() + added) as u64,
            });
        }
        out.reserve(added);
        for frame in 0..frames {
            for channel in &packet {
                out.push(channel[frame]);
            }
        }
    }
    // Буфер рос по пакетам и мог получить запас ёмкости; клип в кеше держит его весь век.
    out.shrink_to_fit();
    let envelope = volume_envelope(&out, sample_rate, channels)?;
    Ok(Clip {
        sample_rate,
        channels,
        samples: out,
        envelope,
    })
}

pub(crate) struct EnvelopeBuilder {
    sample_rate: u32,
    channels: usize,
    expected_frames: Option<u64>,
    next_frame: u64,
    current_bucket: u64,
    current_peak: f32,
    expected_buckets: Option<usize>,
    envelope: Vec<u8>,
}

impl EnvelopeBuilder {
    pub(crate) fn new(
        sample_rate: u32,
        channels: u16,
        frame_count: u64,
    ) -> Result<Self, DecodeError> {
        Self::with_expected_frames(sample_rate, channels, Some(frame_count))
    }

    pub(crate) fn streaming(sample_rate: u32, channels: u16) -> Result<Self, DecodeError> {
        Self::with_expected_frames(sample_rate, channels, None)
    }

    fn with_expected_frames(
        sample_rate: u32,
        channels: u16,
        expected_frames: Option<u64>,
    ) -> Result<Self, DecodeError> {
        if sample_rate == 0 || !(1..=2).contains(&channels) {
            return Err(corrupt("неверный формат огибающей"));
        }
        let expected_buckets = expected_frames
            .map(|frames| envelope_bucket_count(frames, sample_rate))
            .transpose()?;
        if let Some(frames) = expected_frames {
            let sample_count = frames
                .checked_mul(u64::from(channels))
                .ok_or_else(|| corrupt("число сэмплов переполняется"))?;
            if sample_count > MAX_CLIP_SAMPLES as u64 {
                return Err(DecodeError::TooLarge {
                    samples: sample_count,
                });
            }
        }
        Ok(Self {
            sample_rate,
            channels: usize::from(channels),
            expected_frames,
            next_frame: 0,
            current_bucket: 0,
            current_peak: 0.0,
            expected_buckets,
            envelope: Vec::with_capacity(expected_buckets.unwrap_or(0)),
        })
    }

    pub(crate) fn add_frame(&mut self, samples: &[f32]) -> Result<(), DecodeError> {
        if samples.len() != self.channels
            || self
                .expected_frames
                .is_some_and(|frames| self.next_frame >= frames)
        {
            return Err(corrupt("кадр огибающей не совпадает с форматом"));
        }
        let sample_count = self
            .next_frame
            .checked_add(1)
            .and_then(|frames| frames.checked_mul(self.channels as u64))
            .ok_or_else(|| corrupt("число сэмплов переполняется"))?;
        if sample_count > MAX_CLIP_SAMPLES as u64 {
            return Err(DecodeError::TooLarge {
                samples: sample_count,
            });
        }
        let bucket = self
            .next_frame
            .checked_mul(100)
            .ok_or_else(|| corrupt("число участков огибающей переполняется"))?
            / u64::from(self.sample_rate);
        while self.current_bucket < bucket {
            if self.envelope.len() >= MAX_CLIP_SAMPLES {
                return Err(DecodeError::TooLarge {
                    samples: self.envelope.len() as u64 + 1,
                });
            }
            self.envelope.push(quantize_peak(self.current_peak));
            self.current_bucket += 1;
            self.current_peak = 0.0;
        }
        for sample in samples {
            if !sample.is_finite() {
                return Err(corrupt("нечисловой сэмпл при построении огибающей"));
            }
            self.current_peak = self.current_peak.max(sample.abs());
        }
        self.next_frame += 1;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Vec<u8>, DecodeError> {
        if self
            .expected_frames
            .is_some_and(|frames| self.next_frame != frames)
        {
            return Err(corrupt("огибающая не покрывает весь клип"));
        }
        if self.next_frame > 0 {
            if self.envelope.len() >= MAX_CLIP_SAMPLES {
                return Err(DecodeError::TooLarge {
                    samples: self.envelope.len() as u64 + 1,
                });
            }
            self.envelope.push(quantize_peak(self.current_peak));
        }
        if self
            .expected_buckets
            .is_some_and(|buckets| self.envelope.len() != buckets)
        {
            return Err(corrupt("неверное число участков огибающей"));
        }
        Ok(self.envelope)
    }
}

pub(crate) fn envelope_bucket_count(
    frame_count: u64,
    sample_rate: u32,
) -> Result<usize, DecodeError> {
    if sample_rate == 0 {
        return Err(corrupt("частота дискретизации 0"));
    }
    let bucket_count = if frame_count == 0 {
        0
    } else {
        (frame_count - 1)
            .checked_mul(100)
            .ok_or_else(|| corrupt("число участков огибающей переполняется"))?
            / u64::from(sample_rate)
            + 1
    };
    if bucket_count > MAX_CLIP_SAMPLES as u64 {
        return Err(DecodeError::TooLarge {
            samples: bucket_count,
        });
    }
    usize::try_from(bucket_count).map_err(|_| corrupt("огибающая слишком велика"))
}

fn quantize_peak(peak: f32) -> u8 {
    if peak == 0.0 {
        return 0;
    }
    let decibels = (20.0 * peak.log10()).clamp(-127.5, 0.0);
    ((decibels + 127.5) * 2.0).round() as u8
}

pub(crate) fn volume_envelope(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, DecodeError> {
    let channels_usize = usize::from(channels);
    if channels_usize == 0 || !samples.len().is_multiple_of(channels_usize) {
        return Err(corrupt("сэмплы не делятся на целое число кадров"));
    }
    let mut envelope = EnvelopeBuilder::new(
        sample_rate,
        channels,
        (samples.len() / channels_usize) as u64,
    )?;
    for frame in samples.chunks_exact(channels_usize) {
        envelope.add_frame(frame)?;
    }
    envelope.finish()
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn corrupt(message: &str) -> DecodeError {
    DecodeError::Corrupt(message.to_owned())
}

#[cfg(test)]
mod tests;
