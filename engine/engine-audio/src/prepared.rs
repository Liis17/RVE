//! Формат готового звука: PCM для WAV и исходные аудиопакеты Vorbis для Ogg.

use crate::decode::{
    self, Clip, DecodeError, EnvelopeBuilder, MAX_CLIP_FILE_BYTES, MAX_CLIP_SAMPLES, WavSamples,
};
use lewton::{audio, header};
use ogg::PacketReader;
use std::io::Cursor;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

const MAGIC: &[u8; 8] = b"RVEAUDIO";
const HEADER_BYTES: usize = 64;
const INDEX_ENTRY_BYTES: usize = 20;
const MAX_VORBIS_HEADER_BYTES: usize = 16 * 1024 * 1024;
const MAX_VORBIS_SETUP_ITEMS: u64 = 1024 * 1024;
const MAX_PACKET_COUNT: usize = MAX_CLIP_SAMPLES / 32 + 1;
const CODEC_PCM_I16: u8 = 1;
const CODEC_PCM_F32: u8 = 2;
const CODEC_VORBIS: u8 = 3;

#[cfg(test)]
std::thread_local! {
    static VORBIS_PACKET_DECODE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_vorbis_packet_decode_count() {
    VORBIS_PACKET_DECODE_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn vorbis_packet_decode_count() -> usize {
    VORBIS_PACKET_DECODE_COUNT.with(std::cell::Cell::get)
}

/// Версия бинарного формата RVEAUDIO.
pub const PREPARED_AUDIO_VERSION: u32 = 1;

/// Максимальный размер файла RVEAUDIO; совпадает с пределом чтения аудиоресурсов.
pub const MAX_PREPARED_AUDIO_BYTES: usize = MAX_CLIP_FILE_BYTES as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    PcmI16,
    PcmF32,
    Vorbis,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PacketIndex {
    pub frame_start: u64,
    pub payload_offset: u64,
    pub byte_len: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct VorbisPcmRange {
    pub start: u64,
    pub end: u64,
}

impl VorbisPcmRange {
    pub(crate) fn new(
        first_page_frames: u64,
        first_page_granule: u64,
        first_page_is_final: bool,
        final_granule: u64,
    ) -> Result<Self, DecodeError> {
        let start = vorbis_start_offset(first_page_frames, first_page_granule, first_page_is_final);
        let end = if first_page_is_final {
            final_granule
        } else if first_page_granule <= first_page_frames {
            final_granule
                .checked_add(first_page_frames - first_page_granule)
                .ok_or_else(|| corrupt("конечная позиция Vorbis переполняется"))?
        } else {
            final_granule
                .checked_sub(first_page_granule - first_page_frames)
                .ok_or_else(|| corrupt("конечная позиция Vorbis меньше начального смещения"))?
        };
        if end < start {
            return Err(corrupt(
                "конечная позиция Vorbis меньше стартового смещения",
            ));
        }
        Ok(Self { start, end })
    }

    pub fn frames(self) -> u64 {
        self.end - self.start
    }

    pub fn packet_range(self, frame_start: u64, decoded_frames: usize) -> Range<usize> {
        let decoded_frames = decoded_frames as u64;
        let start = self.start.saturating_sub(frame_start).min(decoded_frames);
        let end = self.end.saturating_sub(frame_start).min(decoded_frames);
        start as usize..end.max(start) as usize
    }
}

fn vorbis_start_offset(first_page_frames: u64, granule: u64, is_final: bool) -> u64 {
    if is_final {
        0
    } else {
        first_page_frames.saturating_sub(granule)
    }
}

pub(crate) fn validate_vorbis_packet(
    decoded: &[Vec<f32>],
    nominal_frames: usize,
    expected_frames: u64,
    frame_start: u64,
    range: VorbisPcmRange,
    last: bool,
) -> Result<Range<usize>, DecodeError> {
    let decoded_frames = decoded.first().map_or(0, Vec::len);
    let expected = usize::try_from(expected_frames)
        .map_err(|_| corrupt("длина пакета Vorbis слишком велика"))?;
    if decoded
        .iter()
        .any(|channel| channel.len() != decoded_frames)
        || decoded_frames < expected
        || (!last && decoded_frames != expected)
        || decoded_frames > nominal_frames
    {
        return Err(corrupt("длина пакета Vorbis не совпадает с индексом"));
    }
    Ok(range.packet_range(frame_start, expected.min(decoded_frames)))
}

pub(crate) struct VorbisTimeline {
    raw_frames: u64,
    first_page_frames: u64,
    first_page: Option<(u64, bool)>,
    final_granule: Option<u64>,
}

impl VorbisTimeline {
    pub(crate) fn new() -> Self {
        Self {
            raw_frames: 0,
            first_page_frames: 0,
            first_page: None,
            final_granule: None,
        }
    }

    pub(crate) fn add_packet(
        &mut self,
        packet: &ogg::Packet,
        decoded_frames: usize,
    ) -> Result<(), DecodeError> {
        let decoded_frames = decoded_frames as u64;
        self.raw_frames = self
            .raw_frames
            .checked_add(decoded_frames)
            .ok_or_else(|| corrupt("число PCM-кадров Vorbis переполняется"))?;
        if self.first_page.is_none() {
            self.first_page_frames = self
                .first_page_frames
                .checked_add(decoded_frames)
                .ok_or_else(|| corrupt("позиция PCM первой страницы переполняется"))?;
            if packet.last_in_page() {
                self.first_page = Some((packet.absgp_page(), packet.last_in_stream()));
            }
        }
        if packet.last_in_stream() {
            self.final_granule = Some(packet.absgp_page());
        }
        Ok(())
    }

    pub(crate) fn finish(&self) -> Result<VorbisPcmRange, DecodeError> {
        let (first_page_granule, first_page_is_final) = self
            .first_page
            .ok_or_else(|| corrupt("нет конечной позиции первой аудиостраницы Vorbis"))?;
        let final_granule = self
            .final_granule
            .ok_or_else(|| corrupt("нет конечной позиции Vorbis"))?;
        let range = VorbisPcmRange::new(
            self.first_page_frames,
            first_page_granule,
            first_page_is_final,
            final_granule,
        )?;
        if range.end > self.raw_frames {
            return Err(corrupt(
                "конечная позиция granule превышает декодированный Vorbis",
            ));
        }
        Ok(range)
    }

    fn first_page_start_offset(&self) -> Result<u64, DecodeError> {
        let (granule, is_final) = self
            .first_page
            .ok_or_else(|| corrupt("нет первой аудиостраницы Vorbis"))?;
        Ok(vorbis_start_offset(
            self.first_page_frames,
            granule,
            is_final,
        ))
    }
}

pub(crate) fn checked_sample_count(frames: u64, channels: u16) -> Result<u64, DecodeError> {
    let samples = frames
        .checked_mul(u64::from(channels))
        .ok_or(DecodeError::TooLarge { samples: u64::MAX })?;
    if samples > MAX_CLIP_SAMPLES as u64 {
        return Err(DecodeError::TooLarge { samples });
    }
    Ok(samples)
}

struct Container<'a> {
    codec: Codec,
    channels: u16,
    sample_rate: u32,
    frames: u64,
    pre_skip: u64,
    envelope: &'a [u8],
    packet_index: &'a [u8],
    payload: &'a [u8],
    packet_count: usize,
    header_lengths: [usize; 3],
    packet_data_start: usize,
}

struct ContainerPackets<'a, 'b> {
    container: &'a Container<'b>,
}

impl VorbisPacketSource for ContainerPackets<'_, '_> {
    fn packet_frame_start(&mut self, index: usize) -> Result<u64, DecodeError> {
        Ok(container_index_entry(self.container, index)?.frame_start)
    }

    fn packet_data(&mut self, index: usize) -> Result<Vec<u8>, DecodeError> {
        let entry = container_index_entry(self.container, index)?;
        let start = self
            .container
            .packet_data_start
            .checked_add(
                usize::try_from(entry.payload_offset)
                    .map_err(|_| corrupt("смещение пакета Vorbis слишком велико"))?,
            )
            .ok_or_else(|| corrupt("смещение пакета Vorbis переполняется"))?;
        let end = start
            .checked_add(entry.byte_len as usize)
            .ok_or_else(|| corrupt("размер пакета Vorbis переполняется"))?;
        Ok(self
            .container
            .payload
            .get(start..end)
            .ok_or_else(|| corrupt("обрезанный пакет Vorbis"))?
            .to_vec())
    }
}

fn container_index_entry(
    container: &Container<'_>,
    index: usize,
) -> Result<PacketIndex, DecodeError> {
    if index >= container.packet_count {
        return Err(corrupt("индекс Vorbis выходит за границы"));
    }
    let start = index
        .checked_mul(INDEX_ENTRY_BYTES)
        .ok_or_else(|| corrupt("смещение индекса Vorbis переполняется"))?;
    let entry = container
        .packet_index
        .get(start..start + INDEX_ENTRY_BYTES)
        .ok_or_else(|| corrupt("обрезанный индекс Vorbis"))?;
    Ok(PacketIndex {
        frame_start: read_u64(entry, 0)?,
        payload_offset: read_u64(entry, 8)?,
        byte_len: read_u32(entry, 16)?,
    })
}

struct ContainerMetadata {
    codec: Codec,
    channels: u16,
    sample_rate: u32,
    frames: u64,
    pre_skip: u64,
    header_lengths: [usize; 3],
}

pub(crate) struct PreparedAudioHeader {
    pub codec: Codec,
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: u64,
    pub pre_skip: u64,
    pub packet_count: usize,
    pub header_lengths: [usize; 3],
    pub index_start: u64,
    pub payload_start: u64,
    pub payload_len: u64,
    pub packet_data_start: u64,
}

pub(crate) trait VorbisPacketSource {
    fn packet_frame_start(&mut self, index: usize) -> Result<u64, DecodeError>;
    fn packet_data(&mut self, index: usize) -> Result<Vec<u8>, DecodeError>;
}

/// Проверяет magic независимо от расширения ресурса.
pub fn is_prepared_audio(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// Кодирует WAV или Ogg Vorbis в RVEAUDIO.
pub fn encode(extension: &str, bytes: &[u8]) -> Result<Vec<u8>, DecodeError> {
    if bytes.len() > MAX_CLIP_FILE_BYTES as usize {
        return Err(DecodeError::Unsupported(format!(
            "исходный файл размером {} байт больше лимита {} байт",
            bytes.len(),
            MAX_CLIP_FILE_BYTES
        )));
    }
    catch_unwind(AssertUnwindSafe(|| {
        match extension.to_ascii_lowercase().as_str() {
            "wav" => encode_wav(bytes),
            "ogg" => encode_ogg(bytes),
            other => Err(DecodeError::Unsupported(format!(
                "расширение .{other} не поддерживается"
            ))),
        }
    }))
    .unwrap_or_else(|_| Err(corrupt("сбой при разборе исходного аудиофайла")))
}

/// Декодирует готовый звук в обычный клип.
pub fn decode(bytes: &[u8]) -> Result<Clip, DecodeError> {
    let mut reader = PreparedAudioReader::new(bytes)?;
    let channels = usize::from(reader.channels());
    let sample_count = usize::try_from(reader.frames())
        .ok()
        .and_then(|frames| frames.checked_mul(channels))
        .filter(|samples| *samples <= MAX_CLIP_SAMPLES)
        .ok_or_else(|| DecodeError::TooLarge {
            samples: reader.frames().saturating_mul(channels as u64),
        })?;
    let frames = usize::try_from(reader.frames()).map_err(|_| DecodeError::TooLarge {
        samples: reader.frames().saturating_mul(channels as u64),
    })?;
    let samples = reader.read_frames(frames)?;
    if samples.len() != sample_count {
        return Err(corrupt("декодированный размер не совпадает с заголовком"));
    }
    Ok(Clip {
        sample_rate: reader.sample_rate(),
        channels: reader.channels(),
        samples,
        envelope: reader.envelope().to_vec(),
    })
}

/// Читает готовый клип блоками и позволяет точно переместиться на любой PCM-кадр.
pub struct PreparedAudioReader<'a> {
    container: Container<'a>,
    position: u64,
    vorbis: Option<VorbisDecoder>,
    pending: Vec<Vec<f32>>,
    pending_offset: usize,
    pending_skip: Option<usize>,
}

pub(crate) struct VorbisDecoder {
    pub ident: header::IdentHeader,
    pub setup: header::SetupHeader,
    pub previous: audio::PreviousWindowRight,
    pub next_packet: usize,
}

impl VorbisDecoder {
    pub(crate) fn new(ident: header::IdentHeader, setup: header::SetupHeader) -> Self {
        Self {
            ident,
            setup,
            previous: audio::PreviousWindowRight::new(),
            next_packet: 0,
        }
    }

    pub(crate) fn decode_packet(
        &mut self,
        packet: &[u8],
        channels: u16,
    ) -> Result<(usize, Vec<Vec<f32>>), DecodeError> {
        decode_vorbis_packet(
            &self.ident,
            &self.setup,
            packet,
            &mut self.previous,
            channels,
        )
    }

    /// Позиционирует декодер на пакете кадра и восстанавливает состояние перекрытия.
    pub(crate) fn seek(
        &mut self,
        frame: u64,
        frames: u64,
        packet_count: usize,
        packets: &mut impl VorbisPacketSource,
    ) -> Result<usize, DecodeError> {
        if frame > frames {
            return Err(corrupt("позиция перемотки выходит за конец клипа"));
        }
        self.previous = audio::PreviousWindowRight::new();
        if frame == frames {
            self.next_packet = packet_count;
            return Ok(0);
        }
        let mut low = 0;
        let mut high = packet_count;
        while low < high {
            let middle = low + (high - low) / 2;
            if packets.packet_frame_start(middle)? <= frame {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let packet_index = low
            .checked_sub(1)
            .ok_or_else(|| corrupt("пакет Vorbis не покрывает начало клипа"))?;
        let frame_start = packets.packet_frame_start(packet_index)?;
        if packet_index > 0 {
            let previous = packets.packet_data(packet_index - 1)?;
            let _ = self.decode_packet(&previous, self.ident.audio_channels.into())?;
        }
        self.next_packet = packet_index;
        usize::try_from(frame - frame_start).map_err(|_| corrupt("смещение кадра слишком велико"))
    }
}

pub(crate) fn parse_vorbis_headers(
    ident_bytes: &[u8],
    comment_bytes: &[u8],
    setup_bytes: &[u8],
) -> Result<(header::IdentHeader, header::SetupHeader), DecodeError> {
    let ident = header::read_header_ident(ident_bytes)
        .map_err(|error| corrupt(&format!("заголовок Vorbis ident: {error}")))?;
    let channels = u16::from(ident.audio_channels);
    if !(1..=2).contains(&channels) {
        return Err(DecodeError::Unsupported(format!(
            "{channels} каналов; поддерживаются моно и стерео"
        )));
    }
    if ident.audio_sample_rate == 0 {
        return Err(corrupt("частота дискретизации Vorbis равна 0"));
    }
    validate_comment_header(comment_bytes)?;
    preflight_vorbis_setup(setup_bytes)?;
    let setup = header::read_header_setup(
        setup_bytes,
        ident.audio_channels,
        (ident.blocksize_0, ident.blocksize_1),
    )
    .map_err(|error| corrupt(&format!("заголовок Vorbis setup: {error}")))?;
    Ok((ident, setup))
}

pub(crate) struct DecodedOggSamples {
    pub channels: u16,
    pub sample_rate: u32,
    pub samples: Vec<f32>,
    pub range: VorbisPcmRange,
}

pub(crate) fn decode_ogg_samples(
    bytes: &[u8],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<DecodedOggSamples, DecodeError> {
    let mut reader = PacketReader::new(Cursor::new(bytes));
    let ident_packet =
        read_ogg_packet(&mut reader)?.ok_or_else(|| corrupt("Ogg не содержит заголовка Vorbis"))?;
    if !ident_packet.first_in_stream() {
        return Err(corrupt("первый пакет Ogg не начинает логический поток"));
    }
    let serial = ident_packet.stream_serial();
    let comment_packet = read_same_stream_packet(&mut reader, serial)?;
    let setup_packet = read_same_stream_packet(&mut reader, serial)?;
    let (ident, setup) =
        parse_vorbis_headers(&ident_packet.data, &comment_packet.data, &setup_packet.data)?;
    let channels = u16::from(ident.audio_channels);
    let sample_rate = ident.audio_sample_rate;
    let mut decoder = VorbisDecoder::new(ident, setup);
    let mut timeline = VorbisTimeline::new();
    let mut samples = Vec::new();
    let mut frames = 0u64;
    let mut saw_end = false;
    while let Some(packet) = read_ogg_packet(&mut reader)? {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(DecodeError::Cancelled);
        }
        if packet.stream_serial() != serial || packet.first_in_stream() {
            return Err(corrupt(
                "Ogg содержит несколько или цепочку логических потоков",
            ));
        }
        if saw_end || packet.data.is_empty() {
            return Err(corrupt("пустой пакет или данные после конца Ogg"));
        }
        let (_, mut decoded) = decoder.decode_packet(&packet.data, channels)?;
        let decoded_frames = decoded.first().map_or(0, Vec::len);
        timeline.add_packet(&packet, decoded_frames)?;
        let mut packet_frames = decoded_frames;
        if packet.last_in_stream() {
            saw_end = true;
            let target = timeline.finish()?.packet_range(frames, decoded_frames).end;
            for channel in &mut decoded {
                channel.truncate(target);
            }
            packet_frames = decoded.first().map_or(0, Vec::len);
        }
        let next_frames = frames
            .checked_add(packet_frames as u64)
            .ok_or_else(|| corrupt("число PCM-кадров Vorbis переполняется"))?;
        checked_sample_count(next_frames, channels)?;
        for frame in 0..packet_frames {
            for channel in &decoded {
                samples.push(channel[frame]);
            }
        }
        frames = next_frames;
    }
    if !saw_end {
        return Err(corrupt("Ogg не завершил логический поток"));
    }
    let range = timeline.finish()?;
    checked_sample_count(range.frames(), channels)?;
    Ok(DecodedOggSamples {
        channels,
        sample_rate,
        samples,
        range,
    })
}

impl<'a> PreparedAudioReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        catch_unwind(AssertUnwindSafe(|| Self::new_inner(bytes)))
            .unwrap_or_else(|_| Err(corrupt("сбой при разборе готового звука")))
    }

    fn new_inner(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        let container = parse_container(bytes)?;
        let vorbis = if container.codec == Codec::Vorbis {
            let [ident_len, comment_len, setup_len] = container.header_lengths;
            let ident_bytes = &container.payload[..ident_len];
            let comment_start = ident_len;
            let comment_end = comment_start + comment_len;
            let comment_bytes = &container.payload[comment_start..comment_end];
            let setup_bytes = &container.payload[comment_end..comment_end + setup_len];
            let (ident, setup) = parse_vorbis_headers(ident_bytes, comment_bytes, setup_bytes)?;
            if u16::from(ident.audio_channels) != container.channels
                || ident.audio_sample_rate != container.sample_rate
            {
                return Err(corrupt("заголовки Vorbis не совпадают с метаданными"));
            }
            Some(VorbisDecoder::new(ident, setup))
        } else {
            None
        };
        let mut reader = Self {
            container,
            position: 0,
            vorbis,
            pending: Vec::new(),
            pending_offset: 0,
            pending_skip: None,
        };
        reader.seek(0)?;
        Ok(reader)
    }

    pub fn sample_rate(&self) -> u32 {
        self.container.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.container.channels
    }

    pub fn frames(&self) -> u64 {
        self.container.frames
    }

    /// Стартовое смещение Vorbis в PCM-кадрах; для PCM всегда равно нулю.
    pub fn pre_skip(&self) -> u64 {
        self.container.pre_skip
    }

    /// Огибающая пиковых уровней по 10 мс, квантованная шагом 0,5 дБ.
    pub fn envelope(&self) -> &[u8] {
        self.container.envelope
    }

    /// Перемещает позицию на кадр от начала клипа. Позиция `frames()` означает конец клипа.
    pub fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        if frame > self.container.frames {
            return Err(corrupt("позиция перемотки выходит за конец клипа"));
        }
        self.position = frame;
        self.pending.clear();
        self.pending_offset = 0;
        self.pending_skip = None;
        if self.vorbis.is_none() {
            return Ok(());
        }
        let decoder = self
            .vorbis
            .as_mut()
            .ok_or_else(|| corrupt("нет декодера Vorbis"))?;
        let mut packets = ContainerPackets {
            container: &self.container,
        };
        let raw_frame = frame
            .checked_add(self.container.pre_skip)
            .ok_or_else(|| corrupt("позиция перемотки Vorbis переполняется"))?;
        let raw_end = self
            .container
            .frames
            .checked_add(self.container.pre_skip)
            .ok_or_else(|| corrupt("конечная позиция Vorbis переполняется"))?;
        self.pending_skip = Some(decoder.seek(
            raw_frame,
            raw_end,
            self.container.packet_count,
            &mut packets,
        )?);
        Ok(())
    }

    /// Читает не более `frames` кадров и возвращает interleaved f32-сэмплы.
    pub fn read_frames(&mut self, frames: usize) -> Result<Vec<f32>, DecodeError> {
        let remaining = self.container.frames - self.position;
        let frames = frames.min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let channels = usize::from(self.container.channels);
        let sample_count = frames
            .checked_mul(channels)
            .filter(|samples| *samples <= MAX_CLIP_SAMPLES)
            .ok_or_else(|| DecodeError::TooLarge {
                samples: frames.saturating_mul(channels) as u64,
            })?;
        if frames == 0 {
            return Ok(Vec::new());
        }
        if self.container.codec != Codec::Vorbis {
            return self.read_pcm(frames, sample_count);
        }

        let mut samples = Vec::with_capacity(sample_count);
        while samples.len() < sample_count {
            if self.pending_offset >= self.pending.first().map_or(0, Vec::len) {
                self.load_next_packet()?;
                if self.pending.first().map_or(0, Vec::len) == 0 {
                    continue;
                }
            }
            let pending_frames = self.pending.first().map_or(0, Vec::len);
            let needed = (sample_count - samples.len()) / channels;
            let available = pending_frames - self.pending_offset;
            let copied = needed.min(available);
            if copied == 0 {
                return Err(corrupt("пакет Vorbis не продвигает позицию чтения"));
            }
            for frame in self.pending_offset..self.pending_offset + copied {
                for channel in &self.pending {
                    samples.push(channel[frame]);
                }
            }
            self.pending_offset += copied;
            self.position += copied as u64;
        }
        Ok(samples)
    }

    fn read_pcm(&mut self, frames: usize, sample_count: usize) -> Result<Vec<f32>, DecodeError> {
        let sample_width = if self.container.codec == Codec::PcmI16 {
            2
        } else {
            4
        };
        let start_sample = usize::try_from(self.position)
            .ok()
            .and_then(|position| position.checked_mul(usize::from(self.container.channels)))
            .ok_or_else(|| corrupt("позиция PCM переполняется"))?;
        let start_byte = start_sample
            .checked_mul(sample_width)
            .ok_or_else(|| corrupt("смещение PCM переполняется"))?;
        let byte_count = sample_count
            .checked_mul(sample_width)
            .ok_or_else(|| corrupt("размер PCM переполняется"))?;
        let end_byte = start_byte
            .checked_add(byte_count)
            .ok_or_else(|| corrupt("конец PCM переполняется"))?;
        let data = self
            .container
            .payload
            .get(start_byte..end_byte)
            .ok_or_else(|| corrupt("обрезанный payload PCM"))?;
        let mut samples = Vec::with_capacity(sample_count);
        if self.container.codec == Codec::PcmI16 {
            for bytes in data.as_chunks::<2>().0 {
                let value = i16::from_le_bytes([bytes[0], bytes[1]]);
                samples.push(f32::from(value) / 32_768.0);
            }
        } else {
            for bytes in data.as_chunks::<4>().0 {
                let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                if !value.is_finite() {
                    return Err(corrupt("нечисловой float-сэмпл в RVEAUDIO"));
                }
                samples.push(value);
            }
        }
        self.position += frames as u64;
        Ok(samples)
    }

    fn load_next_packet(&mut self) -> Result<(), DecodeError> {
        let index = self
            .vorbis
            .as_ref()
            .ok_or_else(|| corrupt("нет декодера Vorbis"))?;
        let index = index.next_packet;
        if index >= self.container.packet_count {
            return Err(corrupt(
                "в индексе Vorbis закончились пакеты до конца клипа",
            ));
        }
        let entry = self.index_entry(index)?;
        let raw_end = self
            .container
            .frames
            .checked_add(self.container.pre_skip)
            .ok_or_else(|| corrupt("конечная позиция Vorbis переполняется"))?;
        let next_start = if index + 1 < self.container.packet_count {
            self.index_entry(index + 1)?.frame_start
        } else {
            raw_end
        };
        let expected_frames = next_start
            .checked_sub(entry.frame_start)
            .ok_or_else(|| corrupt("индекс пакетов Vorbis не упорядочен"))?;
        let expected_frames_usize = usize::try_from(expected_frames)
            .map_err(|_| corrupt("длина пакета Vorbis слишком велика"))?;
        let packet = self.packet_data(index)?;
        let decoder = self
            .vorbis
            .as_mut()
            .ok_or_else(|| corrupt("нет декодера Vorbis"))?;
        let (nominal_frames, mut decoded) =
            decoder.decode_packet(packet, self.container.channels)?;
        let decoded_frames = decoded.first().map_or(0, Vec::len);
        let last = index + 1 == self.container.packet_count;
        let range = VorbisPcmRange {
            start: self.container.pre_skip,
            end: raw_end,
        };
        let packet_range = validate_vorbis_packet(
            &decoded,
            nominal_frames,
            expected_frames,
            entry.frame_start,
            range,
            last,
        )?;
        for channel in &mut decoded {
            channel.truncate(expected_frames_usize);
        }
        if decoder.previous.is_empty() || decoded_frames > nominal_frames {
            return Err(corrupt("неверное состояние перекрытия Vorbis"));
        }
        decoder.next_packet += 1;
        self.pending = decoded;
        self.pending_offset = self
            .pending_skip
            .take()
            .unwrap_or(0)
            .max(packet_range.start);
        if self.pending_offset > packet_range.end
            || packet_range.end > self.pending.first().map_or(0, Vec::len)
        {
            return Err(corrupt("смещение перемотки выходит за пакет Vorbis"));
        }
        if packet_range.end < self.pending.first().map_or(0, Vec::len) {
            for channel in &mut self.pending {
                channel.truncate(packet_range.end);
            }
        }
        Ok(())
    }

    fn index_entry(&self, index: usize) -> Result<PacketIndex, DecodeError> {
        container_index_entry(&self.container, index)
    }

    fn packet_data(&self, index: usize) -> Result<&'a [u8], DecodeError> {
        let entry = self.index_entry(index)?;
        let start = self
            .container
            .packet_data_start
            .checked_add(
                usize::try_from(entry.payload_offset)
                    .map_err(|_| corrupt("смещение пакета Vorbis слишком велико"))?,
            )
            .ok_or_else(|| corrupt("смещение пакета Vorbis переполняется"))?;
        let end = start
            .checked_add(entry.byte_len as usize)
            .ok_or_else(|| corrupt("размер пакета Vorbis переполняется"))?;
        self.container
            .payload
            .get(start..end)
            .ok_or_else(|| corrupt("обрезанный пакет Vorbis"))
    }
}

