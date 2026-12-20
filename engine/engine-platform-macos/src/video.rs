//! Декодирование видео через AVFoundation `AVAssetReader`.
//!
//! Кадры читаются как `kCVPixelFormatType_32BGRA` и отдаются строками сверху вниз в RGBA8 с
//! непрозрачной альфой. Звук декодируется отдельным reader целиком в interleaved `f32`
//! 48 кГц стерео: AVFoundation сам пересэмплирует дорожку.

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send, msg_send_id};
use objc2_foundation::{CGSize, NSError, NSNumber, NSString, NSURL};
use std::ffi::c_void;
use std::path::Path;
use std::ptr;
use std::time::Duration;

/// Частота и число каналов, в которые AVFoundation переводит звук видео.
const AUDIO_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
/// `kCVPixelFormatType_32BGRA`.
const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// `kAudioFormatLinearPCM`.
const AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
/// `AVAssetReaderStatusFailed`.
const READER_STATUS_FAILED: isize = 3;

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

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: раскладка совпадает с `CMTime` из CoreMedia, кодировка — `{?=qiIq}`.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[
            Encoding::LongLong,
            Encoding::Int,
            Encoding::UInt,
            Encoding::LongLong,
        ],
    );
}

impl CMTime {
    fn seconds(self) -> f64 {
        if self.timescale <= 0 {
            0.0
        } else {
            self.value as f64 / f64::from(self.timescale)
        }
    }
}

#[repr(C)]
struct OpaqueCMSampleBuffer {
    _private: [u8; 0],
}

// SAFETY: непрозрачная структура CoreMedia, указатель кодируется как `^{opaqueCMSampleBuffer=}`.
unsafe impl RefEncode for OpaqueCMSampleBuffer {
    const ENCODING_REF: Encoding =
        Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

type SampleBuffer = *mut OpaqueCMSampleBuffer;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: &'static NSString;
    static AVMediaTypeAudio: &'static NSString;
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
    static AVLinearPCMBitDepthKey: &'static NSString;
    static AVLinearPCMIsFloatKey: &'static NSString;
    static AVLinearPCMIsNonInterleaved: &'static NSString;
    static AVLinearPCMIsBigEndianKey: &'static NSString;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetImageBuffer(buffer: SampleBuffer) -> *mut c_void;
    fn CMSampleBufferGetPresentationTimeStamp(buffer: SampleBuffer) -> CMTime;
    fn CMSampleBufferGetDataBuffer(buffer: SampleBuffer) -> *mut c_void;
    fn CMBlockBufferGetDataLength(buffer: *mut c_void) -> usize;
    fn CMBlockBufferCopyDataBytes(
        buffer: *mut c_void,
        offset: usize,
        length: usize,
        destination: *mut c_void,
    ) -> i32;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: &'static NSString;
    fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: *mut c_void) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetWidth(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(buffer: *mut c_void) -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
}

/// `kCVPixelBufferLock_ReadOnly`.
const LOCK_READ_ONLY: u64 = 1;

/// Последовательное чтение кадров видеофайла.
pub struct VideoReader {
    reader: Retained<AnyObject>,
    output: Retained<AnyObject>,
    width: u32,
    height: u32,
    duration: Duration,
}

