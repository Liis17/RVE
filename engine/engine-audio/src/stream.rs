//! Стриминг длинных клипов: файл читается диапазонами и декодируется по частям в потоке
//! `rve-audio-stream`, а голос микшера забирает кадры из SPSC-кольца `rtrb`.
//!
//! В памяти держится только кольцо (около [`BUFFER_SECONDS`] звука) и один прочитанный
//! диапазон файла, а не весь декодированный клип.
//!
//! Владение: кольцо выделяет поток стриминга. Голос микшера держит [`StreamReader`], а по
//! завершении callback возвращает его потоку `rve-audio` через отдельное кольцо, потому что
//! callback не освобождает память. Поток стриминга держит свой конец, пока читатель жив.

use crate::decode::{DecodeError, MAX_CLIP_SAMPLES, WavFormat, convert, parse_fmt};
use crate::prepared::{
    self, Codec, PreparedAudioHeader, VorbisDecoder, VorbisPacketSource, VorbisPcmRange,
    VorbisTimeline, read_ogg_packet, read_same_stream_packet,
};
use engine_scene::VoiceId;
use flume::{Receiver, RecvTimeoutError, Sender};
use ogg::PacketReader;
use rtrb::{Consumer, Producer, RingBuffer};
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Стерео-кадр; у моно-клипа оба канала равны.
pub type Frame = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PlaybackId(pub(crate) u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StreamMetadata {
    pub frames: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub envelope: Vec<u8>,
}

/// Сколько секунд звука держит кольцо одного голоса.
pub const BUFFER_SECONDS: f32 = 0.5;
/// Наименьшее кольцо в кадрах: короткие клипы и низкие частоты.
const MIN_BUFFER_FRAMES: usize = 4096;
/// Размер одного чтения файла.
const READ_CHUNK_BYTES: u64 = 64 * 1024;
/// Период долива колец.
const REFILL_PERIOD: Duration = Duration::from_millis(10);
/// Наибольший chunk `fmt ` WAV, который читается при разборе заголовка.
const MAX_FMT_BYTES: u64 = 4096;

/// Блокирующее чтение диапазонов файла. Вызывается только из потока стриминга.
pub trait ByteSource: Send {
    /// Размер файла в байтах.
    fn size(&self) -> u64;
    /// Читает `[start, end)`; диапазон лежит внутри файла.
    fn read(&mut self, range: Range<u64>) -> Result<Vec<u8>, String>;
}

/// Открывает источник байт по виртуальному пути.
pub type OpenSource = Box<dyn FnMut(&str) -> Result<Box<dyn ByteSource>, String> + Send>;

struct Shared {
    /// Поток стриминга записал последний кадр незацикленного клипа.
    finished: AtomicBool,
}

/// Конец кольца у голоса микшера. Не выделяет и не освобождает память при чтении.
pub struct StreamReader {
    frames: Consumer<Frame>,
    shared: Arc<Shared>,
    pub sample_rate: u32,
    pub channels: u16,
    #[cfg(test)]
    drop_counter: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

/// Результат чтения кадра из кольца.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pull {
    Frame(Frame),
    /// Кольцо пусто, но поток ещё пишет: голос звучит тишиной до новых кадров.
    Underrun,
    /// Клип закончился.
    End,
}

impl StreamReader {
    pub fn pull(&mut self) -> Pull {
        if let Ok(frame) = self.frames.pop() {
            return Pull::Frame(frame);
        }
        if !self.shared.finished.load(Ordering::Acquire) {
            return Pull::Underrun;
        }
        // Кадры могли прийти между неудачным `pop` и чтением флага.
        match self.frames.pop() {
            Ok(frame) => Pull::Frame(frame),
            Err(_) => Pull::End,
        }
    }

    pub(crate) fn discard_frames(&mut self, frames: u64) -> bool {
        for _ in 0..frames {
            match self.pull() {
                Pull::Frame(_) => {}
                Pull::Underrun | Pull::End => return false,
            }
        }
        true
    }
}

impl fmt::Debug for StreamReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamReader")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
impl Drop for StreamReader {
    fn drop(&mut self) {
        if let Some(counter) = &self.drop_counter {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Задание потоку стриминга.
#[derive(Debug)]
pub(crate) enum StreamJob {
    Probe {
        playback_id: PlaybackId,
        voice: VoiceId,
        path: String,
    },
    Open {
        playback_id: PlaybackId,
        voice: VoiceId,
        path: String,
        looping: bool,
        start_frame: u64,
    },
    Seek {
        previous_playback_id: PlaybackId,
        playback_id: PlaybackId,
        voice: VoiceId,
        path: String,
        start_frame: u64,
    },
}

/// Ответ потока стриминга потоку `rve-audio`.
pub(crate) enum StreamEvent {
    /// Кольцо заполнено, голос можно отдать микшеру.
    Ready {
        playback_id: PlaybackId,
        voice: VoiceId,
        reader: StreamReader,
    },
    /// Метаданные получены без создания кольца.
    Probed {
        playback_id: PlaybackId,
        voice: VoiceId,
        path: String,
        metadata: StreamMetadata,
    },
    /// Клип не открылся; голос не начнёт звучать.
    OpenFailed {
        playback_id: PlaybackId,
        voice: VoiceId,
        path: String,
        message: String,
    },
    /// Ошибка чтения или декодирования во время воспроизведения; голос доиграет буфер и закончится.
    Broken {
        playback_id: PlaybackId,
        voice: VoiceId,
        path: String,
        message: String,
    },
}

/// Декодер, выдающий кадры порциями.
trait FrameDecoder: Send {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// Добавляет в `out` следующую порцию кадров; `false` — конец клипа.
    fn decode(&mut self, out: &mut Vec<Frame>) -> Result<bool, DecodeError>;
    /// Переходит на PCM-кадр, `frames()` означает конец клипа.
    fn seek(&mut self, frame: u64) -> Result<(), DecodeError>;

    fn rewind(&mut self) -> Result<(), DecodeError> {
        self.seek(0)
    }
}

/// Открывает декодер по расширению (`wav` или `ogg`, без учёта регистра).
fn open_decoder(
    path: &str,
    mut source: Box<dyn ByteSource>,
) -> Result<Box<dyn FrameDecoder>, DecodeError> {
    catch_unwind(AssertUnwindSafe(|| {
        let prefix_len = source.size().min(27);
        let prefix = read_exact_range(&mut *source, 0..prefix_len)?;
        let prepared_audio = prepared::is_prepared_audio(&prefix);
        let source = Box::new(PrefixSource { source, prefix }) as Box<dyn ByteSource>;
        if prepared_audio {
            return Ok(Box::new(PreparedStream::open(source)?) as Box<dyn FrameDecoder>);
        }
        open_source_decoder(path, source)
    }))
    .unwrap_or_else(|_| Err(corrupt("сбой при разборе аудиофайла")))
}

fn open_source_decoder(
    path: &str,
    source: Box<dyn ByteSource>,
) -> Result<Box<dyn FrameDecoder>, DecodeError> {
    let extension = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "wav" => Ok(Box::new(WavStream::open(source)?)),
        "ogg" => Ok(Box::new(OggStream::open(source)?)),
        other => Err(DecodeError::Unsupported(format!(
            "расширение .{other} не поддерживается"
        ))),
    }
}

fn read_exact_range(
    source: &mut dyn ByteSource,
    range: Range<u64>,
) -> Result<Vec<u8>, DecodeError> {
    if range.start > range.end || range.end > source.size() {
        return Err(corrupt("диапазон чтения находится вне файла"));
    }
    let expected = range.end - range.start;
    let bytes = source.read(range).map_err(read_error)?;
    if bytes.len() as u64 != expected {
        return Err(corrupt("источник вернул меньше байт, чем запрошено"));
    }
    Ok(bytes)
}

struct PrefixSource {
    source: Box<dyn ByteSource>,
    prefix: Vec<u8>,
}

impl ByteSource for PrefixSource {
    fn size(&self) -> u64 {
        self.source.size()
    }

    fn read(&mut self, range: Range<u64>) -> Result<Vec<u8>, String> {
        let prefix_len = self.prefix.len() as u64;
        if range.start >= prefix_len {
            return self.source.read(range);
        }
        let prefix_end = range.end.min(prefix_len);
        let mut bytes = self.prefix[range.start as usize..prefix_end as usize].to_vec();
        if range.end > prefix_len {
            bytes.extend(self.source.read(prefix_len..range.end)?);
        }
        Ok(bytes)
    }
}

fn read_error(message: String) -> DecodeError {
    DecodeError::Corrupt(format!("чтение: {message}"))
}

struct WavStream {
    source: Box<dyn ByteSource>,
    format: WavFormat,
    data: Range<u64>,
    cursor: u64,
    frames: u64,
}

impl WavStream {
    fn open(mut source: Box<dyn ByteSource>) -> Result<Self, DecodeError> {
        let len = source.size();
        if len < 12 {
            return Err(corrupt("нет заголовка RIFF/WAVE"));
        }
        let header = read_exact_range(&mut *source, 0..12)?;
        if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
            return Err(corrupt("нет заголовка RIFF/WAVE"));
        }
        let mut format = None;
        let mut position = 12u64;
        while position + 8 <= len {
            let chunk = read_exact_range(&mut *source, position..position + 8)?;
            let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
            let body = position + 8;
            let available = len - body;
            if &chunk[0..4] == b"fmt " {
                if size > available || !(16..=MAX_FMT_BYTES).contains(&size) {
                    return Err(corrupt("обрезанный chunk fmt"));
                }
                let bytes = read_exact_range(&mut *source, body..body + size)?;
                format = Some(parse_fmt(&bytes)?);
            } else if &chunk[0..4] == b"data" {
                let format = format.ok_or_else(|| corrupt("chunk data раньше fmt"))?;
                if size > available {
                    return Err(corrupt(&format!(
                        "data заявлено {size} байт, в файле {available}"
                    )));
                }
                let frame_bytes = (format.bytes_per_sample * usize::from(format.channels)) as u64;
                if !size.is_multiple_of(frame_bytes) {
                    return Err(corrupt("data не делится на целое число кадров"));
                }
                let frames = size / frame_bytes;
                return Ok(Self {
                    source,
                    format,
                    data: body..body + size,
                    cursor: body,
                    frames,
                });
            }
            position = body + size + (size & 1);
        }
        Err(corrupt("нет chunk data"))
    }
}

impl FrameDecoder for WavStream {
    fn sample_rate(&self) -> u32 {
        self.format.sample_rate
    }

    fn channels(&self) -> u16 {
        self.format.channels
    }

    fn decode(&mut self, out: &mut Vec<Frame>) -> Result<bool, DecodeError> {
        if self.cursor >= self.data.end {
            return Ok(false);
        }
        let frame_bytes = (self.format.bytes_per_sample * usize::from(self.format.channels)) as u64;
        let chunk = (READ_CHUNK_BYTES / frame_bytes).max(1) * frame_bytes;
        let end = (self.cursor + chunk).min(self.data.end);
        let bytes = self.source.read(self.cursor..end).map_err(read_error)?;
        if bytes.len() as u64 != end - self.cursor {
            return Err(corrupt("прочитано меньше байт, чем запрошено"));
        }
        self.cursor = end;
        let step = self.format.bytes_per_sample;
        for frame in bytes.chunks_exact(frame_bytes as usize) {
            let left = convert(&frame[..step], self.format.samples)?;
            let right = if self.format.channels == 2 {
                convert(&frame[step..2 * step], self.format.samples)?
            } else {
                left
            };
            out.push([left, right]);
        }
        Ok(true)
    }

    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        if frame > self.frames {
            return Err(corrupt("позиция перемотки выходит за конец клипа"));
        }
        let frame_bytes = (self.format.bytes_per_sample * usize::from(self.format.channels)) as u64;
        self.cursor = self
            .data
            .start
            .checked_add(
                frame
                    .checked_mul(frame_bytes)
                    .ok_or_else(|| corrupt("смещение WAV переполняется"))?,
            )
            .ok_or_else(|| corrupt("смещение WAV переполняется"))?;
        Ok(())
    }
}

/// `Read + Seek` поверх [`ByteSource`] с буфером одного диапазона: lewton читает мелкими кусками.
struct SourceReader {
    source: Box<dyn ByteSource>,
    len: u64,
    position: u64,
    buffer: Vec<u8>,
    buffer_start: u64,
}

impl SourceReader {
    fn new(source: Box<dyn ByteSource>) -> Self {
        Self {
            len: source.size(),
            source,
            position: 0,
            buffer: Vec::new(),
            buffer_start: 0,
        }
    }
}

impl Read for SourceReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.len || out.is_empty() {
            return Ok(0);
        }
        let buffered = self.buffer_start..self.buffer_start + self.buffer.len() as u64;
        if !buffered.contains(&self.position) {
            let end = (self.position + READ_CHUNK_BYTES).min(self.len);
            self.buffer = self
                .source
                .read(self.position..end)
                .map_err(io::Error::other)?;
            self.buffer_start = self.position;
            if self.buffer.is_empty() {
                // Файл короче заявленного размера. Ok(0) здесь означал бы конец потока: ogg
                // тихо завершил бы клип. Пустой буфер не покрывает позицию, поэтому повтор читает снова.
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "файл обрезан: позиция {}, ожидалось {} байт",
                        self.position, self.len
                    ),
                ));
            }
        }
        let offset = (self.position - self.buffer_start) as usize;
        let count = out.len().min(self.buffer.len() - offset);
        out[..count].copy_from_slice(&self.buffer[offset..offset + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for SourceReader {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let position = match target {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.len.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "смещение вне файла"))?;
        self.position = position;
        Ok(position)
    }
}