fn encode_wav(bytes: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let wav = decode::parse_wav(bytes)?;
    let channels = usize::from(wav.format.channels);
    let frame_bytes = wav
        .format
        .bytes_per_sample
        .checked_mul(channels)
        .ok_or_else(|| corrupt("размер кадра WAV переполняется"))?;
    if !wav.data.len().is_multiple_of(frame_bytes) {
        return Err(corrupt("data не делится на целое число кадров"));
    }
    let frames = wav.data.len() / frame_bytes;
    let sample_count = frames
        .checked_mul(channels)
        .filter(|samples| *samples <= MAX_CLIP_SAMPLES)
        .ok_or_else(|| DecodeError::TooLarge {
            samples: frames.saturating_mul(channels) as u64,
        })?;
    let pcm_i16 = matches!(wav.format.samples, WavSamples::Pcm { bits: 8 | 16 });
    let codec = if pcm_i16 {
        Codec::PcmI16
    } else {
        Codec::PcmF32
    };
    let sample_width = if pcm_i16 { 2 } else { 4 };
    let payload_capacity = sample_count
        .checked_mul(sample_width)
        .filter(|size| *size <= MAX_PREPARED_AUDIO_BYTES)
        .ok_or_else(|| too_large_file(MAX_PREPARED_AUDIO_BYTES.saturating_add(1)))?;
    let mut payload = Vec::with_capacity(payload_capacity);
    let mut envelope =
        EnvelopeBuilder::new(wav.format.sample_rate, wav.format.channels, frames as u64)?;
    for frame in wav.data.chunks_exact(frame_bytes) {
        let mut frame_samples = [0.0; 2];
        for (channel, sample_bytes) in frame.chunks_exact(wav.format.bytes_per_sample).enumerate() {
            let sample = decode::convert(sample_bytes, wav.format.samples)?;
            frame_samples[channel] = sample;
            if pcm_i16 {
                let value = match wav.format.samples {
                    WavSamples::Pcm { bits: 8 } => (i16::from(sample_bytes[0]) - 128) * 256,
                    WavSamples::Pcm { bits: 16 } => {
                        i16::from_le_bytes([sample_bytes[0], sample_bytes[1]])
                    }
                    _ => return Err(corrupt("неверный WAV-кодек PCM i16")),
                };
                payload.extend_from_slice(&value.to_le_bytes());
            } else {
                payload.extend_from_slice(&sample.to_le_bytes());
            }
        }
        envelope.add_frame(&frame_samples[..channels])?;
    }
    write_container(
        ContainerMetadata {
            codec,
            channels: wav.format.channels,
            sample_rate: wav.format.sample_rate,
            frames: frames as u64,
            pre_skip: 0,
            header_lengths: [0; 3],
        },
        &envelope.finish()?,
        &[],
        &payload,
    )
}