impl VideoReader {
    /// Открывает файл и запускает чтение кадров в BGRA.
    pub fn open(path: &Path) -> Result<Self, String> {
        let asset = open_asset(path)?;
        let track = first_track(&asset, unsafe { AVMediaTypeVideo })
            .ok_or_else(|| format!("{}: в файле нет видеодорожки", path.display()))?;
        let settings = dictionary(&[(
            unsafe { kCVPixelBufferPixelFormatTypeKey },
            NSNumber::new_u32(PIXEL_FORMAT_BGRA),
        )]);
        let (reader, output) = start_reader(&asset, &track, &settings, path)?;
        let size: CGSize = unsafe { msg_send![&track, naturalSize] };
        let duration: CMTime = unsafe { msg_send![&asset, duration] };
        let (width, height) = (size.width.round() as u32, size.height.round() as u32);
        if width == 0 || height == 0 {
            return Err(format!(
                "{}: видео с нулевым размером кадра",
                path.display()
            ));
        }
        Ok(Self {
            reader,
            output,
            width,
            height,
            duration: Duration::from_secs_f64(duration.seconds().max(0.0)),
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
            let Some(sample) = next_sample(&self.reader, &self.output)? else {
                return Ok(None);
            };
            let frame = unsafe { copy_frame(sample.0) };
            if let Some(frame) = frame {
                return frame.map(Some);
            }
        }
    }
}

/// Декодирует звуковую дорожку целиком; `None` — у файла нет звука.
pub fn decode_video_audio(path: &Path) -> Result<Option<VideoAudio>, String> {
    let asset = open_asset(path)?;
    let Some(track) = first_track(&asset, unsafe { AVMediaTypeAudio }) else {
        return Ok(None);
    };
    let settings = unsafe {
        dictionary(&[
            (AVFormatIDKey, NSNumber::new_u32(AUDIO_FORMAT_LINEAR_PCM)),
            (AVSampleRateKey, NSNumber::new_u32(AUDIO_RATE)),
            (
                AVNumberOfChannelsKey,
                NSNumber::new_u32(u32::from(AUDIO_CHANNELS)),
            ),
            (AVLinearPCMBitDepthKey, NSNumber::new_u32(32)),
            (AVLinearPCMIsFloatKey, NSNumber::new_bool(true)),
            (AVLinearPCMIsNonInterleaved, NSNumber::new_bool(false)),
            (AVLinearPCMIsBigEndianKey, NSNumber::new_bool(false)),
        ])
    };
    let (reader, output) = start_reader(&asset, &track, &settings, path)?;
    let mut samples = Vec::new();
    while let Some(sample) = next_sample(&reader, &output)? {
        unsafe {
            let block = CMSampleBufferGetDataBuffer(sample.0);
            if block.is_null() {
                continue;
            }
            let length = CMBlockBufferGetDataLength(block);
            let mut bytes = vec![0u8; length];
            let status = CMBlockBufferCopyDataBytes(block, 0, length, bytes.as_mut_ptr().cast());
            if status != 0 {
                return Err(format!("ошибка чтения звука: {status}"));
            }
            samples.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|chunk| f32::from_le_bytes(*chunk)),
            );
        }
    }
    Ok(Some(VideoAudio {
        sample_rate: AUDIO_RATE,
        channels: AUDIO_CHANNELS,
        samples,
    }))
}

/// Владеет CMSampleBuffer из `copyNextSampleBuffer` (+1) и освобождает его.
struct OwnedSample(SampleBuffer);

impl Drop for OwnedSample {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.cast()) };
    }
}

fn open_asset(path: &Path) -> Result<Retained<AnyObject>, String> {
    if !path.is_file() {
        return Err(format!("{}: файл не найден", path.display()));
    }
    let text = path
        .to_str()
        .ok_or_else(|| format!("{}: путь не в UTF-8", path.display()))?;
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(text));
        let asset: Option<Retained<AnyObject>> = msg_send_id![class!(AVURLAsset), URLAssetWithURL: &*url, options: ptr::null::<AnyObject>()];
        asset.ok_or_else(|| format!("{}: AVURLAsset не создан", path.display()))
    }
}

fn first_track(asset: &AnyObject, media_type: &NSString) -> Option<Retained<AnyObject>> {
    unsafe {
        let tracks: Retained<AnyObject> = msg_send_id![asset, tracksWithMediaType: media_type];
        msg_send_id![&tracks, firstObject]
    }
}

fn dictionary(entries: &[(&NSString, Retained<NSNumber>)]) -> Retained<AnyObject> {
    unsafe {
        let dictionary: Retained<AnyObject> = msg_send_id![class!(NSMutableDictionary), dictionary];
        for (key, value) in entries {
            let _: () = msg_send![&dictionary, setObject: &**value, forKey: *key];
        }
        dictionary
    }
}

fn start_reader(
    asset: &AnyObject,
    track: &AnyObject,
    settings: &AnyObject,
    path: &Path,
) -> Result<(Retained<AnyObject>, Retained<AnyObject>), String> {
    unsafe {
        let mut error: *mut NSError = ptr::null_mut();
        let reader: Option<Retained<AnyObject>> =
            msg_send_id![class!(AVAssetReader), assetReaderWithAsset: asset, error: &mut error];
        let Some(reader) = reader else {
            return Err(format!("{}: {}", path.display(), describe(error)));
        };
        let output: Retained<AnyObject> = msg_send_id![
            class!(AVAssetReaderTrackOutput),
            assetReaderTrackOutputWithTrack: track,
            outputSettings: settings
        ];
        let can_add: bool = msg_send![&reader, canAddOutput: &*output];
        if !can_add {
            return Err(format!(
                "{}: кодек не поддерживается системой",
                path.display()
            ));
        }
        let _: () = msg_send![&reader, addOutput: &*output];
        let started: bool = msg_send![&reader, startReading];
        if !started {
            let error: Option<Retained<NSError>> = msg_send_id![&reader, error];
            let message = error.map_or_else(
                || "чтение не запущено".to_owned(),
                |error| error.localizedDescription().to_string(),
            );
            return Err(format!("{}: {message}", path.display()));
        }
        Ok((reader, output))
    }
}

