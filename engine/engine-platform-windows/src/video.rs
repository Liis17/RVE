//! Декодирование видео через Media Foundation Source Reader.
//!
//! Кадры приходят как RGB32 (BGRX) после встроенной в Source Reader конвертации цвета и
//! отдаются строками сверху вниз в RGBA8 с непрозрачной альфой. Звук декодируется отдельным
//! Source Reader целиком в interleaved `f32`: сплешскрины короткие, а отдельный reader не
//! задерживает чтение кадров.

use std::path::Path;
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaType, IMFSample, IMFSourceReader, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFAudioFormat_Float,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio,
    MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToUInt64};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

/// Один кадр видео: RGBA8 строками сверху вниз и время показа от начала файла.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoFrame {
    pub time: Duration,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Звуковая дорожка видео: interleaved `f32` с частотой `sample_rate`.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

/// Последовательное чтение кадров видеофайла. Создаётся и используется в одном потоке.
pub struct VideoReader {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    stride: i32,
    duration: Duration,
    _runtime: MediaRuntime,
}

impl VideoReader {
    /// Открывает файл и настраивает вывод кадров в RGB32.
    pub fn open(path: &Path) -> Result<Self, String> {
        let runtime = MediaRuntime::start()?;
        let reader = source_reader(path, true)?;
        let media = unsafe {
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .and_then(|()| {
                    reader.SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                })
                .map_err(|error| format!("в файле нет видеодорожки: {error}"))?;
            let media = media_type(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
            reader
                .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &media)
                .map_err(|error| format!("кодек видео не поддерживается системой: {error}"))?;
            reader
                .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                .map_err(|error| error.to_string())?
        };
        let (width, height, stride) = frame_layout(&media)?;
        let duration = file_duration(&reader)?;
        Ok(Self {
            reader,
            width,
            height,
            stride,
            duration,
            _runtime: runtime,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Длительность файла.
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// Следующий кадр; `None` — конец файла.
    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>, String> {
        loop {
            let Some((sample, time)) =
                read_sample(&self.reader, MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?
            else {
                return Ok(None);
            };
            let Some(sample) = sample else {
                continue;
            };
            let rgba = copy_frame(&sample, self.width, self.height, self.stride)?;
            return Ok(Some(VideoFrame {
                time,
                width: self.width,
                height: self.height,
                rgba,
            }));
        }
    }
}

/// Декодирует звуковую дорожку целиком; `None` — у файла нет звука.
pub fn decode_video_audio(path: &Path) -> Result<Option<VideoAudio>, String> {
    let _runtime = MediaRuntime::start()?;
    let reader = source_reader(path, false)?;
    let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    let media = unsafe {
        if reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .and_then(|()| reader.SetStreamSelection(stream, true))
            .is_err()
        {
            return Ok(None);
        }
        let media = media_type(&MFMediaType_Audio, &MFAudioFormat_Float)?;
        reader
            .SetCurrentMediaType(stream, None, &media)
            .map_err(|error| format!("кодек звука не поддерживается системой: {error}"))?;
        reader
            .GetCurrentMediaType(stream)
            .map_err(|error| error.to_string())?
    };
    let (sample_rate, channels) = unsafe {
        (
            media
                .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                .map_err(|error| error.to_string())?,
            media
                .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                .map_err(|error| error.to_string())?,
        )
    };
    let channels = u16::try_from(channels)
        .ok()
        .filter(|channels| *channels > 0)
        .ok_or_else(|| format!("некорректное число каналов звука: {channels}"))?;
    if sample_rate == 0 {
        return Err("некорректная частота звука".to_owned());
    }
    let mut samples = Vec::new();
    while let Some((sample, _)) = read_sample(&reader, stream)? {
        let Some(sample) = sample else {
            continue;
        };
        with_buffer(&sample, |bytes| {
            samples.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|chunk| f32::from_le_bytes(*chunk)),
            );
            Ok(())
        })?;
    }
    Ok(Some(VideoAudio {
        sample_rate,
        channels,
        samples,
    }))
}

/// COM и Media Foundation на текущем потоке; освобождаются в обратном порядке при drop.
struct MediaRuntime {
    uninitialize_com: bool,
}

impl MediaRuntime {
    fn start() -> Result<Self, String> {
        // S_FALSE — COM уже инициализирован в этом потоке, его тоже нужно сбалансировать.
        // RPC_E_CHANGED_MODE — поток в STA: Source Reader работает и так, но баланс не нужен.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let uninitialize_com = result.is_ok();
        if let Err(error) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            if uninitialize_com {
                unsafe { CoUninitialize() };
            }
            return Err(format!("Media Foundation недоступен: {error}"));
        }
        Ok(Self { uninitialize_com })
    }
}

impl Drop for MediaRuntime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.uninitialize_com {
                CoUninitialize();
            }
        }
    }
}