fn encode_ogg(bytes: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut reader = PacketReader::new(Cursor::new(bytes));
    let first = read_ogg_packet(&mut reader)?.ok_or_else(|| corrupt("нет заголовка Vorbis"))?;
    if !first.first_in_stream() {
        return Err(corrupt("первый пакет Ogg не начинает логический поток"));
    }
    let serial = first.stream_serial();
    let ident_bytes = first.data;
    check_vorbis_header_size(ident_bytes.len())?;
    let ident = header::read_header_ident(&ident_bytes)
        .map_err(|error| corrupt(&format!("заголовок Vorbis ident: {error}")))?;
    let channels = u16::from(ident.audio_channels);
    if !(1..=2).contains(&channels) {
        return Err(DecodeError::Unsupported(format!(
            "{channels} каналов; поддерживаются моно и стерео"
        )));
    }
    if ident.audio_sample_rate == 0 {
        return Err(corrupt("частота дискретизации Vorbis равна 0"));
    }
    let comment = read_same_stream_packet(&mut reader, serial)?;
    let comment_bytes = comment.data;
    check_vorbis_header_size(ident_bytes.len().saturating_add(comment_bytes.len()))?;
    validate_comment_header(&comment_bytes)?;
    let setup = read_same_stream_packet(&mut reader, serial)?;
    let setup_bytes = setup.data;
    check_vorbis_header_size(
        ident_bytes
            .len()
            .saturating_add(comment_bytes.len())
            .saturating_add(setup_bytes.len()),
    )?;
    preflight_vorbis_setup(&setup_bytes)?;
    let setup_header = header::read_header_setup(
        &setup_bytes,
        ident.audio_channels,
        (ident.blocksize_0, ident.blocksize_1),
    )
    .map_err(|error| corrupt(&format!("заголовок Vorbis setup: {error}")))?;
    let header_size = ident_bytes
        .len()
        .checked_add(comment_bytes.len())
        .and_then(|size| size.checked_add(setup_bytes.len()))
        .ok_or_else(|| corrupt("размер заголовков Vorbis переполняется"))?;
    let mut packet_index = Vec::new();
    let mut packet_payload = Vec::new();
    let mut envelope = EnvelopeBuilder::streaming(ident.audio_sample_rate, channels)?;
    let mut previous = audio::PreviousWindowRight::new();
    let mut timeline = VorbisTimeline::new();
    let mut frames = 0u64;
    let mut first_page_samples = Vec::new();
    let mut first_page_complete = false;
    let mut saw_end = false;
    while let Some(packet) = read_ogg_packet(&mut reader)? {
        if packet.stream_serial() != serial || packet.first_in_stream() {
            return Err(corrupt(
                "Ogg содержит несколько или цепочку логических потоков",
            ));
        }
        if saw_end {
            return Err(corrupt("в Ogg есть данные после конца логического потока"));
        }
        if packet.data.is_empty() {
            return Err(corrupt("пустой пакет Vorbis"));
        }
        let (_, mut decoded) =
            decode_vorbis_packet(&ident, &setup_header, &packet.data, &mut previous, channels)?;
        let decoded_frames = decoded.first().map_or(0, Vec::len);
        timeline.add_packet(&packet, decoded_frames)?;
        let mut packet_frames = decoded_frames;
        if packet.last_in_stream() {
            saw_end = true;
            let target = timeline.finish()?.packet_range(frames, decoded_frames).end;
            for channel in &mut decoded {
                channel.truncate(target);
            }
            packet_frames = decoded.first().map_or(0, Vec::len);
        }
        let next_frames = frames
            .checked_add(packet_frames as u64)
            .ok_or_else(|| corrupt("число PCM-кадров Vorbis переполняется"))?;
        checked_sample_count(next_frames, channels)?;

        if !first_page_complete {
            for frame in 0..packet_frames {
                for channel in &decoded {
                    first_page_samples.push(channel[frame]);
                }
            }
            if packet.last_in_page() {
                first_page_complete = true;
                let start_offset = timeline.first_page_start_offset()?;
                let frame_count = first_page_samples.len() / usize::from(channels);
                let skip = VorbisPcmRange {
                    start: start_offset,
                    end: u64::MAX,
                }
                .packet_range(0, frame_count)
                .start;
                for frame in first_page_samples
                    .chunks_exact(usize::from(channels))
                    .skip(skip)
                {
                    envelope.add_frame(frame)?;
                }
                first_page_samples.clear();
            }
        } else {
            if channels == 1 {
                for sample in decoded[0].iter().take(packet_frames) {
                    envelope.add_frame(std::slice::from_ref(sample))?;
                }
            } else {
                for (&left, &right) in decoded[0].iter().zip(&decoded[1]).take(packet_frames) {
                    envelope.add_frame(&[left, right])?;
                }
            }
        }

        if packet_index.len() >= MAX_PACKET_COUNT {
            return Err(too_large_file(packet_index.len().saturating_add(1)));
        }
        let next_index_bytes = packet_index
            .len()
            .checked_add(1)
            .and_then(|count| count.checked_mul(INDEX_ENTRY_BYTES))
            .ok_or_else(|| corrupt("размер индекса Vorbis переполняется"))?;
        if next_index_bytes > MAX_PREPARED_AUDIO_BYTES {
            return Err(too_large_file(next_index_bytes));
        }
        let payload_offset = packet_payload.len();
        let byte_len =
            u32::try_from(packet.data.len()).map_err(|_| too_large_file(packet.data.len()))?;
        let next_payload_len = payload_offset
            .checked_add(packet.data.len())
            .ok_or_else(|| corrupt("размер пакетов Vorbis переполняется"))?;
        if next_payload_len > MAX_PREPARED_AUDIO_BYTES {
            return Err(too_large_file(next_payload_len));
        }
        packet_index.push(PacketIndex {
            frame_start: frames,
            payload_offset: payload_offset as u64,
            byte_len,
        });
        packet_payload.extend_from_slice(&packet.data);
        frames = next_frames;
    }
    if !saw_end {
        return Err(corrupt("Ogg не завершил логический поток"));
    }
    let range = timeline.finish()?;
    checked_sample_count(range.frames(), channels)?;
    let mut payload = Vec::with_capacity(header_size + packet_payload.len());
    payload.extend_from_slice(&ident_bytes);
    payload.extend_from_slice(&comment_bytes);
    payload.extend_from_slice(&setup_bytes);
    payload.extend_from_slice(&packet_payload);
    let index_bytes = encode_index(&packet_index)?;
    write_container(
        ContainerMetadata {
            codec: Codec::Vorbis,
            channels,
            sample_rate: ident.audio_sample_rate,
            frames: range.frames(),
            pre_skip: range.start,
            header_lengths: [ident_bytes.len(), comment_bytes.len(), setup_bytes.len()],
        },
        &envelope.finish()?,
        &index_bytes,
        &payload,
    )
}