fn next_sample(reader: &AnyObject, output: &AnyObject) -> Result<Option<OwnedSample>, String> {
    unsafe {
        let sample: SampleBuffer = msg_send![output, copyNextSampleBuffer];
        if !sample.is_null() {
            return Ok(Some(OwnedSample(sample)));
        }
        let status: isize = msg_send![reader, status];
        if status == READER_STATUS_FAILED {
            let error: Option<Retained<NSError>> = msg_send_id![reader, error];
            return Err(error.map_or_else(
                || "ошибка декодирования".to_owned(),
                |error| format!("ошибка декодирования: {}", error.localizedDescription()),
            ));
        }
        Ok(None)
    }
}

fn describe(error: *mut NSError) -> String {
    // SAFETY: AVFoundation записывает autoreleased NSError или оставляет null.
    unsafe { error.as_ref() }.map_or_else(
        || "AVAssetReader не создан".to_owned(),
        |error| error.localizedDescription().to_string(),
    )
}

/// Копирует BGRA-кадр sample; `None` — sample без изображения.
unsafe fn copy_frame(sample: SampleBuffer) -> Option<Result<VideoFrame, String>> {
    unsafe {
        let image = CMSampleBufferGetImageBuffer(sample);
        if image.is_null() {
            return None;
        }
        let time = CMSampleBufferGetPresentationTimeStamp(sample)
            .seconds()
            .max(0.0);
        if CVPixelBufferLockBaseAddress(image, LOCK_READ_ONLY) != 0 {
            return Some(Err("не удалось прочитать кадр видео".to_owned()));
        }
        let width = CVPixelBufferGetWidth(image);
        let height = CVPixelBufferGetHeight(image);
        let pitch = CVPixelBufferGetBytesPerRow(image);
        let base = CVPixelBufferGetBaseAddress(image).cast::<u8>();
        let result = if base.is_null() || width == 0 || height == 0 || pitch < width * 4 {
            Err("некорректный кадр видео".to_owned())
        } else {
            // SAFETY: буфер заблокирован и содержит `height` строк по `pitch` байт.
            let bytes = std::slice::from_raw_parts(base, pitch * height);
            Ok(VideoFrame {
                time: Duration::from_secs_f64(time),
                width: width as u32,
                height: height as u32,
                rgba: bgra_to_rgba(bytes, width, height, pitch),
            })
        };
        CVPixelBufferUnlockBaseAddress(image, LOCK_READ_ONLY);
        Some(result)
    }
}

/// Переводит кадр BGRA с шагом `pitch` в плотный RGBA8 с альфой 255.
fn bgra_to_rgba(bytes: &[u8], width: usize, height: usize, pitch: usize) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in bytes.chunks(pitch).take(height) {
        for pixel in row[..width * 4].as_chunks::<4>().0 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_rows_become_opaque_rgba() {
        let bytes = [1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0, 9, 9, 9, 9];
        assert_eq!(bgra_to_rgba(&bytes, 1, 2, 8), [3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn missing_file_reports_the_path() {
        let error = match VideoReader::open(Path::new("/rve-missing/splash.mp4")) {
            Err(error) => error,
            Ok(_) => panic!("несуществующий файл открылся"),
        };
        assert!(error.contains("rve-missing"), "{error}");
        assert!(decode_video_audio(Path::new("/rve-missing/splash.mp4")).is_err());
    }

    /// Файл без дорожек проходит через классы AVFoundation и даёт ошибку, а не панику.
    #[test]
    fn file_without_tracks_is_an_error() {
        let path = std::env::temp_dir().join(format!("rve-not-video-{}.mp4", std::process::id()));
        std::fs::write(&path, b"not a video").unwrap();
        let opened = VideoReader::open(&path).map(|_| ());
        let audio = decode_video_audio(&path).map(|audio| audio.is_some());
        let _ = std::fs::remove_file(&path);
        assert!(opened.is_err());
        assert!(!matches!(audio, Ok(true)));
    }
}