#[derive(Clone, Copy)]
struct OggPacketLocation {
    page_offset: u64,
    skip_packets: u32,
}

#[derive(Clone, Copy)]
struct OggPacketIndex {
    frame_start: u64,
    location: OggPacketLocation,
}

struct OggStream {
    reader: PacketReader<SourceReader>,
    serial: u32,
    sample_rate: u32,
    channels: u16,
    frames: u64,
    start_offset: u64,
    end_frame: u64,
    index: Vec<OggPacketIndex>,
    vorbis: VorbisDecoder,
    pending_skip: usize,
    position: u64,
}

impl OggStream {
    fn open(mut source: Box<dyn ByteSource>) -> Result<Self, DecodeError> {
        let locations = scan_ogg_packet_locations(&mut *source)?;
        let mut reader = PacketReader::new(SourceReader::new(source));
        let ident_packet = read_ogg_packet(&mut reader)?
            .ok_or_else(|| corrupt("Ogg не содержит заголовка Vorbis"))?;
        if !ident_packet.first_in_stream() {
            return Err(corrupt("первый пакет Ogg не начинает логический поток"));
        }
        let serial = ident_packet.stream_serial();
        let comment_packet = read_same_stream_packet(&mut reader, serial)?;
        let setup_packet = read_same_stream_packet(&mut reader, serial)?;
        let (ident, setup) = prepared::parse_vorbis_headers(
            &ident_packet.data,
            &comment_packet.data,
            &setup_packet.data,
        )?;
        let channels = u16::from(ident.audio_channels);
        let sample_rate = ident.audio_sample_rate;
        let mut packet_number = 3usize;
        let mut index = Vec::new();
        let mut frames = 0u64;
        let mut timeline = VorbisTimeline::new();
        let mut saw_end = false;
        while let Some(packet) = read_ogg_packet(&mut reader)? {
            if packet.stream_serial() != serial || packet.first_in_stream() {
                return Err(corrupt(
                    "Ogg содержит несколько или цепочку логических потоков",
                ));
            }
            if saw_end || packet.data.is_empty() {
                return Err(corrupt("пустой пакет или данные после конца Ogg"));
            }
            let location = *locations
                .get(packet_number)
                .ok_or_else(|| corrupt("индекс страниц Ogg не совпадает с пакетами"))?;
            let packet_frames = prepared::vorbis_packet_sample_count(&ident, &setup, &packet.data)?;
            let packet_frames = if packet_number == 3 { 0 } else { packet_frames };
            timeline.add_packet(&packet, packet_frames)?;
            if packet.last_in_stream() {
                saw_end = true;
            }
            if index.len() > MAX_CLIP_SAMPLES / 32 {
                return Err(DecodeError::TooLarge {
                    samples: index.len().saturating_mul(32) as u64,
                });
            }
            index.push(OggPacketIndex {
                frame_start: frames,
                location,
            });
            frames = frames
                .checked_add(
                    u64::try_from(packet_frames)
                        .map_err(|_| corrupt("длина пакета Vorbis слишком велика"))?,
                )
                .ok_or_else(|| corrupt("число PCM-кадров Vorbis переполняется"))?;
            prepared::checked_sample_count(frames, channels)?;
            packet_number += 1;
        }
        if !saw_end || packet_number != locations.len() {
            return Err(corrupt("Ogg не завершил логический поток"));
        }
        let range = timeline.finish()?;
        prepared::checked_sample_count(range.frames(), channels)?;
        let first_packet = index
            .first()
            .ok_or_else(|| corrupt("Ogg не содержит аудиопакетов"))?;
        reader
            .seek_bytes(SeekFrom::Start(first_packet.location.page_offset))
            .map_err(|error| corrupt(&format!("ogg: {error}")))?;
        for _ in 0..first_packet.location.skip_packets {
            let _ = read_ogg_packet(&mut reader)?
                .ok_or_else(|| corrupt("обрезанный пакет Ogg при позиционировании"))?;
        }
        let vorbis = VorbisDecoder::new(ident, setup);
        let decoder = Self {
            reader,
            serial,
            sample_rate,
            channels,
            frames: range.frames(),
            start_offset: range.start,
            end_frame: range.end,
            index,
            vorbis,
            pending_skip: 0,
            position: 0,
        };
        Ok(decoder)
    }
}