fn source_reader(path: &Path, video_processing: bool) -> Result<IMFSourceReader, String> {
    let url = HSTRING::from(path.as_os_str());
    unsafe {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 1).map_err(|error| error.to_string())?;
        let attributes = attributes.ok_or_else(|| "MFCreateAttributes вернул null".to_owned())?;
        if video_processing {
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|error| error.to_string())?;
        }
        MFCreateSourceReaderFromURL(&url, &attributes)
            .map_err(|error| format!("{}: {error}", path.display()))
    }
}

fn media_type(
    major: &windows::core::GUID,
    subtype: &windows::core::GUID,
) -> Result<IMFMediaType, String> {
    unsafe {
        let media = MFCreateMediaType().map_err(|error| error.to_string())?;
        media
            .SetGUID(&MF_MT_MAJOR_TYPE, major)
            .and_then(|()| media.SetGUID(&MF_MT_SUBTYPE, subtype))
            .map_err(|error| error.to_string())?;
        Ok(media)
    }
}

/// Размер кадра и шаг строки в байтах; отрицательный шаг — строки снизу вверх.
fn frame_layout(media: &IMFMediaType) -> Result<(u32, u32, i32), String> {
    let size = unsafe { media.GetUINT64(&MF_MT_FRAME_SIZE) }.map_err(|error| error.to_string())?;
    let (width, height) = ((size >> 32) as u32, size as u32);
    if width == 0 || height == 0 {
        return Err("видео с нулевым размером кадра".to_owned());
    }
    let packed = i32::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or_else(|| "слишком широкий кадр видео".to_owned())?;
    let stride = unsafe { media.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .map(|stride| stride as i32)
        .unwrap_or(packed);
    if stride.unsigned_abs() < packed.unsigned_abs() {
        return Err(format!("шаг строки {stride} меньше ширины кадра {width}"));
    }
    Ok((width, height, stride))
}

fn file_duration(reader: &IMFSourceReader) -> Result<Duration, String> {
    unsafe {
        let mut value = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .map_err(|error| format!("длительность видео неизвестна: {error}"))?;
        let ticks = PropVariantToUInt64(&value);
        let _ = PropVariantClear(&mut value);
        let ticks = ticks.map_err(|error| error.to_string())?;
        Ok(Duration::from_nanos(ticks.saturating_mul(100)))
    }
}

/// Читает следующий sample потока: `None` — конец, `Some((None, _))` — пропуск без данных.
fn read_sample(
    reader: &IMFSourceReader,
    stream: u32,
) -> Result<Option<(Option<IMFSample>, Duration)>, String> {
    let mut flags = 0u32;
    let mut timestamp = 0i64;
    let mut sample = None;
    unsafe {
        reader
            .ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
            .map_err(|error| format!("ошибка декодирования: {error}"))?;
    }
    if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
        return Err("ошибка декодирования потока".to_owned());
    }
    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 && sample.is_none() {
        return Ok(None);
    }
    let time = Duration::from_nanos(u64::try_from(timestamp).unwrap_or(0).saturating_mul(100));
    Ok(Some((sample, time)))
}

fn with_buffer<T>(
    sample: &IMFSample,
    read: impl FnOnce(&[u8]) -> Result<T, String>,
) -> Result<T, String> {
    unsafe {
        let buffer = sample
            .ConvertToContiguousBuffer()
            .map_err(|error| error.to_string())?;
        let mut data = std::ptr::null_mut();
        let mut length = 0u32;
        buffer
            .Lock(&mut data, None, Some(&mut length))
            .map_err(|error| error.to_string())?;
        // SAFETY: Lock вернул указатель на `length` байт, действительный до Unlock.
        let result = read(std::slice::from_raw_parts(data, length as usize));
        let _ = buffer.Unlock();
        result
    }
}

