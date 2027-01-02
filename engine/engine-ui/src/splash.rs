//! Показ сплешскринов перед стартовой сценой: общий для игрока и Play в редакторе.
//!
//! [`SplashPlayback`] не рисует сам: он ведёт [`SplashSequence`], декодирует картинки и видео и
//! на каждый кадр отдаёт [`SplashFrame`] — цвет фона, углы элемента, прозрачность и пиксели.
//! Текстуры создаёт вызывающий: игрок — в renderer, редактор — в egui.
//!
//! Видео читается системным декодером (`engine-platform`) в своём потоке. Системе нужен путь,
//! а ресурс может лежать в `.rvepak`, поэтому байты видео записываются во временный файл,
//! который удаляется вместе с элементом. Звук видео декодируется целиком в отдельном потоке и
//! играется через `engine_audio::pcm`. Элемент, который не удалось загрузить, пропускается с
//! предупреждением в журнале: ошибка сплешскрина не мешает запуску игры.

use engine_platform::{TempFile, VideoFrame, VideoOptions, VideoStream, decode_video_audio};
use engine_project::{SplashItem, SplashMedia, SplashSequence, SplashSettings};
use flume::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

/// Изображение элемента: RGBA8 с предумноженной альфой, строки сверху вниз.
#[derive(Clone, Debug, PartialEq)]
pub struct SplashImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Пиксели текущего элемента.
#[derive(Clone, Copy, Debug)]
pub enum SplashPixels<'a> {
    /// Картинка элемента `index`; она не меняется, текстуру достаточно создать один раз.
    Image(&'a SplashImage),
    /// Кадр видео; `generation` растёт при каждом новом кадре.
    Video {
        width: u32,
        height: u32,
        rgba: &'a [u8],
        generation: u64,
    },
}

/// Что показать в текущем кадре.
#[derive(Clone, Copy, Debug)]
pub struct SplashFrame<'a> {
    /// Индекс элемента в `[[splash.items]]`.
    pub index: usize,
    /// Фон элемента RGB `0..=1`.
    pub background: [f32; 3],
    /// Углы элемента в пикселях окна по часовой стрелке от левого верхнего.
    pub quad: [[f32; 2]; 4],
    pub alpha: f32,
    /// `None` — пиксели ещё не готовы (видео открывается), виден только фон.
    pub pixels: Option<SplashPixels<'a>>,
}

enum Media {
    Image(SplashImage),
    Video(Box<VideoSlot>),
    /// Загрузка не удалась: элемент пропускается.
    Failed,
}

/// Последовательность сплешскринов с загруженными картинками и открытыми видео.
pub struct SplashPlayback {
    items: Vec<SplashItem>,
    media: Vec<Media>,
    sequence: SplashSequence,
}

impl SplashPlayback {
    /// Загружает элементы через `read` (virtual path → байты). Картинки декодируются сразу,
    /// видео записываются во временные файлы и открываются, когда до них доходит очередь.
    pub fn new(
        settings: &SplashSettings,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Self {
        let items = if settings.is_active() {
            settings.items.clone()
        } else {
            Vec::new()
        };
        let media = items
            .iter()
            .map(|item| match load(item, &mut read) {
                Ok(media) => media,
                Err(error) => {
                    log::warn!("сплешскрин {:?} пропущен: {error}", item.path);
                    Media::Failed
                }
            })
            .collect();
        let mut playback = Self {
            items,
            media,
            sequence: SplashSequence::new(settings),
        };
        playback.prepare_current();
        playback
    }

    pub fn is_finished(&self) -> bool {
        self.sequence.is_finished()
    }

    /// Нажатие игрока: пропуск по режиму `[splash] skip`.
    pub fn skip(&mut self) {
        let before = self.sequence.current();
        if self.sequence.skip() {
            self.leave(before);
        }
    }

    /// Продвигает время на `dt`. Видео стоит на месте, пока не пришёл его первый кадр.
    pub fn update(&mut self, dt: Duration) {
        loop {
            let Some(index) = self.sequence.current() else {
                return;
            };
            let total = match &mut self.media[index] {
                Media::Failed => {
                    self.sequence.advance(f32::INFINITY, 0.0);
                    self.leave(Some(index));
                    continue;
                }
                Media::Image(_) => self.items[index].total_seconds(None),
                Media::Video(video) => {
                    if let Err(error) = video.poll(self.sequence.elapsed()) {
                        log::warn!("видео сплешскрина {:?}: {error}", self.items[index].path);
                        self.media[index] = Media::Failed;
                        continue;
                    }
                    let Some(duration) = video.ready_duration() else {
                        return;
                    };
                    duration
                }
            };
            if self.sequence.advance(dt.as_secs_f32(), total) {
                self.leave(Some(index));
            } else if let Media::Video(video) = &mut self.media[index] {
                let elapsed = self.sequence.elapsed();
                video.start_audio(elapsed);
                if let Err(error) = video.poll(elapsed) {
                    log::warn!("видео сплешскрина {:?}: {error}", self.items[index].path);
                    self.media[index] = Media::Failed;
                }
            }
            return;
        }
    }

    /// Кадр для окна размера `screen` в физических пикселях; `None` — показ закончен.
    pub fn frame(&self, screen: [f32; 2]) -> Option<SplashFrame<'_>> {
        let index = self.sequence.current()?;
        let item = &self.items[index];
        let (pixels, size, total) = match &self.media[index] {
            Media::Image(image) => (
                Some(SplashPixels::Image(image)),
                [image.width, image.height],
                item.total_seconds(None),
            ),
            Media::Video(video) => match (video.frame(), video.ready_duration()) {
                (Some((frame, generation)), Some(total)) => (
                    Some(SplashPixels::Video {
                        width: frame.width,
                        height: frame.height,
                        rgba: &frame.rgba,
                        generation,
                    }),
                    [frame.width, frame.height],
                    total,
                ),
                _ => (None, [1, 1], 0.0),
            },
            Media::Failed => (None, [1, 1], 0.0),
        };
        let visual = item.visual(self.sequence.elapsed(), total);
        Some(SplashFrame {
            index,
            background: item.background,
            quad: item.quad(size, screen, visual),
            alpha: visual.alpha,
            pixels,
        })
    }