struct OggPackets<'a> {
    reader: &'a mut PacketReader<SourceReader>,
    serial: u32,
    index: &'a [OggPacketIndex],
}

impl VorbisPacketSource for OggPackets<'_> {
    fn packet_frame_start(&mut self, index: usize) -> Result<u64, DecodeError> {
        self.index
            .get(index)
            .map(|entry| entry.frame_start)
            .ok_or_else(|| corrupt("индекс пакета Ogg выходит за границы"))
    }

    fn packet_data(&mut self, index: usize) -> Result<Vec<u8>, DecodeError> {
        let entry = *self
            .index
            .get(index)
            .ok_or_else(|| corrupt("индекс пакета Ogg выходит за границы"))?;
        self.reader
            .seek_bytes(SeekFrom::Start(entry.location.page_offset))
            .map_err(|error| corrupt(&format!("ogg: {error}")))?;
        for _ in 0..entry.location.skip_packets {
            let _ = read_ogg_packet(self.reader)?
                .ok_or_else(|| corrupt("обрезанный пакет Ogg при перемотке"))?;
        }
        let packet = read_ogg_packet(self.reader)?
            .ok_or_else(|| corrupt("обрезанный пакет Ogg при перемотке"))?;
        if packet.stream_serial() != self.serial || packet.first_in_stream() {
            return Err(corrupt("пакет Ogg не совпадает с индексом"));
        }
        Ok(packet.data)
    }
}