pub(crate) fn read_ogg_packet<T: std::io::Read + std::io::Seek>(
    reader: &mut PacketReader<T>,
) -> Result<Option<ogg::Packet>, DecodeError> {
    reader
        .read_packet()
        .map_err(|error| corrupt(&format!("Ogg: {error}")))
}

pub(crate) fn read_same_stream_packet<T: std::io::Read + std::io::Seek>(
    reader: &mut PacketReader<T>,
    serial: u32,
) -> Result<ogg::Packet, DecodeError> {
    let packet = read_ogg_packet(reader)?.ok_or_else(|| corrupt("обрезанный заголовок Vorbis"))?;
    if packet.stream_serial() != serial || packet.first_in_stream() {
        return Err(corrupt(
            "Ogg содержит несколько или цепочку логических потоков",
        ));
    }
    Ok(packet)
}

fn check_vorbis_header_size(bytes: usize) -> Result<(), DecodeError> {
    if bytes > MAX_VORBIS_HEADER_BYTES {
        return Err(too_large_file(bytes));
    }
    Ok(())
}

fn validate_comment_header(bytes: &[u8]) -> Result<(), DecodeError> {
    if bytes.len() < 7 || bytes[0] != 3 || &bytes[1..7] != b"vorbis" {
        return Err(corrupt("неверный заголовок Vorbis comment"));
    }
    let mut position = 7usize;
    let vendor_len = read_u32(bytes, position)? as usize;
    position += 4;
    let vendor_end = position
        .checked_add(vendor_len)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| corrupt("обрезанный vendor в заголовке Vorbis"))?;
    std::str::from_utf8(&bytes[position..vendor_end])
        .map_err(|_| corrupt("vendor Vorbis не является UTF-8"))?;
    position = vendor_end;
    let comment_count = read_u32(bytes, position)? as usize;
    position += 4;
    if comment_count > (bytes.len() - position) / 4 {
        return Err(corrupt("счётчик comment Vorbis превышает размер заголовка"));
    }
    for _ in 0..comment_count {
        let comment_len = read_u32(bytes, position)? as usize;
        position += 4;
        let end = position
            .checked_add(comment_len)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| corrupt("обрезан comment Vorbis"))?;
        std::str::from_utf8(&bytes[position..end])
            .map_err(|_| corrupt("comment Vorbis не является UTF-8"))?;
        position = end;
    }
    if bytes.get(position) != Some(&1) || position + 1 != bytes.len() {
        return Err(corrupt("неверный framing bit заголовка Vorbis"));
    }
    Ok(())
}

