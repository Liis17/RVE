//! Покадровое воспроизведение видео без звука: временный файл, поток декодера и очередь кадров.
//!
//! Общая часть сплешскринов и проекторов. Временем управляет вызывающий: он передаёт позицию в
//! [`VideoStream::poll`] и забирает кадр, время которого наступило.

use crate::{VideoFrame, VideoReader};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

/// Кадров видео, которые декодер держит наперёд.
const VIDEO_QUEUE: usize = 4;
/// Сколько опоздавших кадров подряд декодер пропускает, не уменьшая. Показ медленного ролика при
/// этом не замирает.
const MAX_SKIPPED: usize = 3;
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Временный файл видео: системному декодеру нужен путь, а ресурс может лежать в `.rvepak`.
/// Удаляется при drop.
#[derive(Debug)]
pub struct TempFile {
    path: PathBuf,
}

impl TempFile {
    /// Создаёт пустой файл с расширением `source`.
    pub fn create(source: &str) -> Result<Self, String> {
        let extension = source
            .rsplit_once('.')
            .map_or("mp4", |(_, extension)| extension);
        let path = std::env::temp_dir().join(format!(
            "rve-splash-{}-{}.{extension}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        File::create(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self { path })
    }

    /// Дописывает часть файла. Между вызовами файл закрыт, чтобы его мог открыть декодер.
    pub fn append(&self, bytes: &[u8]) -> Result<(), String> {
        OpenOptions::new()
            .append(true)
            .open(&self.path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|error| format!("{}: {error}", self.path.display()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Параметры [`VideoStream`].
#[derive(Clone, Copy, Debug, Default)]
pub struct VideoOptions {
    /// Повторять ролик с начала.
    pub looped: bool,
    /// Наибольшая сторона кадра: больший кадр уменьшается с сохранением пропорций.
    pub max_size: Option<u32>,
}

enum Message {
    Opened {
        duration: Duration,
    },
    Frame(VideoFrame),
    /// Конец прохода: время, с которого начинается следующий.
    End(Duration),
    Failed(String),
}

enum Pending {
    Frame(VideoFrame),
    End(Duration),
}

/// Видео, которое декодируется в своём потоке.
///
/// Drop не ждёт поток: тот завершается сам на закрытой очереди и отпускает временный файл.
/// Дождаться этого можно через [`Self::close`].
pub struct VideoStream {
    /// `None` — ролик закончился или декодер сообщил об ошибке.
    messages: Option<Receiver<Message>>,
    looped: bool,
    duration: Option<Duration>,
    current: Option<VideoFrame>,
    pending: Option<Pending>,
    generation: u64,
    /// Позиция показа в наносекундах: по ней декодер узнаёт опоздавшие кадры.
    position: Arc<AtomicU64>,
    thread: JoinHandle<()>,
}

impl VideoStream {
    /// Запускает поток декодера `thread_name` для полностью записанного `file`. Ошибка открытия
    /// файла приходит из [`Self::poll`].
    pub fn open(
        thread_name: &str,
        file: Arc<TempFile>,
        options: VideoOptions,
    ) -> Result<Self, String> {
        Self::open_with(thread_name, file, options, VideoReader::open)
    }

    /// Как [`Self::open`], но кадры даёт источник, который `open` создаёт для каждого прохода.
    pub fn open_with<S: FrameSource>(
        thread_name: &str,
        file: Arc<TempFile>,
        options: VideoOptions,
        open: impl Fn(&Path) -> Result<S, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, messages) = sync_channel(VIDEO_QUEUE);
        let position = Arc::new(AtomicU64::new(0));
        let shown = Arc::clone(&position);
        let thread = std::thread::Builder::new()
            .name(thread_name.to_owned())
            .spawn(move || {
                if let Err(error) = decode(|| open(file.path()), options.max_size, &shown, &sender)
                {
                    // Временный путь ничего не говорит пользователю: файл называет вызывающий.
                    let error = error.replace(&format!("{}: ", file.path().display()), "");
                    let _ = sender.send(Message::Failed(error));
                }
            })
            .map_err(|error| format!("поток декодера: {error}"))?;
        Ok(Self {
            messages: Some(messages),
            looped: options.looped,
            duration: None,
            current: None,
            pending: None,
            generation: 0,
            position,
            thread,
        })
    }

    /// Останавливает показ и отдаёт поток декодера: после его завершения временный файл удалён,
    /// если на него больше нет ссылок.
    pub fn close(self) -> JoinHandle<()> {
        self.thread
    }

    /// Переходит к последнему готовому кадру, время которого наступило к `position`, и
    /// возвращает `true`, если кадр сменился. Первый кадр отдаётся сразу, отставшие
    /// пропускаются. `position` не убывает и при цикле растёт дальше длительности ролика.
    ///
    /// Ошибка декодера возвращается один раз, после неё остаётся последний кадр.
    pub fn poll(&mut self, position: Duration) -> Result<bool, String> {
        let generation = self.generation;
        self.position
            .store(position.as_nanos() as u64, Ordering::Relaxed);
        while let Some(messages) = &self.messages {
            match self.pending.take() {
                Some(Pending::Frame(frame)) if self.generation == 0 || frame.time <= position => {
                    self.current = Some(frame);
                    self.generation += 1;
                }
                Some(Pending::End(time)) if time <= position => {
                    if !self.looped {
                        self.messages = None;
                    }
                }
                Some(pending) => {
                    self.pending = Some(pending);
                    break;
                }
                None => match messages.try_recv() {
                    Ok(Message::Opened { duration }) => self.duration = Some(duration),
                    Ok(Message::Frame(frame)) => self.pending = Some(Pending::Frame(frame)),
                    Ok(Message::End(time)) => self.pending = Some(Pending::End(time)),
                    Ok(Message::Failed(error)) => {
                        self.messages = None;
                        return Err(error);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.messages = None;
                        return Err("поток декодера аварийно завершился".to_owned());
                    }
                },
            }
        }
        Ok(self.generation != generation)
    }

    /// Последний наступивший кадр; `None` — первый кадр ещё не готов или кадр уже забрали. `time`
    /// при цикле отсчитывается от начала первого прохода.
    pub fn frame(&self) -> Option<&VideoFrame> {
        self.current.as_ref()
    }

    /// Забирает текущий кадр без копирования пикселей.
    pub fn take_frame(&mut self) -> Option<VideoFrame> {
        self.current.take()
    }

    /// Номер кадра: растёт при каждой смене [`Self::frame`].
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Длительность одного прохода; `None` — файл ещё открывается.
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    /// Включает или выключает цикл. Действует до [`Self::is_finished`]: закончившийся ролик
    /// нужно открыть заново.
    pub fn set_looped(&mut self, looped: bool) {
        self.looped = looped;
    }

    /// Новых кадров не будет: ролик без цикла закончился или декодер вернул ошибку.
    pub fn is_finished(&self) -> bool {
        self.messages.is_none()
    }
}

/// Источник кадров: системный декодер или подставной в тестах.
pub trait FrameSource {
    fn duration(&self) -> Duration;
    fn next_frame(&mut self) -> Result<Option<VideoFrame>, String>;
}

impl FrameSource for VideoReader {
    fn duration(&self) -> Duration {
        self.duration()
    }

    fn next_frame(&mut self) -> Result<Option<VideoFrame>, String> {
        self.next_frame()
    }
}

/// Читает ролик проход за проходом, пока открыта очередь. Нужен ли следующий проход, решает
/// `poll`: цикл могут переключить, когда декодер уже опередил показ.
fn decode<S: FrameSource>(
    open: impl Fn() -> Result<S, String>,
    max_size: Option<u32>,
    position: &AtomicU64,
    messages: &SyncSender<Message>,
) -> Result<(), String> {
    // Ошибка отправки — видео уже не нужно: поток завершается.
    let send = |frame| {
        let frame = match max_size {
            Some(max_size) => shrink(frame, max_size),
            None => frame,
        };
        messages.send(Message::Frame(frame)).is_ok()
    };
    let mut offset = Duration::ZERO;
    loop {
        let mut source = open()?;
        let duration = source.duration();
        if duration.is_zero() {
            return Err("видео с нулевой длительностью".to_owned());
        }
        if offset.is_zero() && messages.send(Message::Opened { duration }).is_err() {
            return Ok(());
        }
        let mut last = None;
        // Опоздавший кадр ждёт следующего: он не нужен, только если наступил и следующий.
        let (mut late, mut skipped) = (None, 0);
        while let Some(mut frame) = source.next_frame()? {
            last = Some(frame.time);
            frame.time += offset;
            let now = Duration::from_nanos(position.load(Ordering::Relaxed));
            if let Some(late) = late.take() {
                if frame.time <= now && skipped < MAX_SKIPPED {
                    skipped += 1;
                } else {
                    skipped = 0;
                    if !send(late) {
                        return Ok(());
                    }
                }
            }
            if frame.time < now {
                late = Some(frame);
            } else if !send(frame) {
                return Ok(());
            }
        }
        if late.is_some_and(|frame| !send(frame)) {
            return Ok(());
        }
        let last = last.ok_or_else(|| "в видео нет кадров".to_owned())?;
        // Длительность в заголовке бывает меньше времени последнего кадра.
        offset += duration.max(last);
        if messages.send(Message::End(offset)).is_err() {
            return Ok(());
        }
    }
}

/// Уменьшает кадр усреднением по площади так, чтобы большая сторона была не больше `max_size`.
fn shrink(frame: VideoFrame, max_size: u32) -> VideoFrame {
    let largest = u64::from(frame.width.max(frame.height));
    if largest <= u64::from(max_size) {
        return frame;
    }
    let scale = |size: u32| {
        let scaled = (u64::from(size) * u64::from(max_size) + largest / 2) / largest;
        scaled.max(1) as u32
    };
    let (width, height) = (scale(frame.width), scale(frame.height));
    let (source_width, source_height) = (frame.width as usize, frame.height as usize);
    // Веса столбцов одинаковы для всех строк: они считаются один раз.
    let columns: Vec<Vec<(usize, f32)>> = (0..width as usize)
        .map(|x| overlaps(x, source_width, width as usize).collect())
        .collect();
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    let mut sums = vec![0.0f32; source_width * 4];
    for y in 0..height as usize {
        sums.fill(0.0);
        for (row, weight) in overlaps(y, source_height, height as usize) {
            let row = &frame.rgba[row * source_width * 4..][..source_width * 4];
            for (sum, value) in sums.iter_mut().zip(row) {
                *sum += f32::from(*value) * weight;
            }
        }
        let pixels = sums.as_chunks::<4>().0;
        for column in &columns {
            let mut mean = [0.0f32; 4];
            for &(x, weight) in column {
                for (mean, sum) in mean.iter_mut().zip(&pixels[x]) {
                    *mean += sum * weight;
                }
            }
            rgba.extend_from_slice(&mean.map(|mean| (mean + 0.5) as u8));
        }
    }
    VideoFrame {
        time: frame.time,
        width,
        height,
        rgba,
    }
}

/// Исходные пиксели под пикселем `index` уменьшенной стороны и их веса с суммой 1.
fn overlaps(index: usize, source: usize, target: usize) -> impl Iterator<Item = (usize, f32)> {
    let (start, end) = (index * source, (index + 1) * source);
    (start / target..end.div_ceil(target)).map(move |pixel| {
        let weight = ((pixel + 1) * target).min(end) - (pixel * target).max(start);
        (pixel, weight as f32 / source as f32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Instant;

    const LOOPED: VideoOptions = VideoOptions {
        looped: true,
        max_size: None,
    };

    /// Подставной ролик: времена кадров в миллисекундах, затем `error` или конец файла.
    #[derive(Clone, Default)]
    struct Clip {
        duration: u64,
        times: Vec<u64>,
        error: Option<&'static str>,
        /// Событие об открытии каждого прохода.
        opened: Option<Sender<()>>,
    }

    struct FakeSource {
        clip: Clip,
        next: usize,
    }

    impl FrameSource for FakeSource {
        fn duration(&self) -> Duration {
            ms(self.clip.duration)
        }

        fn next_frame(&mut self) -> Result<Option<VideoFrame>, String> {
            let time = self.clip.times.get(self.next).copied();
            self.next += 1;
            match (time, self.clip.error) {
                (Some(time), _) => Ok(Some(frame(ms(time), 1, 1, vec![0; 4]))),
                (None, Some(error)) => Err(error.to_owned()),
                (None, None) => Ok(None),
            }
        }
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn frame(time: Duration, width: u32, height: u32, rgba: Vec<u8>) -> VideoFrame {
        VideoFrame {
            time,
            width,
            height,
            rgba,
        }
    }

    fn clip(duration: u64, times: &[u64]) -> Clip {
        Clip {
            duration,
            times: times.to_vec(),
            ..Clip::default()
        }
    }

    fn play(clip: Clip, options: VideoOptions) -> VideoStream {
        let file = Arc::new(TempFile::create("clip.mp4").unwrap());
        let open = move |_: &Path| {
            if let Some(opened) = &clip.opened {
                let _ = opened.send(());
            }
            Ok(FakeSource {
                clip: clip.clone(),
                next: 0,
            })
        };
        VideoStream::open_with("test-video", file, options, open).unwrap()
    }

    /// Опрашивает поток в `position`, пока не выполнится `done`.
    fn poll_until(
        stream: &mut VideoStream,
        position: Duration,
        done: impl Fn(&VideoStream) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(stream) {
            assert!(Instant::now() < deadline, "декодер не ответил");
            stream.poll(position).unwrap();
            std::thread::yield_now();
        }
    }

    fn poll_error(stream: &mut VideoStream, position: Duration) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "декодер не ответил");
            if let Err(error) = stream.poll(position) {
                return error;
            }
            std::thread::yield_now();
        }
    }

    fn shows(time: u64) -> impl Fn(&VideoStream) -> bool {
        move |stream| stream.frame().is_some_and(|frame| frame.time == ms(time))
    }

    #[test]
    fn first_frame_is_shown_at_position_zero() {
        let mut stream = play(clip(100, &[40, 80]), VideoOptions::default());
        assert!(stream.frame().is_none());
        poll_until(&mut stream, Duration::ZERO, shows(40));
        assert_eq!(stream.take_frame().unwrap().time, ms(40));
        assert_eq!(
            stream.poll(ms(79)),
            Ok(false),
            "второй кадр ещё не наступил"
        );
        assert!(stream.frame().is_none());
        poll_until(&mut stream, ms(80), shows(80));
    }

    #[test]
    fn first_frame_stays_until_the_second_is_due() {
        let mut stream = play(clip(100, &[40, 80]), VideoOptions::default());
        poll_until(&mut stream, Duration::ZERO, shows(40));
        assert_eq!(stream.duration(), Some(ms(100)));
        assert_eq!(stream.generation(), 1);
        assert_eq!(stream.poll(ms(79)), Ok(false));
        assert!(shows(40)(&stream));
    }

    #[test]
    fn decoder_skips_late_frames_but_keeps_the_last_one_and_never_stalls() {
        // Кадры первого прохода при неизменной позиции `now`.
        let sent = |now| {
            let clip = clip(100, &[0, 10, 20, 30, 40, 50, 60]);
            let open = move || {
                Ok(FakeSource {
                    clip: clip.clone(),
                    next: 0,
                })
            };
            let (sender, messages) = sync_channel(1);
            let position = AtomicU64::new(ms(now).as_nanos() as u64);
            let thread = std::thread::spawn(move || decode(open, None, &position, &sender));
            let times: Vec<_> = messages
                .iter()
                .take_while(|message| !matches!(message, Message::End(_)))
                .filter_map(|message| match message {
                    Message::Frame(frame) => Some(frame.time),
                    _ => None,
                })
                .collect();
            drop(messages);
            assert_eq!(thread.join().unwrap(), Ok(()));
            times
        };
        assert_eq!(sent(95), [ms(30), ms(60)]);
        // Кадр 20 опоздал, но следующий ещё не наступил.
        assert_eq!(sent(25), [ms(20), ms(30), ms(40), ms(50), ms(60)]);
    }

    #[test]
    fn late_frames_are_skipped_in_one_poll() {
        let (opened, passes) = channel();
        let clip = Clip {
            opened: Some(opened),
            ..clip(30, &[0, 10, 20])
        };
        let mut stream = play(clip, VideoOptions::default());
        poll_until(&mut stream, Duration::ZERO, shows(0));
        // Второй проход открыт — все кадры первого уже в очереди.
        passes.recv().unwrap();
        passes.recv().unwrap();
        assert_eq!(stream.poll(ms(25)), Ok(true));
        assert!(shows(20)(&stream));
        assert_eq!(stream.poll(ms(25)), Ok(false));
    }

    #[test]
    fn loop_continues_the_time_axis() {
        // Время последнего кадра больше длительности: ось всё равно не идёт назад.
        for (duration, period) in [(30, 30), (15, 20)] {
            let mut stream = play(clip(duration, &[0, 10, 20]), LOOPED);
            let mut last = Duration::ZERO;
            for pass in 0..3 {
                for time in [0, 10] {
                    let time = pass * period + time;
                    poll_until(&mut stream, ms(time), shows(time));
                    assert!(stream.frame().unwrap().time >= last);
                    last = stream.frame().unwrap().time;
                }
            }
            assert!(!stream.is_finished());
        }
    }

    #[test]
    fn loop_can_be_switched_until_the_clip_ends() {
        for looped in [false, true] {
            let (opened, passes) = channel();
            let clip = Clip {
                opened: Some(opened),
                ..clip(30, &[0, 10, 20])
            };
            let mut stream = play(
                clip,
                VideoOptions {
                    looped: !looped,
                    max_size: None,
                },
            );
            poll_until(&mut stream, ms(20), shows(20));
            // Декодер уже ушёл на второй проход.
            passes.recv().unwrap();
            passes.recv().unwrap();
            stream.set_looped(looped);
            if looped {
                poll_until(&mut stream, ms(30), shows(30));
            } else {
                poll_until(&mut stream, ms(1000), VideoStream::is_finished);
                assert!(shows(20)(&stream));
            }
        }
    }

    #[test]
    fn clip_without_loop_keeps_the_last_frame() {
        let mut stream = play(clip(30, &[0, 10]), VideoOptions::default());
        poll_until(&mut stream, ms(29), shows(10));
        assert_eq!(stream.poll(ms(29)), Ok(false));
        assert!(!stream.is_finished());
        poll_until(&mut stream, ms(30), VideoStream::is_finished);
        assert_eq!(stream.poll(ms(1000)), Ok(false));
        assert!(shows(10)(&stream));
    }

    #[test]
    fn clips_without_frames_or_duration_fail_once() {
        for (clip, text) in [
            (clip(30, &[]), "нет кадров"),
            (clip(0, &[0]), "нулевой длительностью"),
        ] {
            let mut stream = play(clip, LOOPED);
            let error = poll_error(&mut stream, Duration::ZERO);
            assert!(error.contains(text), "{error}");
            assert_eq!(stream.poll(ms(10)), Ok(false));
            assert!(stream.is_finished());
        }
    }

    #[test]
    fn decoder_error_is_reported_once_after_ready_frames() {
        let clip = Clip {
            error: Some("кадр повреждён"),
            ..clip(30, &[0, 10])
        };
        let mut stream = play(clip, LOOPED);
        assert_eq!(poll_error(&mut stream, ms(10)), "кадр повреждён");
        assert!(shows(10)(&stream));
        assert_eq!(stream.poll(ms(20)), Ok(false));
        assert!(stream.is_finished());
    }

    #[test]
    fn close_does_not_wait_for_the_decoder_which_then_removes_the_file() {
        struct Blocked(Sender<()>, Receiver<()>);
        impl FrameSource for Blocked {
            fn duration(&self) -> Duration {
                ms(10)
            }
            fn next_frame(&mut self) -> Result<Option<VideoFrame>, String> {
                let _ = self.0.send(());
                let _ = self.1.recv();
                Ok(Some(frame(Duration::ZERO, 1, 1, vec![0; 4])))
            }
        }
        let file = Arc::new(TempFile::create("textures/clip.mov").unwrap());
        let path = file.path().to_owned();
        assert_eq!(path.extension().unwrap(), "mov");
        file.append(b"one ").unwrap();
        file.append(b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"one two");

        let (entered, decoding) = channel();
        let (release, gate) = channel();
        let gate = std::cell::Cell::new(Some(gate));
        let open = move |_: &Path| Ok(Blocked(entered.clone(), gate.take().unwrap()));
        let stream =
            VideoStream::open_with("test-video", file, VideoOptions::default(), open).unwrap();
        decoding.recv().unwrap();
        let thread = stream.close();
        assert!(path.exists());
        drop(release);
        thread.join().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn full_queue_does_not_keep_the_decoder_after_drop() {
        struct Endless(Sender<()>);
        impl FrameSource for Endless {
            fn duration(&self) -> Duration {
                ms(10)
            }
            fn next_frame(&mut self) -> Result<Option<VideoFrame>, String> {
                let _ = self.0.send(());
                Ok(Some(frame(Duration::ZERO, 1, 1, vec![0; 4])))
            }
        }
        let file = Arc::new(TempFile::create("clip.mp4").unwrap());
        let path = file.path().to_owned();
        let (requested, requests) = channel();
        let open = move |_: &Path| Ok(Endless(requested.clone()));
        let stream = VideoStream::open_with("test-video", file, LOOPED, open).unwrap();
        // Длительность и предыдущие кадры заняли всю очередь, этот кадр в неё уже не войдёт.
        for _ in 0..VIDEO_QUEUE {
            requests.recv().unwrap();
        }
        stream.close().join().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn shrinking_keeps_proportions_and_averages_by_area() {
        let size = |width, height, max_size| {
            let rgba = vec![255; (width * height * 4) as usize];
            let frame = shrink(frame(ms(5), width, height, rgba), max_size);
            assert!(frame.rgba.iter().all(|value| *value == 255));
            assert_eq!(frame.rgba.len(), (frame.width * frame.height * 4) as usize);
            assert_eq!(frame.time, ms(5));
            (frame.width, frame.height)
        };
        assert_eq!(size(1920, 1080, 1024), (1024, 576));
        assert_eq!(size(1080, 1920, 1024), (576, 1024));
        assert_eq!(size(101, 57, 32), (32, 18));
        assert_eq!(size(300, 1, 16), (16, 1));
        assert_eq!(size(16, 9, 16), (16, 9));

        let gray = |values: &[u8]| values.iter().flat_map(|v| [*v; 4]).collect::<Vec<_>>();
        // Средний столбец делится между двумя пикселями пополам.
        let odd = shrink(frame(ms(0), 3, 1, gray(&[0, 90, 180])), 2);
        assert_eq!((odd.width, odd.height), (2, 1));
        assert_eq!(odd.rgba, gray(&[30, 150]));
        let even = shrink(
            frame(ms(0), 4, 2, gray(&[0, 10, 100, 110, 20, 30, 120, 130])),
            2,
        );
        assert_eq!(even.rgba, gray(&[15, 115]));
    }

    /// Ручная проверка на реальном файле: `RVE_TEST_VIDEO=<путь к mp4> cargo test
    /// -p engine-platform -- --ignored`. В CI не запускается: нужен файл и кодеки ОС.
    #[test]
    #[ignore]
    fn plays_a_real_file_in_a_loop() {
        let source = std::env::var("RVE_TEST_VIDEO").expect("RVE_TEST_VIDEO");
        let file = Arc::new(TempFile::create(&source).unwrap());
        for part in std::fs::read(&source).unwrap().chunks(64 * 1024) {
            file.append(part).unwrap();
        }
        let path = file.path().to_owned();
        let options = VideoOptions {
            looped: true,
            max_size: Some(1024),
        };
        let mut stream = VideoStream::open("test-video", file, options).unwrap();
        poll_until(&mut stream, Duration::ZERO, |stream| {
            stream.frame().is_some()
        });
        let duration = stream.duration().unwrap();
        let started = Instant::now();
        let mut last = Duration::ZERO;
        while last < duration * 2 {
            assert!(started.elapsed() < duration * 3, "декодер отстал от показа");
            if stream.poll(started.elapsed()).unwrap() {
                let frame = stream.frame().unwrap();
                assert!(frame.time > last);
                assert!(frame.width.max(frame.height) <= 1024);
                last = frame.time;
            }
            std::thread::sleep(ms(1));
        }
        let frame = stream.frame().unwrap();
        eprintln!(
            "{duration:?}, {}x{}, {} кадров до {last:?}",
            frame.width,
            frame.height,
            stream.generation()
        );
        stream.close().join().unwrap();
        assert!(!path.exists());
    }
}