impl FrameDecoder for OggStream {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn decode(&mut self, out: &mut Vec<Frame>) -> Result<bool, DecodeError> {
        let index = self.vorbis.next_packet;
        let Some(entry) = self.index.get(index).copied() else {
            return Ok(false);
        };
        if entry.frame_start >= self.end_frame {
            return Ok(false);
        }
        let packet = read_ogg_packet(&mut self.reader)?
            .ok_or_else(|| corrupt("Ogg закончился до пакета из индекса"))?;
        if packet.stream_serial() != self.serial || packet.first_in_stream() {
            return Err(corrupt("пакет Ogg не совпадает с индексом"));
        }
        let (nominal_frames, mut decoded) =
            self.vorbis.decode_packet(&packet.data, self.channels)?;
        if decoded.len() != usize::from(self.channels) {
            return Err(corrupt("число каналов пакета не совпадает с заголовком"));
        }
        let next_start = self
            .index
            .get(index + 1)
            .map_or(self.end_frame, |next| next.frame_start.min(self.end_frame));
        let expected_frames = next_start - entry.frame_start;
        let last = self
            .index
            .get(index + 1)
            .is_none_or(|next| next.frame_start >= self.end_frame);
        let expected_frames_usize = usize::try_from(expected_frames)
            .map_err(|_| corrupt("длина пакета Vorbis слишком велика"))?;
        let range = VorbisPcmRange {
            start: self.start_offset,
            end: self.end_frame,
        };
        let packet_range = prepared::validate_vorbis_packet(
            &decoded,
            nominal_frames,
            expected_frames,
            entry.frame_start,
            range,
            last,
        )?;
        for channel in &mut decoded {
            channel.truncate(expected_frames_usize);
            channel.truncate(packet_range.end);
        }
        let skip = self.pending_skip.max(packet_range.start);
        if skip > decoded.first().map_or(0, Vec::len) {
            return Err(corrupt("смещение перемотки выходит за пакет Vorbis"));
        }
        let left = &decoded[0][skip..];
        let right = decoded.get(1).map_or(left, |channel| &channel[skip..]);
        out.extend(left.iter().zip(right).map(|(&l, &r)| [l, r]));
        self.position += (left.len()) as u64;
        self.pending_skip = 0;
        self.vorbis.next_packet += 1;
        Ok(true)
    }

    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        if frame > self.frames {
            return Err(corrupt("позиция перемотки выходит за конец клипа"));
        }
        let raw_frame = frame
            .checked_add(self.start_offset)
            .ok_or_else(|| corrupt("позиция перемотки Vorbis переполняется"))?;
        let next_packet = {
            let mut packets = OggPackets {
                reader: &mut self.reader,
                serial: self.serial,
                index: &self.index,
            };
            self.pending_skip =
                self.vorbis
                    .seek(raw_frame, self.end_frame, self.index.len(), &mut packets)?;
            self.vorbis.next_packet
        };
        self.position = frame;
        if next_packet < self.index.len() {
            let location = self.index[next_packet].location;
            self.reader
                .seek_bytes(SeekFrom::Start(location.page_offset))
                .map_err(|error| corrupt(&format!("ogg: {error}")))?;
            for _ in 0..location.skip_packets {
                let _ = read_ogg_packet(&mut self.reader)?
                    .ok_or_else(|| corrupt("обрезанный пакет Ogg при перемотке"))?;
            }
        }
        Ok(())
    }
}

fn scan_ogg_packet_locations(
    source: &mut dyn ByteSource,
) -> Result<Vec<OggPacketLocation>, DecodeError> {
    let size = source.size();
    let mut position = 0u64;
    let mut serial = None;
    let mut open_packet = None;
    let mut packets = Vec::new();
    let mut buffer_start = 0u64;
    let mut buffer_end = 0u64;
    let mut buffer = Vec::new();
    let mut saw_end = false;
    while position < size {
        if size - position < 27 {
            return Err(corrupt("обрезанный заголовок страницы Ogg"));
        }
        let header_table_end = position.saturating_add(27 + 255).min(size);
        if position < buffer_start || header_table_end > buffer_end {
            buffer_start = position;
            buffer_end = position.saturating_add(READ_CHUNK_BYTES).min(size);
            buffer = read_exact_range(source, buffer_start..buffer_end)?;
        }
        let header_table_start = usize::try_from(position - buffer_start)
            .map_err(|_| corrupt("смещение заголовка страницы Ogg слишком велико"))?;
        let header_table_end = usize::try_from(header_table_end - buffer_start)
            .map_err(|_| corrupt("размер заголовка страницы Ogg слишком велик"))?;
        let header_table = &buffer[header_table_start..header_table_end];
        let header = &header_table[..27];
        if &header[..4] != b"OggS" || header[4] != 0 || saw_end {
            return Err(corrupt("неверная страница Ogg"));
        }
        let page_serial = u32::from_le_bytes([header[14], header[15], header[16], header[17]]);
        if serial.is_some_and(|serial| serial != page_serial) {
            return Err(corrupt("Ogg содержит несколько логических потоков"));
        }
        serial = Some(page_serial);
        let flags = header[5];
        if (flags & 1 != 0) != open_packet.is_some() {
            return Err(corrupt("неверная граница продолженного пакета Ogg"));
        }
        let segment_count = u64::from(header[26]);
        let table_end = 27 + segment_count as usize;
        if table_end > header_table.len() {
            return Err(corrupt("обрезана таблица сегментов страницы Ogg"));
        }
        let table = &header_table[27..table_end];
        let body_bytes = table.iter().map(|&length| u64::from(length)).sum::<u64>();
        let page_bytes = 27u64
            .checked_add(segment_count)
            .and_then(|header| header.checked_add(body_bytes))
            .ok_or_else(|| corrupt("размер страницы Ogg переполняется"))?;
        let page_end = position
            .checked_add(page_bytes)
            .ok_or_else(|| corrupt("размер страницы Ogg переполняется"))?;
        if page_end > size {
            return Err(corrupt("обрезанная страница Ogg"));
        }
        let mut packets_started = 0u32;
        for &length in table {
            if open_packet.is_none() {
                open_packet = Some(OggPacketLocation {
                    page_offset: position,
                    skip_packets: packets_started,
                });
                packets_started = packets_started
                    .checked_add(1)
                    .ok_or_else(|| corrupt("слишком много пакетов на странице Ogg"))?;
            }
            if length < 255 {
                packets.push(
                    open_packet
                        .take()
                        .ok_or_else(|| corrupt("потеряна граница пакета Ogg"))?,
                );
            }
        }
        saw_end = flags & 4 != 0;
        position = page_end;
    }
    if position != size || open_packet.is_some() || !saw_end || packets.is_empty() {
        return Err(corrupt("Ogg не завершил логический поток"));
    }
    Ok(packets)
}