fn preflight_vorbis_setup(bytes: &[u8]) -> Result<(), DecodeError> {
    if bytes.len() < 7 || bytes[0] != 5 || &bytes[1..7] != b"vorbis" {
        return Err(corrupt("неверный заголовок Vorbis setup"));
    }
    let mut bits = SetupBits {
        bytes: &bytes[7..],
        position: 0,
    };
    let codebook_count = bits.read(8)? + 1;
    let mut allocation_items = 0u64;
    for _ in 0..codebook_count {
        if bits.read(24)? != 0x56_43_42 {
            return Err(corrupt("неверная сигнатура кодбука Vorbis"));
        }
        let dimensions = u64::from(bits.read(16)?);
        let entries = u64::from(bits.read(24)?);
        if dimensions == 0 || entries == 0 {
            return Err(corrupt("пустой кодбук Vorbis"));
        }
        add_setup_items(&mut allocation_items, entries)?;

        if bits.read(1)? != 0 {
            let mut current_entry = 0u64;
            let mut codeword_length = bits.read(5)? + 1;
            while current_entry < entries {
                if codeword_length > 32 {
                    return Err(corrupt("длина кода Vorbis превышает 32 бита"));
                }
                let remaining = entries - current_entry;
                let width = u32::BITS - (remaining as u32).leading_zeros();
                let count = u64::from(bits.read(width)?);
                if count > remaining {
                    return Err(corrupt(&format!(
                        "неверный упорядоченный кодбук Vorbis: {count} записей из {remaining}"
                    )));
                }
                current_entry += count;
                codeword_length += 1;
            }
        } else {
            let sparse = bits.read(1)? != 0;
            for _ in 0..entries {
                if !sparse || bits.read(1)? != 0 {
                    let _ = bits.read(5)?;
                }
            }
        }

        let lookup_type = bits.read(4)?;
        if lookup_type > 2 {
            return Err(corrupt("неподдерживаемый тип lookup Vorbis"));
        }
        if lookup_type != 0 {
            let vector_items = entries
                .checked_mul(dimensions)
                .ok_or_else(|| corrupt("размер таблицы кодбука Vorbis переполняется"))?;
            // Тип 1 хранит корень степени `dimensions`; тип 2 — векторную таблицу целиком.
            let lookup_items = if lookup_type == 1 {
                lookup1_values(entries, dimensions)
            } else {
                vector_items
            };
            add_setup_items(&mut allocation_items, lookup_items)?;
            add_setup_items(&mut allocation_items, vector_items)?;

            let _minimum = bits.read(32)?;
            let _delta = bits.read(32)?;
            let value_bits = bits.read(4)? + 1;
            let _sequence = bits.read(1)?;
            bits.skip(u64::from(value_bits) * lookup_items)?;
        }
    }
    Ok(())
}