fn copy_frame(sample: &IMFSample, width: u32, height: u32, stride: i32) -> Result<Vec<u8>, String> {
    with_buffer(sample, |bytes| bgrx_to_rgba(bytes, width, height, stride))
}

/// Переводит кадр BGRX с шагом `stride` в плотный RGBA8 сверху вниз с альфой 255.
fn bgrx_to_rgba(bytes: &[u8], width: u32, height: u32, stride: i32) -> Result<Vec<u8>, String> {
    let row_bytes = width as usize * 4;
    let pitch = stride.unsigned_abs() as usize;
    let needed = pitch * (height as usize - 1) + row_bytes;
    if bytes.len() < needed {
        return Err(format!(
            "буфер кадра {} байт меньше ожидаемых {needed}",
            bytes.len()
        ));
    }
    let mut rgba = vec![255; row_bytes * height as usize];
    for (row, target) in rgba.chunks_exact_mut(row_bytes).enumerate() {
        let source_row = if stride < 0 {
            height as usize - 1 - row
        } else {
            row
        };
        let start = source_row * pitch;
        let source = bytes[start..start + row_bytes].as_chunks::<4>().0;
        for (target, pixel) in target.as_chunks_mut::<4>().0.iter_mut().zip(source) {
            *target = [pixel[2], pixel[1], pixel[0], 255];
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgrx_rows_become_opaque_rgba_top_down() {
        // Два пикселя в строке и шаг 12 байт: последние 4 байта каждой строки — выравнивание.
        let bytes = [
            1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, //
            7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9,
        ];
        assert_eq!(
            bgrx_to_rgba(&bytes, 2, 2, 12).unwrap(),
            [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]
        );
        assert_eq!(
            bgrx_to_rgba(&bytes, 2, 2, -12).unwrap(),
            [9, 8, 7, 255, 12, 11, 10, 255, 3, 2, 1, 255, 6, 5, 4, 255]
        );
    }

    #[test]
    fn short_frame_buffer_is_rejected() {
        assert!(bgrx_to_rgba(&[0; 7], 2, 1, 8).is_err());
    }

    #[test]
    fn missing_file_reports_the_path() {
        let error = match VideoReader::open(Path::new("Z:/rve-missing/splash.mp4")) {
            Err(error) => error,
            Ok(_) => panic!("несуществующий файл открылся"),
        };
        assert!(
            error.contains("rve-missing") || error.contains("Media Foundation"),
            "{error}"
        );
    }

    /// Ручная проверка на реальном файле: `RVE_TEST_VIDEO=<путь к mp4 со звуком> cargo test
    /// -p engine-platform-windows -- --ignored`. В CI не запускается: нужен файл и кодеки ОС.
    #[test]
    #[ignore]
    fn decodes_frames_and_audio_of_a_real_file() {
        let path = std::env::var_os("RVE_TEST_VIDEO").expect("RVE_TEST_VIDEO");
        let mut reader = VideoReader::open(Path::new(&path)).unwrap();
        let (width, height) = reader.size();
        assert!(width > 0 && height > 0);
        assert!(reader.duration() > Duration::ZERO);
        let mut frames = 0;
        let mut last = Duration::ZERO;
        while let Some(frame) = reader.next_frame().unwrap() {
            assert_eq!(frame.rgba.len(), (width * height * 4) as usize);
            assert!(frame.time >= last);
            last = frame.time;
            frames += 1;
        }
        assert!(frames > 1);
        let audio = decode_video_audio(Path::new(&path)).unwrap().unwrap();
        assert!(audio.sample_rate > 0 && audio.channels > 0 && !audio.samples.is_empty());
        eprintln!(
            "{width}x{height}, {frames} кадров, {:?}, звук {} Гц x{} ({} сэмплов)",
            reader.duration(),
            audio.sample_rate,
            audio.channels,
            audio.samples.len()
        );
    }
}