struct PreparedStream {
    source: Box<dyn ByteSource>,
    header: PreparedAudioHeader,
    vorbis: Option<VorbisDecoder>,
    pending_skip: usize,
    position: u64,
}

struct PreparedPackets<'a> {
    source: &'a mut dyn ByteSource,
    header: &'a PreparedAudioHeader,
}

impl PreparedPackets<'_> {
    fn entry(&mut self, index: usize) -> Result<prepared::PacketIndex, DecodeError> {
        if index >= self.header.packet_count {
            return Err(corrupt("индекс пакетов RVEAUDIO выходит за границы"));
        }
        let offset = self
            .header
            .index_start
            .checked_add(
                (index as u64)
                    .checked_mul(20)
                    .ok_or_else(|| corrupt("смещение индекса RVEAUDIO переполняется"))?,
            )
            .ok_or_else(|| corrupt("смещение индекса RVEAUDIO переполняется"))?;
        let bytes = read_exact_range(self.source, offset..offset + 20)?;
        prepared::parse_packet_index_entry(&bytes)
    }
}

impl VorbisPacketSource for PreparedPackets<'_> {
    fn packet_frame_start(&mut self, index: usize) -> Result<u64, DecodeError> {
        Ok(self.entry(index)?.frame_start)
    }

    fn packet_data(&mut self, index: usize) -> Result<Vec<u8>, DecodeError> {
        let entry = self.entry(index)?;
        let header_bytes = self.header.packet_data_start - self.header.payload_start;
        let packet_data_bytes = self.header.payload_len.saturating_sub(header_bytes);
        let packet_end = entry
            .payload_offset
            .checked_add(u64::from(entry.byte_len))
            .ok_or_else(|| corrupt("размер пакета RVEAUDIO переполняется"))?;
        if entry.byte_len == 0 || packet_end > packet_data_bytes {
            return Err(corrupt("неверная запись индекса пакетов RVEAUDIO"));
        }
        let start = self
            .header
            .packet_data_start
            .checked_add(entry.payload_offset)
            .ok_or_else(|| corrupt("смещение пакета RVEAUDIO переполняется"))?;
        let end = start
            .checked_add(u64::from(entry.byte_len))
            .ok_or_else(|| corrupt("размер пакета RVEAUDIO переполняется"))?;
        read_exact_range(self.source, start..end)
    }
}

impl PreparedStream {
    fn open(mut source: Box<dyn ByteSource>) -> Result<Self, DecodeError> {
        if source.size() < 64 {
            return Err(corrupt("обрезанный заголовок RVEAUDIO"));
        }
        let header_bytes = read_exact_range(&mut *source, 0..64)?;
        let header = prepared::parse_prepared_header(&header_bytes, source.size())?;
        let vorbis = if header.codec == Codec::Vorbis {
            let header_size = header.packet_data_start - header.payload_start;
            let bytes = read_exact_range(
                &mut *source,
                header.payload_start..header.payload_start + header_size,
            )?;
            let [ident_len, comment_len, setup_len] = header.header_lengths;
            let comment_start = ident_len;
            let setup_start = comment_start + comment_len;
            let (ident, setup) = prepared::parse_vorbis_headers(
                &bytes[..ident_len],
                &bytes[comment_start..setup_start],
                &bytes[setup_start..setup_start + setup_len],
            )?;
            if u16::from(ident.audio_channels) != header.channels
                || ident.audio_sample_rate != header.sample_rate
            {
                return Err(corrupt("заголовки Vorbis не совпадают с RVEAUDIO"));
            }
            Some(VorbisDecoder::new(ident, setup))
        } else {
            None
        };
        Ok(Self {
            source,
            header,
            vorbis,
            pending_skip: 0,
            position: 0,
        })
    }

    fn decode_vorbis(&mut self, out: &mut Vec<Frame>) -> Result<bool, DecodeError> {
        if self.position >= self.header.frames {
            return Ok(false);
        }
        let index = self
            .vorbis
            .as_ref()
            .ok_or_else(|| corrupt("нет декодера Vorbis RVEAUDIO"))?
            .next_packet;
        if index >= self.header.packet_count {
            return Err(corrupt(
                "в индексе RVEAUDIO закончились пакеты до конца клипа",
            ));
        }
        let (frame_start, next_frame, nominal, mut decoded) = {
            let mut packets = PreparedPackets {
                source: &mut *self.source,
                header: &self.header,
            };
            let frame_start = packets.packet_frame_start(index)?;
            let next_frame = if index + 1 < self.header.packet_count {
                packets.packet_frame_start(index + 1)?
            } else {
                self.header
                    .frames
                    .checked_add(self.header.pre_skip)
                    .ok_or_else(|| corrupt("конечная позиция Vorbis переполняется"))?
            };
            if next_frame < frame_start {
                return Err(corrupt("индекс RVEAUDIO не упорядочен"));
            }
            let packet = packets.packet_data(index)?;
            let vorbis = self
                .vorbis
                .as_mut()
                .ok_or_else(|| corrupt("нет декодера Vorbis RVEAUDIO"))?;
            let (nominal, decoded) = vorbis.decode_packet(&packet, self.header.channels)?;
            (frame_start, next_frame, nominal, decoded)
        };
        if decoded.len() != usize::from(self.header.channels) {
            return Err(corrupt("число каналов пакета не совпадает с заголовком"));
        }
        let expected_frames = usize::try_from(next_frame - frame_start)
            .map_err(|_| corrupt("длина пакета Vorbis слишком велика"))?;
        let last = index + 1 == self.header.packet_count;
        let range = prepared::VorbisPcmRange {
            start: self.header.pre_skip,
            end: self.header.frames + self.header.pre_skip,
        };
        let packet_range = prepared::validate_vorbis_packet(
            &decoded,
            nominal,
            expected_frames as u64,
            frame_start,
            range,
            last,
        )?;
        for channel in &mut decoded {
            channel.truncate(expected_frames);
            channel.truncate(packet_range.end);
        }
        let skip = self.pending_skip.max(packet_range.start);
        if skip > decoded.first().map_or(0, Vec::len) {
            return Err(corrupt("смещение перемотки выходит за пакет Vorbis"));
        }
        let left = &decoded[0][skip..];
        let right = decoded.get(1).map_or(left, |channel| &channel[skip..]);
        out.extend(left.iter().zip(right).map(|(&l, &r)| [l, r]));
        self.position += left.len() as u64;
        self.pending_skip = 0;
        self.vorbis
            .as_mut()
            .ok_or_else(|| corrupt("нет декодера Vorbis RVEAUDIO"))?
            .next_packet += 1;
        Ok(true)
    }
}