fn lookup1_values(entries: u64, dimensions: u64) -> u64 {
    if dimensions >= 32 {
        return 1;
    }
    let mut low = 1u64;
    let mut high = entries + 1;
    while low + 1 < high {
        let base = low + (high - low) / 2;
        let fits = (0..dimensions).try_fold(1u64, |value, _| {
            value.checked_mul(base).filter(|value| *value <= entries)
        });
        if fits.is_some() {
            low = base;
        } else {
            high = base;
        }
    }
    low
}

fn add_setup_items(total: &mut u64, count: u64) -> Result<(), DecodeError> {
    *total = total
        .checked_add(count)
        .filter(|total| *total <= MAX_VORBIS_SETUP_ITEMS)
        .ok_or_else(|| {
            DecodeError::Unsupported("таблицы кодбука Vorbis слишком велики".to_owned())
        })?;
    Ok(())
}

struct SetupBits<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl SetupBits<'_> {
    fn read(&mut self, count: u32) -> Result<u32, DecodeError> {
        if count > 32 {
            return Err(corrupt("неверная ширина поля setup Vorbis"));
        }
        let mut value = 0u32;
        for bit in 0..count {
            let byte = self
                .bytes
                .get(self.position / 8)
                .ok_or_else(|| corrupt("обрезанный setup Vorbis"))?;
            value |= u32::from((byte >> (self.position % 8)) & 1) << bit;
            self.position = self
                .position
                .checked_add(1)
                .ok_or_else(|| corrupt("смещение setup Vorbis переполняется"))?;
        }
        Ok(value)
    }

    fn skip(&mut self, count: u64) -> Result<(), DecodeError> {
        let count = usize::try_from(count)
            .map_err(|_| corrupt("размер таблицы setup Vorbis слишком велик"))?;
        let end = self
            .position
            .checked_add(count)
            .ok_or_else(|| corrupt("смещение setup Vorbis переполняется"))?;
        let available = self
            .bytes
            .len()
            .checked_mul(8)
            .ok_or_else(|| corrupt("размер setup Vorbis переполняется"))?;
        if end > available {
            return Err(corrupt("обрезана таблица кодбука Vorbis"));
        }
        self.position = end;
        Ok(())
    }
}