    /// Освобождает элемент, с которого ушёл показ, и готовит следующий.
    fn leave(&mut self, previous: Option<usize>) {
        if let Some(previous) = previous
            && previous < self.media.len()
            && matches!(self.media[previous], Media::Video(_))
        {
            self.media[previous] = Media::Failed;
        }
        if self.sequence.is_finished() {
            for media in &mut self.media {
                if matches!(media, Media::Video(_)) {
                    *media = Media::Failed;
                }
            }
        }
        self.prepare_current();
    }

    /// Открывает видео текущего и следующего элементов, чтобы следующее успело подготовиться.
    fn prepare_current(&mut self) {
        let Some(index) = self.sequence.current() else {
            return;
        };
        for index in index..(index + 2).min(self.media.len()) {
            if let Media::Video(video) = &mut self.media[index]
                && let Err(error) = video.open()
            {
                log::warn!("видео сплешскрина {:?}: {error}", self.items[index].path);
                self.media[index] = Media::Failed;
            }
        }
    }
}

fn load(
    item: &SplashItem,
    read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Media, String> {
    let bytes = read(&item.path)?;
    match item.media() {
        Some(SplashMedia::Image) => {
            let texture = engine_assets::decode_png(&bytes)?;
            Ok(Media::Image(SplashImage {
                width: texture.width,
                height: texture.height,
                rgba: premultiply(texture.rgba),
            }))
        }
        Some(SplashMedia::Video) => Ok(Media::Video(Box::new(VideoSlot::new(item, &bytes)?))),
        None => Err("неизвестный вид файла".to_owned()),
    }
}

fn premultiply(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
    rgba
}

/// Видео одного элемента: временный файл, поток декодера и звук.
struct VideoSlot {
    /// Потоки декодера держат свои копии: файл удаляется после закрытия последнего из них.
    file: Arc<TempFile>,
    mute: bool,
    stream: Option<VideoStream>,
    audio_rx: Option<Receiver<Result<Option<engine_platform::VideoAudio>, String>>>,
    audio: Option<engine_platform::VideoAudio>,
    playback: Option<engine_audio::pcm::PcmPlayback>,
    audio_started: bool,
}

impl VideoSlot {
    fn new(item: &SplashItem, bytes: &[u8]) -> Result<Self, String> {
        let file = TempFile::create(&item.path)?;
        file.append(bytes)?;
        Ok(Self {
            file: Arc::new(file),
            mute: item.mute,
            stream: None,
            audio_rx: None,
            audio: None,
            playback: None,
            audio_started: false,
        })
    }

    fn open(&mut self) -> Result<(), String> {
        if self.stream.is_some() {
            return Ok(());
        }
        self.stream = Some(VideoStream::open(
            "rve-splash-video",
            Arc::clone(&self.file),
            VideoOptions::default(),
        )?);
        if !self.mute {
            let (audio_tx, audio_rx) = flume::bounded(1);
            let file = Arc::clone(&self.file);
            std::thread::Builder::new()
                .name("rve-splash-audio".to_owned())
                .spawn(move || {
                    let _ = audio_tx.send(decode_video_audio(file.path()));
                })
                .map_err(|error| format!("поток звука: {error}"))?;
            self.audio_rx = Some(audio_rx);
        }
        Ok(())
    }

    /// Текущий кадр и его номер.
    fn frame(&self) -> Option<(&VideoFrame, u64)> {
        let stream = self.stream.as_ref()?;
        Some((stream.frame()?, stream.generation()))
    }

    /// Длительность, когда пришёл первый кадр; до этого время элемента не идёт.
    fn ready_duration(&self) -> Option<f32> {
        let stream = self.stream.as_ref()?;
        stream
            .frame()
            .and(stream.duration())
            .map(|duration| duration.as_secs_f32())
    }

    /// Забирает кадры, время которых наступило к `elapsed`, и готовый звук.
    fn poll(&mut self, elapsed: f32) -> Result<(), String> {
        let Some(stream) = &mut self.stream else {
            return Ok(());
        };
        stream.poll(Duration::from_secs_f32(elapsed))?;
        if let Some(audio_rx) = &self.audio_rx {
            match audio_rx.try_recv() {
                Ok(Ok(audio)) => {
                    self.audio = audio;
                    self.audio_rx = None;
                }
                Ok(Err(error)) => {
                    log::warn!("звук сплешскрина не декодирован: {error}");
                    self.audio_rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.audio_rx = None,
            }
        }
        Ok(())
    }

    /// Запускает звук с текущего момента видео, как только он декодирован.
    fn start_audio(&mut self, elapsed: f32) {
        if self.audio_started {
            return;
        }
        let Some(audio) = self.audio.take() else {
            return;
        };
        self.audio_started = true;
        match engine_audio::pcm::play_pcm(
            Arc::from(audio.samples),
            audio.sample_rate,
            audio.channels,
            elapsed,
        ) {
            Ok(playback) => self.playback = Some(playback),
            Err(error) => log::warn!("звук сплешскрина не запущен: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::SplashSkip;

    fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(rgba)
            .unwrap();
        bytes
    }

    fn settings(paths: &[&str]) -> SplashSettings {
        SplashSettings {
            enabled: true,
            skip: SplashSkip::One,
            items: paths.iter().map(|path| SplashItem::new(*path)).collect(),
            ..SplashSettings::default()
        }
    }

    #[test]
    fn images_play_in_order_with_premultiplied_pixels() {
        let image = png(1, 1, &[255, 0, 0, 128]);
        let mut playback =
            SplashPlayback::new(&settings(&["a.png", "b.png"]), |_| Ok(image.clone()));
        let frame = playback.frame([100.0, 100.0]).unwrap();
        assert_eq!(frame.index, 0);
        assert_eq!(frame.alpha, 0.0);
        let Some(SplashPixels::Image(pixels)) = frame.pixels else {
            panic!("ожидалась картинка");
        };
        assert_eq!(pixels.rgba, [128, 0, 0, 128]);

        playback.update(Duration::from_secs(1));
        assert_eq!(playback.frame([100.0, 100.0]).unwrap().alpha, 1.0);
        playback.update(Duration::from_secs(3));
        assert_eq!(playback.frame([100.0, 100.0]).unwrap().index, 1);
        playback.skip();
        assert!(playback.is_finished());
        assert!(playback.frame([100.0, 100.0]).is_none());
    }

    #[test]
    fn unreadable_items_are_skipped_without_blocking_the_game() {
        let image = png(1, 1, &[0, 0, 0, 255]);
        let mut playback = SplashPlayback::new(&settings(&["missing.png", "ok.png"]), |path| {
            if path == "ok.png" {
                Ok(image.clone())
            } else {
                Err("нет файла".to_owned())
            }
        });
        playback.update(Duration::ZERO);
        assert_eq!(playback.frame([10.0, 10.0]).unwrap().index, 1);
    }

    #[test]
    fn inactive_settings_finish_immediately() {
        let mut disabled = settings(&["a.png"]);
        disabled.enabled = false;
        let playback = SplashPlayback::new(&disabled, |_| unreachable!());
        assert!(playback.is_finished());
    }

    #[test]
    fn broken_video_is_skipped() {
        let mut playback =
            SplashPlayback::new(&settings(&["clip.mp4"]), |_| Ok(b"not a video".to_vec()));
        // Декодер отвечает из своего потока: состояние проверяется до его ответа.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !playback.is_finished() && std::time::Instant::now() < deadline {
            playback.update(Duration::from_millis(10));
            std::thread::yield_now();
        }
        assert!(playback.is_finished());
    }
}