impl FrameDecoder for PreparedStream {
    fn sample_rate(&self) -> u32 {
        self.header.sample_rate
    }

    fn channels(&self) -> u16 {
        self.header.channels
    }

    fn decode(&mut self, out: &mut Vec<Frame>) -> Result<bool, DecodeError> {
        if self.header.codec == Codec::Vorbis {
            return self.decode_vorbis(out);
        }
        if self.position >= self.header.frames {
            return Ok(false);
        }
        let width = if self.header.codec == Codec::PcmI16 {
            2u64
        } else {
            4
        };
        let channels = u64::from(self.header.channels);
        let frame_bytes = width * channels;
        let count = (READ_CHUNK_BYTES / frame_bytes)
            .max(1)
            .min(self.header.frames - self.position);
        let start = self
            .header
            .payload_start
            .checked_add(
                self.position
                    .checked_mul(frame_bytes)
                    .ok_or_else(|| corrupt("смещение PCM RVEAUDIO переполняется"))?,
            )
            .ok_or_else(|| corrupt("смещение PCM RVEAUDIO переполняется"))?;
        let end = start
            .checked_add(count * frame_bytes)
            .ok_or_else(|| corrupt("размер PCM RVEAUDIO переполняется"))?;
        let bytes = read_exact_range(&mut *self.source, start..end)?;
        for frame in bytes.chunks_exact(frame_bytes as usize) {
            let left = decode_prepared_sample(&frame[..width as usize], self.header.codec)?;
            let right = if self.header.channels == 2 {
                decode_prepared_sample(
                    &frame[width as usize..(2 * width) as usize],
                    self.header.codec,
                )?
            } else {
                left
            };
            out.push([left, right]);
        }
        self.position += count;
        Ok(true)
    }

    fn seek(&mut self, frame: u64) -> Result<(), DecodeError> {
        if frame > self.header.frames {
            return Err(corrupt("позиция перемотки выходит за конец клипа"));
        }
        self.position = frame;
        if let Some(vorbis) = self.vorbis.as_mut() {
            let mut packets = PreparedPackets {
                source: &mut *self.source,
                header: &self.header,
            };
            let raw_frame = frame
                .checked_add(self.header.pre_skip)
                .ok_or_else(|| corrupt("позиция перемотки Vorbis переполняется"))?;
            let raw_end = self
                .header
                .frames
                .checked_add(self.header.pre_skip)
                .ok_or_else(|| corrupt("конечная позиция Vorbis переполняется"))?;
            self.pending_skip =
                vorbis.seek(raw_frame, raw_end, self.header.packet_count, &mut packets)?;
        }
        Ok(())
    }
}

fn decode_prepared_sample(bytes: &[u8], codec: Codec) -> Result<f32, DecodeError> {
    match codec {
        Codec::PcmI16 => Ok(f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0),
        Codec::PcmF32 => {
            let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if value.is_finite() {
                Ok(value)
            } else {
                Err(corrupt("нечисловой float-сэмпл в RVEAUDIO"))
            }
        }
        Codec::Vorbis => Err(corrupt("неверный PCM-кодек RVEAUDIO")),
    }
}

fn probe_metadata(path: &str, source: Box<dyn ByteSource>) -> Result<StreamMetadata, DecodeError> {
    catch_unwind(AssertUnwindSafe(|| probe_metadata_inner(path, source)))
        .unwrap_or_else(|_| Err(corrupt("сбой при чтении метаданных аудиофайла")))
}

fn probe_metadata_inner(
    path: &str,
    mut source: Box<dyn ByteSource>,
) -> Result<StreamMetadata, DecodeError> {
    let size = source.size();
    let prefix = read_exact_range(&mut *source, 0..size.min(27))?;
    let prepared_audio = prepared::is_prepared_audio(&prefix);
    let mut source = Box::new(PrefixSource { source, prefix }) as Box<dyn ByteSource>;
    if prepared_audio {
        if size < 64 {
            return Err(corrupt("обрезанный заголовок RVEAUDIO"));
        }
        let header_bytes = read_exact_range(&mut *source, 0..64)?;
        let header = prepared::parse_prepared_header(&header_bytes, size)?;
        let envelope = read_exact_range(&mut *source, 64..header.index_start)?;
        return Ok(StreamMetadata {
            frames: header.frames,
            sample_rate: header.sample_rate,
            channels: header.channels,
            envelope,
        });
    }
    match Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "wav" => {
            let decoder = WavStream::open(source)?;
            Ok(StreamMetadata {
                frames: decoder.frames,
                sample_rate: decoder.sample_rate(),
                channels: decoder.channels(),
                envelope: vec![u8::MAX],
            })
        }
        "ogg" => probe_ogg(source),
        other => Err(DecodeError::Unsupported(format!(
            "расширение .{other} не поддерживается"
        ))),
    }
}