fn decode_vorbis_packet(
    ident: &header::IdentHeader,
    setup: &header::SetupHeader,
    packet: &[u8],
    previous: &mut audio::PreviousWindowRight,
    channels: u16,
) -> Result<(usize, Vec<Vec<f32>>), DecodeError> {
    #[cfg(test)]
    VORBIS_PACKET_DECODE_COUNT.with(|count| count.set(count.get() + 1));

    let was_empty = previous.is_empty();
    let nominal_frames = vorbis_packet_sample_count(ident, setup, packet)?;
    let max_packet_samples = nominal_frames
        .checked_mul(usize::from(channels))
        .ok_or_else(|| corrupt("размер пакета Vorbis переполняется"))?;
    if max_packet_samples > MAX_CLIP_SAMPLES {
        return Err(corrupt("пакет больше лимита декодирования"));
    }
    let decoded = catch_unwind(AssertUnwindSafe(|| {
        audio::read_audio_packet_generic::<Vec<Vec<f32>>>(ident, setup, packet, previous)
    }))
    .map_err(|_| corrupt("сбой декодера Vorbis"))?
    .map_err(|error| corrupt(&format!("пакет Vorbis: {error}")))?;
    if decoded.len() != usize::from(channels) {
        return Err(corrupt(
            "число каналов пакета Vorbis не совпадает с заголовком",
        ));
    }
    let decoded_frames = decoded.first().map_or(0, Vec::len);
    if decoded
        .iter()
        .any(|channel| channel.len() != decoded_frames)
        || (was_empty && decoded_frames != 0)
        || (!was_empty && decoded_frames != nominal_frames)
    {
        return Err(corrupt("неверная длина декодированного пакета Vorbis"));
    }
    Ok((nominal_frames, decoded))
}

pub(crate) fn vorbis_packet_sample_count(
    ident: &header::IdentHeader,
    setup: &header::SetupHeader,
    packet: &[u8],
) -> Result<usize, DecodeError> {
    catch_unwind(AssertUnwindSafe(|| {
        audio::get_decoded_sample_count(ident, setup, packet)
    }))
    .map_err(|_| corrupt("сбой декодера Vorbis"))?
    .map_err(|error| corrupt(&format!("пакет Vorbis: {error}")))
}

fn encode_index(index: &[PacketIndex]) -> Result<Vec<u8>, DecodeError> {
    let size = index
        .len()
        .checked_mul(INDEX_ENTRY_BYTES)
        .filter(|size| *size <= MAX_PREPARED_AUDIO_BYTES)
        .ok_or_else(|| too_large_file(MAX_PREPARED_AUDIO_BYTES.saturating_add(1)))?;
    let mut bytes = Vec::with_capacity(size);
    for entry in index {
        bytes.extend_from_slice(&entry.frame_start.to_le_bytes());
        bytes.extend_from_slice(&entry.payload_offset.to_le_bytes());
        bytes.extend_from_slice(&entry.byte_len.to_le_bytes());
    }
    Ok(bytes)
}

fn write_container(
    metadata: ContainerMetadata,
    envelope: &[u8],
    packet_index: &[u8],
    payload: &[u8],
) -> Result<Vec<u8>, DecodeError> {
    if envelope.len() > u32::MAX as usize || !packet_index.len().is_multiple_of(INDEX_ENTRY_BYTES) {
        return Err(corrupt("размер метаданных RVEAUDIO не представим"));
    }
    let [ident_len, comment_len, setup_len] = metadata.header_lengths;
    let header_lengths = [
        u32::try_from(ident_len).map_err(|_| too_large_file(ident_len))?,
        u32::try_from(comment_len).map_err(|_| too_large_file(comment_len))?,
        u32::try_from(setup_len).map_err(|_| too_large_file(setup_len))?,
    ];
    let payload_len = u64::try_from(payload.len()).map_err(|_| too_large_file(payload.len()))?;
    let packet_count = u32::try_from(packet_index.len() / INDEX_ENTRY_BYTES)
        .map_err(|_| too_large_file(packet_index.len()))?;
    let total = HEADER_BYTES
        .checked_add(envelope.len())
        .and_then(|size| size.checked_add(packet_index.len()))
        .and_then(|size| size.checked_add(payload.len()))
        .filter(|size| *size <= MAX_PREPARED_AUDIO_BYTES)
        .ok_or_else(|| too_large_file(MAX_PREPARED_AUDIO_BYTES.saturating_add(1)))?;
    let mut output = Vec::with_capacity(total);
    output.extend_from_slice(MAGIC);
    output.extend_from_slice(&PREPARED_AUDIO_VERSION.to_le_bytes());
    output.push(match metadata.codec {
        Codec::PcmI16 => CODEC_PCM_I16,
        Codec::PcmF32 => CODEC_PCM_F32,
        Codec::Vorbis => CODEC_VORBIS,
    });
    output.push(metadata.channels as u8);
    output.extend_from_slice(&0u16.to_le_bytes());
    output.extend_from_slice(&metadata.sample_rate.to_le_bytes());
    output.extend_from_slice(&metadata.frames.to_le_bytes());
    output.extend_from_slice(&metadata.pre_skip.to_le_bytes());
    output.extend_from_slice(&(envelope.len() as u32).to_le_bytes());
    output.extend_from_slice(&packet_count.to_le_bytes());
    output.extend_from_slice(&payload_len.to_le_bytes());
    for length in header_lengths {
        output.extend_from_slice(&length.to_le_bytes());
    }
    if output.len() != HEADER_BYTES {
        return Err(corrupt("неверный размер заголовка RVEAUDIO"));
    }
    output.extend_from_slice(envelope);
    output.extend_from_slice(packet_index);
    output.extend_from_slice(payload);
    Ok(output)
}