fn probe_ogg(source: Box<dyn ByteSource>) -> Result<StreamMetadata, DecodeError> {
    let mut reader = PacketReader::new(SourceReader::new(source));
    let ident_packet =
        read_ogg_packet(&mut reader)?.ok_or_else(|| corrupt("Ogg не содержит заголовка Vorbis"))?;
    if !ident_packet.first_in_stream() {
        return Err(corrupt("первый пакет Ogg не начинает логический поток"));
    }
    let serial = ident_packet.stream_serial();
    let comment_packet = read_same_stream_packet(&mut reader, serial)?;
    let setup_packet = read_same_stream_packet(&mut reader, serial)?;
    let (ident, setup) = prepared::parse_vorbis_headers(
        &ident_packet.data,
        &comment_packet.data,
        &setup_packet.data,
    )?;
    let channels = u16::from(ident.audio_channels);
    let sample_rate = ident.audio_sample_rate;
    let mut decoder = VorbisDecoder::new(ident, setup);
    let mut first_page_frames = 0u64;
    let (first_page_granule, first_page_is_final) = loop {
        let packet = read_same_stream_packet(&mut reader, serial)?;
        if packet.data.is_empty() {
            return Err(corrupt("пустой пакет Vorbis"));
        }
        let (_, decoded) = decoder.decode_packet(&packet.data, channels)?;
        first_page_frames = first_page_frames
            .checked_add(decoded.first().map_or(0, Vec::len) as u64)
            .ok_or_else(|| corrupt("позиция PCM первой страницы переполняется"))?;
        if packet.last_in_page() {
            break (packet.absgp_page(), packet.last_in_stream());
        }
    };
    let mut source = reader.into_inner().source;
    let (last_serial, granule) = read_last_ogg_page(&mut *source)?;
    if last_serial != serial {
        return Err(corrupt("конечная страница Ogg относится к другому потоку"));
    }
    let range = VorbisPcmRange::new(
        first_page_frames,
        first_page_granule,
        first_page_is_final,
        granule,
    )?;
    let frames = range.frames();
    prepared::checked_sample_count(frames, channels)?;
    Ok(StreamMetadata {
        frames,
        sample_rate,
        channels,
        envelope: vec![u8::MAX],
    })
}

fn read_last_ogg_page(source: &mut dyn ByteSource) -> Result<(u32, u64), DecodeError> {
    const MAX_PAGE_BYTES: u64 = 27 + 255 + 255 * 255;
    let size = source.size();
    if size < 27 {
        return Err(corrupt("обрезанный заголовок страницы Ogg"));
    }
    let start = size.saturating_sub(MAX_PAGE_BYTES);
    let tail = read_exact_range(source, start..size)?;
    for offset in (0..=tail.len().saturating_sub(27)).rev() {
        if &tail[offset..offset + 4] != b"OggS" || tail[offset + 4] != 0 {
            continue;
        }
        let header_end = offset + 27;
        if header_end > tail.len() {
            continue;
        }
        let segment_count = usize::from(tail[offset + 26]);
        let table_end = header_end + segment_count;
        if table_end > tail.len() {
            continue;
        }
        let body_bytes = tail[header_end..table_end]
            .iter()
            .map(|&length| usize::from(length))
            .sum::<usize>();
        if table_end.checked_add(body_bytes) != Some(tail.len()) || tail[offset + 5] & 4 == 0 {
            continue;
        }
        let granule = u64::from_le_bytes(
            tail[offset + 6..offset + 14]
                .try_into()
                .map_err(|_| corrupt("обрезанная позиция granule Ogg"))?,
        );
        if granule == u64::MAX {
            continue;
        }
        let serial = u32::from_le_bytes(
            tail[offset + 14..offset + 18]
                .try_into()
                .map_err(|_| corrupt("обрезанный serial Ogg"))?,
        );
        return Ok((serial, granule));
    }
    Err(corrupt("не найдена конечная страница Ogg"))
}

fn corrupt(message: &str) -> DecodeError {
    DecodeError::Corrupt(message.to_owned())
}

/// Открытый стрим в потоке стриминга.
struct Active {
    playback_id: PlaybackId,
    voice: VoiceId,
    path: String,
    decoder: Box<dyn FrameDecoder>,
    frames: Producer<Frame>,
    shared: Arc<Shared>,
    looping: bool,
    /// Декодированные кадры, которые ещё не влезли в кольцо.
    pending: Vec<Frame>,
    pending_at: usize,
    /// Кадров с последней перемотки: пустой зацикленный клип не должен крутиться бесконечно.
    since_rewind: usize,
    done: bool,
}

impl Active {
    /// Доливает кольцо. Ошибка заканчивает стрим: голос доиграет то, что уже в кольце.
    fn fill(&mut self) -> Result<(), DecodeError> {
        while !self.done && self.frames.slots() > 0 {
            if self.pending_at < self.pending.len() {
                let free = self.frames.slots();
                let end = (self.pending_at + free).min(self.pending.len());
                for &frame in &self.pending[self.pending_at..end] {
                    // Место проверено выше; у кольца единственный писатель.
                    let _ = self.frames.push(frame);
                }
                self.pending_at = end;
                continue;
            }
            self.pending.clear();
            self.pending_at = 0;
            let more = match self.decoder.decode(&mut self.pending) {
                Ok(more) => more,
                Err(error) => {
                    self.finish();
                    return Err(error);
                }
            };
            self.since_rewind += self.pending.len();
            if more {
                continue;
            }
            if self.looping && self.since_rewind > 0 {
                self.since_rewind = 0;
                if let Err(error) = self.decoder.rewind() {
                    self.finish();
                    return Err(error);
                }
            } else if self.pending.is_empty() {
                self.finish();
            }
        }
        Ok(())
    }

    fn finish(&mut self) {
        self.done = true;
        self.shared.finished.store(true, Ordering::Release);
    }

    fn seek(
        &mut self,
        playback_id: PlaybackId,
        start_frame: u64,
    ) -> Result<StreamReader, DecodeError> {
        self.decoder.seek(start_frame)?;
        let (frames, consumer) = RingBuffer::new(
            ((self.decoder.sample_rate() as f32 * BUFFER_SECONDS) as usize).max(MIN_BUFFER_FRAMES),
        );
        self.frames = frames;
        self.shared = Arc::new(Shared {
            finished: AtomicBool::new(false),
        });
        self.playback_id = playback_id;
        self.pending.clear();
        self.pending_at = 0;
        self.since_rewind = 0;
        self.done = false;
        self.fill()?;
        Ok(StreamReader {
            frames: consumer,
            shared: Arc::clone(&self.shared),
            sample_rate: self.decoder.sample_rate(),
            channels: self.decoder.channels(),
            #[cfg(test)]
            drop_counter: None,
        })
    }
}

/// Открывает стрим и заполняет его кольцо.
fn open_stream(open: &mut OpenSource, job: &StreamJob) -> Result<(Active, StreamReader), String> {
    let StreamJob::Open {
        playback_id,
        voice,
        path,
        looping,
        start_frame,
    } = job
    else {
        return Err("запрос Probe не открывает стрим-кольцо".to_owned());
    };
    let source = open(path)?;
    let mut decoder = open_decoder(path, source).map_err(|error| error.to_string())?;
    let sample_rate = decoder.sample_rate();
    if sample_rate == 0 {
        return Err(DecodeError::Corrupt("частота дискретизации 0".into()).to_string());
    }
    decoder
        .seek(*start_frame)
        .map_err(|error| error.to_string())?;
    let capacity = ((sample_rate as f32 * BUFFER_SECONDS) as usize).max(MIN_BUFFER_FRAMES);
    let (producer, consumer) = RingBuffer::new(capacity);
    let shared = Arc::new(Shared {
        finished: AtomicBool::new(false),
    });
    let reader = StreamReader {
        frames: consumer,
        shared: Arc::clone(&shared),
        sample_rate,
        channels: decoder.channels(),
        #[cfg(test)]
        drop_counter: None,
    };
    let mut active = Active {
        playback_id: *playback_id,
        voice: *voice,
        path: path.to_owned(),
        decoder,
        frames: producer,
        shared,
        looping: *looping,
        pending: Vec::new(),
        pending_at: 0,
        since_rewind: 0,
        done: false,
    };
    active.fill().map_err(|error| error.to_string())?;
    Ok((active, reader))
}

/// Поток `rve-audio-stream`: открывает стримы и доливает их кольца, пока читатель жив.
pub(crate) fn stream_loop(
    jobs: Receiver<StreamJob>,
    events: Sender<StreamEvent>,
    mut open: OpenSource,
    cancel: &AtomicBool,
) {
    let mut active: Vec<Active> = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let mut defer_refill = false;
        let mut idle = false;
        match jobs.recv_timeout(REFILL_PERIOD) {
            Ok(StreamJob::Probe {
                playback_id,
                voice,
                path,
            }) => {
                let event = match open(&path).and_then(|source| {
                    probe_metadata(&path, source).map_err(|error| error.to_string())
                }) {
                    Ok(metadata) => StreamEvent::Probed {
                        playback_id,
                        voice,
                        path,
                        metadata,
                    },
                    Err(message) => StreamEvent::OpenFailed {
                        playback_id,
                        voice,
                        path,
                        message,
                    },
                };
                if events.send(event).is_err() {
                    break;
                }
            }
            Ok(StreamJob::Open {
                playback_id,
                voice,
                path,
                looping,
                start_frame,
            }) => {
                let job = StreamJob::Open {
                    playback_id,
                    voice,
                    path: path.clone(),
                    looping,
                    start_frame,
                };
                let event = match open_stream(&mut open, &job) {
                    Ok((stream, reader)) => {
                        active.push(stream);
                        StreamEvent::Ready {
                            playback_id,
                            voice,
                            reader,
                        }
                    }
                    Err(message) => StreamEvent::OpenFailed {
                        playback_id,
                        voice,
                        path,
                        message,
                    },
                };
                defer_refill = matches!(&event, StreamEvent::Ready { .. });
                if events.send(event).is_err() {
                    break;
                }
            }
            Ok(StreamJob::Seek {
                previous_playback_id,
                playback_id,
                voice,
                path,
                start_frame,
            }) => {
                let event = match active.iter_mut().find(|stream| {
                    stream.playback_id == previous_playback_id
                        && stream.voice == voice
                        && stream.path == path
                }) {
                    Some(stream) => match stream.seek(playback_id, start_frame) {
                        Ok(reader) => StreamEvent::Ready {
                            playback_id,
                            voice,
                            reader,
                        },
                        Err(error) => {
                            stream.finish();
                            StreamEvent::OpenFailed {
                                playback_id,
                                voice,
                                path,
                                message: error.to_string(),
                            }
                        }
                    },
                    None => StreamEvent::OpenFailed {
                        playback_id,
                        voice,
                        path,
                        message: "стрим для перемотки больше не активен".to_owned(),
                    },
                };
                defer_refill = matches!(&event, StreamEvent::Ready { .. });
                if events.send(event).is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => idle = true,
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !defer_refill {
            if idle {
                refill(&mut active, &events);
            } else {
                fill_active(&mut active, &events);
            }
        }
    }
}

/// Убирает стримы без читателя и доливает остальные.
fn refill(active: &mut Vec<Active>, events: &Sender<StreamEvent>) {
    active.retain(|stream| !stream.frames.is_abandoned());
    fill_active(active, events);
}

/// Доливает стримы, пока запросы в очереди ещё могут перематывать активное кольцо.
fn fill_active(active: &mut [Active], events: &Sender<StreamEvent>) {
    for stream in active.iter_mut() {
        if let Err(error) = stream.fill() {
            // Лог пишет поток `rve-audio` вместе с событием `Failed`.
            let _ = events.send(StreamEvent::Broken {
                playback_id: stream.playback_id,
                voice: stream.voice,
                path: stream.path.clone(),
                message: error.to_string(),
            });
        }
    }
}

/// Кольцо с готовыми кадрами для тестов микшера; `finished` помечает конец клипа.
#[cfg(test)]
pub(crate) fn test_reader(
    frames: &[Frame],
    sample_rate: u32,
    finished: bool,
) -> (Producer<Frame>, StreamReader) {
    let (mut producer, consumer) = RingBuffer::new(frames.len().max(1));
    for &frame in frames {
        producer.push(frame).expect("кольцо вмещает все кадры");
    }
    let reader = StreamReader {
        frames: consumer,
        shared: Arc::new(Shared {
            finished: AtomicBool::new(finished),
        }),
        sample_rate,
        channels: 2,
        #[cfg(test)]
        drop_counter: None,
    };
    (producer, reader)
}

#[cfg(test)]
pub(crate) fn test_reader_with_drop_counter(
    frames: &[Frame],
    sample_rate: u32,
    finished: bool,
    drop_counter: Arc<std::sync::atomic::AtomicUsize>,
) -> (Producer<Frame>, StreamReader) {
    let (producer, mut reader) = test_reader(frames, sample_rate, finished);
    reader.drop_counter = Some(drop_counter);
    (producer, reader)
}

#[cfg(test)]
mod tests;