pub(crate) fn parse_prepared_header(
    bytes: &[u8],
    file_size: u64,
) -> Result<PreparedAudioHeader, DecodeError> {
    if file_size > MAX_PREPARED_AUDIO_BYTES as u64 {
        return Err(too_large_file(
            usize::try_from(file_size).unwrap_or(usize::MAX),
        ));
    }
    if bytes.len() < HEADER_BYTES || !is_prepared_audio(bytes) {
        return Err(corrupt("нет заголовка RVEAUDIO"));
    }
    let version = read_u32(bytes, 8)?;
    if version != PREPARED_AUDIO_VERSION {
        return Err(DecodeError::Unsupported(format!(
            "версия RVEAUDIO {version}; поддерживается {PREPARED_AUDIO_VERSION}"
        )));
    }
    let codec = match bytes[12] {
        CODEC_PCM_I16 => Codec::PcmI16,
        CODEC_PCM_F32 => Codec::PcmF32,
        CODEC_VORBIS => Codec::Vorbis,
        value => return Err(DecodeError::Unsupported(format!("кодек RVEAUDIO {value}"))),
    };
    let channels = u16::from(bytes[13]);
    if !(1..=2).contains(&channels) || read_u16(bytes, 14)? != 0 {
        return Err(corrupt("неверные каналы или резервные поля RVEAUDIO"));
    }
    let sample_rate = read_u32(bytes, 16)?;
    if sample_rate == 0 {
        return Err(corrupt("частота дискретизации RVEAUDIO равна 0"));
    }
    let frames = read_u64(bytes, 20)?;
    let sample_count = checked_sample_count(frames, channels)?;
    let pre_skip = read_u64(bytes, 28)?;
    if pre_skip > MAX_CLIP_SAMPLES as u64 {
        return Err(corrupt("pre-skip RVEAUDIO превышает лимит"));
    }
    let envelope_len = read_u32(bytes, 36)? as usize;
    let packet_count = read_u32(bytes, 40)? as usize;
    let payload_len = read_u64(bytes, 44)?;
    if payload_len > MAX_PREPARED_AUDIO_BYTES as u64 {
        return Err(too_large_file(
            usize::try_from(payload_len).unwrap_or(usize::MAX),
        ));
    }
    let header_lengths = [
        read_u32(bytes, 52)? as usize,
        read_u32(bytes, 56)? as usize,
        read_u32(bytes, 60)? as usize,
    ];
    let expected_envelope_len = decode::envelope_bucket_count(frames, sample_rate)?;
    if envelope_len != expected_envelope_len {
        return Err(corrupt("размер огибающей не совпадает с длительностью"));
    }
    if packet_count > MAX_PACKET_COUNT {
        return Err(corrupt("число пакетов RVEAUDIO превышает лимит"));
    }
    let index_len = packet_count
        .checked_mul(INDEX_ENTRY_BYTES)
        .ok_or_else(|| corrupt("размер индекса RVEAUDIO переполняется"))?;
    let index_start = HEADER_BYTES
        .checked_add(envelope_len)
        .ok_or_else(|| corrupt("смещение огибающей переполняется"))?;
    let payload_start = index_start
        .checked_add(index_len)
        .ok_or_else(|| corrupt("смещение индекса переполняется"))?;
    let total = u64::try_from(payload_start)
        .ok()
        .and_then(|start| start.checked_add(payload_len))
        .ok_or_else(|| corrupt("общий размер RVEAUDIO переполняется"))?;
    if total != file_size {
        return Err(corrupt(
            "размер RVEAUDIO не совпадает с заголовком или есть хвостовые байты",
        ));
    }
    let header_total = header_lengths
        .into_iter()
        .try_fold(0u64, |total, length| total.checked_add(length as u64))
        .ok_or_else(|| corrupt("размер заголовков Vorbis переполняется"))?;
    if codec == Codec::Vorbis {
        if header_total == 0
            || header_total > MAX_VORBIS_HEADER_BYTES as u64
            || header_total > payload_len
        {
            return Err(corrupt("неверный размер заголовков Vorbis"));
        }
        if (frames > 0 && packet_count == 0) || header_lengths.contains(&0) {
            return Err(corrupt("неполные метаданные Vorbis"));
        }
    } else {
        if packet_count != 0 || header_lengths != [0; 3] || pre_skip != 0 {
            return Err(corrupt("PCM содержит индекс, заголовки или pre-skip"));
        }
        let width = if codec == Codec::PcmI16 { 2 } else { 4 };
        let expected_payload = sample_count
            .checked_mul(width as u64)
            .ok_or_else(|| corrupt("размер PCM RVEAUDIO переполняется"))?;
        if payload_len != expected_payload {
            return Err(corrupt("размер PCM payload не совпадает с длительностью"));
        }
    }
    let payload_start = u64::try_from(payload_start)
        .map_err(|_| corrupt("смещение payload RVEAUDIO слишком велико"))?;
    let packet_data_start = payload_start
        .checked_add(header_total)
        .ok_or_else(|| corrupt("смещение пакетов Vorbis переполняется"))?;
    Ok(PreparedAudioHeader {
        codec,
        channels,
        sample_rate,
        frames,
        pre_skip,
        packet_count,
        header_lengths,
        index_start: u64::try_from(index_start)
            .map_err(|_| corrupt("смещение индекса слишком велико"))?,
        payload_start,
        payload_len,
        packet_data_start,
    })
}

fn parse_container(bytes: &[u8]) -> Result<Container<'_>, DecodeError> {
    let header = parse_prepared_header(bytes, bytes.len() as u64)?;
    let envelope_start = HEADER_BYTES;
    let index_start = usize::try_from(header.index_start)
        .map_err(|_| corrupt("смещение индекса слишком велико"))?;
    let payload_start = usize::try_from(header.payload_start)
        .map_err(|_| corrupt("смещение payload слишком велико"))?;
    let payload_end = payload_start
        .checked_add(
            usize::try_from(header.payload_len)
                .map_err(|_| corrupt("размер payload слишком велик"))?,
        )
        .ok_or_else(|| corrupt("конец payload переполняется"))?;
    let envelope = &bytes[envelope_start..index_start];
    let packet_index = &bytes[index_start..payload_start];
    let payload = &bytes[payload_start..payload_end];
    let packet_data_start = usize::try_from(header.packet_data_start - header.payload_start)
        .map_err(|_| corrupt("смещение пакетов Vorbis слишком велико"))?;
    let packet_data_len = payload.len() - packet_data_start;
    let container = Container {
        codec: header.codec,
        channels: header.channels,
        sample_rate: header.sample_rate,
        frames: header.frames,
        pre_skip: header.pre_skip,
        envelope,
        packet_index,
        payload,
        packet_count: header.packet_count,
        header_lengths: header.header_lengths,
        packet_data_start,
    };
    if header.codec == Codec::Vorbis {
        let raw_end = header
            .frames
            .checked_add(header.pre_skip)
            .ok_or_else(|| corrupt("конечная позиция Vorbis переполняется"))?;
        let mut expected_offset = 0u64;
        let mut previous_frame = 0u64;
        for index in 0..header.packet_count {
            let start = index * INDEX_ENTRY_BYTES;
            let entry = PacketIndex {
                frame_start: read_u64(packet_index, start)?,
                payload_offset: read_u64(packet_index, start + 8)?,
                byte_len: read_u32(packet_index, start + 16)?,
            };
            if entry.byte_len == 0
                || entry.payload_offset != expected_offset
                || entry.frame_start > raw_end
                || (index == 0 && entry.frame_start != 0)
                || (index > 0 && entry.frame_start < previous_frame)
            {
                return Err(corrupt("неверная запись индекса Vorbis"));
            }
            expected_offset = expected_offset
                .checked_add(u64::from(entry.byte_len))
                .ok_or_else(|| corrupt("смещение индекса Vorbis переполняется"))?;
            previous_frame = entry.frame_start;
        }
        if expected_offset != packet_data_len as u64 {
            return Err(corrupt("индекс Vorbis не покрывает payload пакетов"));
        }
    }
    Ok(container)
}

fn corrupt(message: &str) -> DecodeError {
    DecodeError::Corrupt(message.to_owned())
}

fn too_large_file(bytes: usize) -> DecodeError {
    DecodeError::Unsupported(format!(
        "готовый аудиофайл размером {bytes} байт превышает лимит {MAX_PREPARED_AUDIO_BYTES} байт"
    ))
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, DecodeError> {
    let value = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| corrupt("обрезанный заголовок RVEAUDIO"))?;
    Ok(u16::from_le_bytes([value[0], value[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, DecodeError> {
    let value = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| corrupt("обрезанный заголовок RVEAUDIO"))?;
    Ok(u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, DecodeError> {
    let value = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| corrupt("обрезанный заголовок RVEAUDIO"))?;
    Ok(u64::from_le_bytes([
        value[0], value[1], value[2], value[3], value[4], value[5], value[6], value[7],
    ]))
}

pub(crate) fn parse_packet_index_entry(bytes: &[u8]) -> Result<PacketIndex, DecodeError> {
    if bytes.len() != INDEX_ENTRY_BYTES {
        return Err(corrupt("неверный размер записи индекса Vorbis"));
    }
    Ok(PacketIndex {
        frame_start: read_u64(bytes, 0)?,
        payload_offset: read_u64(bytes, 8)?,
        byte_len: read_u32(bytes, 16)?,
    })
}

#[cfg(test)]
mod tests;
