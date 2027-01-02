//! Воспроизведение видео проекторов: фоновое чтение файла, поток декодера и новые кадры в рендер.
//!
//! [`VideoPlayer`] работает на потоке рендера и не блокирует его. Каждый проектор играет
//! независимо, даже если файл у них общий.

use engine_files::VirtualPath;
use engine_platform::{TempFile, VideoFrame, VideoOptions, VideoStream};
use engine_render::Renderer;
use engine_resources::{ResourceError, ResourceHandle, ResourceRequest};
use engine_scene::{LocalLightState, ObjectHandle, ProjectorSourceKind, World};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Видео, которые читаются или декодируются одновременно.
pub const MAX_VIDEOS: usize = 4;
/// Наибольшая сторона кадра; совпадает со стороной слоя проекторов в рендере.
const MAX_FRAME_SIZE: u32 = 1024;
const READ_BYTES: u64 = 4 * 1024 * 1024;
/// Наибольший шаг видео за кадр. Свёрнутое окно не рисует, а время игры идёт: без предела декодер
/// после возврата перебирал бы весь пропущенный отрезок.
const MAX_STEP: Duration = Duration::from_secs(1);
/// Сколько всего ждать потоки при уничтожении плеера.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// Видео активного проектора в кадре.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoRequest {
    pub key: u64,
    pub path: VirtualPath,
    pub playing: bool,
    pub looped: bool,
    /// Показать только первый кадр и сразу освободить декодер.
    pub still: bool,
}

/// Ключ видео проектора. Поколение хендла не даёт новому объекту продолжить чужое видео.
pub fn video_key(object: ObjectHandle) -> u64 {
    (u64::from(object.generation()) << 32) | object.index() as u64
}

/// Видео источников кадра `lights`.
pub fn video_requests(lights: &[LocalLightState], world: &World) -> Vec<VideoRequest> {
    lights
        .iter()
        .filter_map(|light| {
            let LocalLightState::Spot {
                projector: Some(state),
                ..
            } = light
            else {
                return None;
            };
            if state.source != ProjectorSourceKind::Video {
                return None;
            }
            let projector = world.object(state.object)?.projector.as_ref()?;
            Some(VideoRequest {
                key: video_key(state.object),
                path: projector.video.clone()?,
                playing: projector.playing,
                looped: projector.looped,
                still: false,
            })
        })
        .collect()
}

/// Файлы проекта. Методы вызываются из фонового потока и могут блокировать его. После `cancelled`
/// долгое ожидание прекращается с любой ошибкой.
pub trait VideoFiles: Send + Sync {
    fn size(&self, path: &VirtualPath, cancelled: &AtomicBool) -> Result<u64, String>;
    /// Читает `range` внутри размера файла.
    fn read(
        &self,
        path: &VirtualPath,
        range: Range<u64>,
        cancelled: &AtomicBool,
    ) -> Result<Vec<u8>, String>;
}

/// Очередь ресурсов бывает полна при загрузке сцены: поток чтения ждёт место в ней.
fn wait<T>(
    cancelled: &AtomicBool,
    request: impl Fn() -> Result<ResourceRequest<T>, ResourceError>,
) -> Result<T, String> {
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err("чтение отменено".to_owned());
        }
        match request().and_then(|request| request.wait()) {
            Err(ResourceError::QueueFull) => std::thread::sleep(Duration::from_millis(10)),
            result => return result.map_err(|error| error.to_string()),
        }
    }
}

impl VideoFiles for ResourceHandle {
    fn size(&self, path: &VirtualPath, cancelled: &AtomicBool) -> Result<u64, String> {
        wait(cancelled, || self.stat(path)).map(|stat| stat.size)
    }

    fn read(
        &self,
        path: &VirtualPath,
        range: Range<u64>,
        cancelled: &AtomicBool,
    ) -> Result<Vec<u8>, String> {
        wait(cancelled, || self.read_range(path, range.clone()))
    }
}

/// Получатель кадров.
pub trait VideoOutput {
    fn show(&mut self, key: u64, frame: VideoFrame);
    /// Луч `key` гаснет до следующего [`Self::show`].
    fn forget(&mut self, key: u64);
}

impl VideoOutput for Renderer {
    fn show(&mut self, key: u64, frame: VideoFrame) {
        if let Err(error) = self.set_projector_video(key, frame.width, frame.height, frame.rgba) {
            log::error!("кадр видео проектора не принят: {error}");
        }
    }

    fn forget(&mut self, key: u64) {
        self.remove_projector_video(key);
    }
}

type OpenStream = Box<dyn Fn(Arc<TempFile>) -> Result<VideoStream, String> + Send>;

struct Clip {
    path: VirtualPath,
    state: State,
    limit_reported: bool,
}

enum State {
    /// Ждёт свободного декодера.
    Waiting,
    Reading(Reading),
    Playing {
        stream: VideoStream,
        position: Duration,
    },
    /// Ролик без повтора закончился или нужен был один кадр: в рендере остался последний.
    Finished,
    Failed,
}

impl State {
    fn is_busy(&self) -> bool {
        matches!(self, Self::Reading(_) | Self::Playing { .. })
    }
}

struct Reading {
    cancelled: Arc<AtomicBool>,
    file: Receiver<Result<TempFile, String>>,
    thread: JoinHandle<()>,
}

/// Видео всех проекторов одного рендера. Drop останавливает потоки и недолго ждёт их, чтобы
/// временные файлы удалились до выхода из процесса.
pub struct VideoPlayer {
    files: Arc<dyn VideoFiles>,
    open: OpenStream,
    clips: HashMap<u64, Clip>,
    /// Остановленные потоки, которые ещё держат декодер или временный файл.
    closing: Vec<JoinHandle<()>>,
    time: Option<f64>,
}

impl VideoPlayer {
    pub fn new(files: Arc<dyn VideoFiles>) -> Self {
        let options = VideoOptions {
            max_size: Some(MAX_FRAME_SIZE),
            ..VideoOptions::default()
        };
        Self::with_opener(
            files,
            Box::new(move |file| VideoStream::open("rve-projector-video", file, options)),
        )
    }

    fn with_opener(files: Arc<dyn VideoFiles>, open: OpenStream) -> Self {
        Self {
            files,
            open,
            clips: HashMap::new(),
            closing: Vec::new(),
            time: None,
        }
    }

    /// Вызывается раз в кадр рендера со всеми видео кадра. Ключ, которого нет в `requests`,
    /// останавливается и забывается. Позиция идёт за приростом `time` в секундах, пока видео
    /// играет. Возвращает предупреждения для журнала, каждое один раз.
    #[must_use]
    pub fn update(
        &mut self,
        requests: &[VideoRequest],
        time: f64,
        output: &mut impl VideoOutput,
    ) -> Vec<String> {
        let step = (time - self.time.replace(time).unwrap_or(time)).max(0.0);
        let step = Duration::from_secs_f64(step.min(MAX_STEP.as_secs_f64()));
        let mut warnings = Vec::new();
        let gone = |key: &u64| !requests.iter().any(|request| request.key == *key);
        for (key, clip) in self.clips.extract_if(|key, _| gone(key)) {
            stop(clip.state, &mut self.closing);
            output.forget(key);
        }
        for request in requests {
            let clip = self.clips.entry(request.key).or_insert_with(|| Clip {
                path: request.path.clone(),
                state: State::Waiting,
                limit_reported: false,
            });
            let restarted =
                matches!(clip.state, State::Finished) && request.looped && !request.still;
            if request.still && clip.path != request.path {
                // В мире редактора удаление объекта сдвигает хендлы: прежний кадр может быть чужим.
                output.forget(request.key);
            }
            if clip.path != request.path || restarted {
                // Прежний кадр остаётся в рендере, пока не готов новый.
                let state = std::mem::replace(&mut clip.state, State::Waiting);
                stop(state, &mut self.closing);
                clip.path = request.path.clone();
            }
            let state = std::mem::replace(&mut clip.state, State::Failed);
            clip.state = advance(state, request, step, &self.open, &mut self.closing, output)
                .unwrap_or_else(|error| {
                    output.forget(request.key);
                    warnings.push(format!("видео проектора /{}: {error}", request.path));
                    State::Failed
                });
        }
        self.closing.retain(|thread| !thread.is_finished());
        for request in requests {
            let busy = self.clips.values().filter(|c| c.state.is_busy()).count();
            let Some(clip) = self.clips.get_mut(&request.key) else {
                continue;
            };
            if !matches!(clip.state, State::Waiting) {
                continue;
            }
            if busy + self.closing.len() < MAX_VIDEOS {
                clip.state = match read(&self.files, &request.path) {
                    Ok(reading) => State::Reading(reading),
                    Err(error) => {
                        output.forget(request.key);
                        warnings.push(format!("видео проектора /{}: {error}", request.path));
                        State::Failed
                    }
                };
            } else if busy >= MAX_VIDEOS && !request.still {
                // Место может не освободиться: прежний кадр заменённого видео не остаётся навсегда.
                output.forget(request.key);
                if !clip.limit_reported {
                    clip.limit_reported = true;
                    warnings.push(format!(
                        "видео проектора /{}: уже идут {MAX_VIDEOS} видео, источник ждёт свободного места",
                        request.path
                    ));
                }
            }
        }
        warnings
    }

    /// Перечитывает видео, путь которых подходит под `changed`, с начала. Прежний кадр остаётся до
    /// первого нового, если для него есть место.
    pub fn reload(&mut self, changed: impl Fn(&VirtualPath) -> bool) {
        for clip in self.clips.values_mut().filter(|clip| changed(&clip.path)) {
            stop(
                std::mem::replace(&mut clip.state, State::Waiting),
                &mut self.closing,
            );
        }
    }

    /// Первый кадр какого-то видео ещё готовится. Ожидание места, занятого идущими видео, не
    /// считается: оно может не кончиться.
    pub fn is_loading(&self) -> bool {
        let busy = self.clips.values().filter(|c| c.state.is_busy()).count();
        self.clips.values().any(|clip| match &clip.state {
            State::Waiting => busy < MAX_VIDEOS,
            State::Reading(_) => true,
            State::Playing { stream, .. } => stream.generation() == 0,
            State::Finished | State::Failed => false,
        })
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        for (_, clip) in self.clips.drain() {
            stop(clip.state, &mut self.closing);
        }
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        while self.closing.iter().any(|thread| !thread.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn stop(state: State, closing: &mut Vec<JoinHandle<()>>) {
    match state {
        State::Reading(reading) => {
            reading.cancelled.store(true, Ordering::Relaxed);
            closing.push(reading.thread);
        }
        State::Playing { stream, .. } => closing.push(stream.close()),
        State::Waiting | State::Finished | State::Failed => {}
    }
}

fn advance(
    state: State,
    request: &VideoRequest,
    step: Duration,
    open: &OpenStream,
    closing: &mut Vec<JoinHandle<()>>,
    output: &mut impl VideoOutput,
) -> Result<State, String> {
    match state {
        State::Reading(reading) => {
            let file = match reading.file.try_recv() {
                Ok(file) => file,
                Err(TryRecvError::Empty) => return Ok(State::Reading(reading)),
                Err(TryRecvError::Disconnected) => {
                    Err("поток чтения аварийно завершился".to_owned())
                }
            };
            closing.push(reading.thread);
            Ok(State::Playing {
                stream: open(Arc::new(file?))?,
                position: Duration::ZERO,
            })
        }
        State::Playing {
            mut stream,
            mut position,
        } => {
            // Время, за которое открывался файл, не пропускает начало ролика.
            if request.playing && stream.generation() > 0 {
                position += step;
            }
            stream.set_looped(request.looped);
            if let Err(error) = stream.poll(position) {
                closing.push(stream.close());
                return Err(error);
            }
            if let Some(frame) = stream.take_frame() {
                output.show(request.key, frame);
                if request.still {
                    closing.push(stream.close());
                    return Ok(State::Finished);
                }
            }
            if stream.is_finished() {
                closing.push(stream.close());
                return Ok(State::Finished);
            }
            Ok(State::Playing { stream, position })
        }
        state => Ok(state),
    }
}

/// Запускает чтение `path` во временный файл.
fn read(files: &Arc<dyn VideoFiles>, path: &VirtualPath) -> Result<Reading, String> {
    let (sender, file) = sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let thread = std::thread::Builder::new()
        .name("rve-projector-read".to_owned())
        .spawn({
            let (files, path, cancelled) =
                (Arc::clone(files), path.clone(), Arc::clone(&cancelled));
            move || {
                if let Some(file) = copy_to_temp(&*files, &path, &cancelled).transpose() {
                    // Ошибка отправки — видео уже не нужно: файл удаляется здесь.
                    let _ = sender.send(file);
                }
            }
        })
        .map_err(|error| format!("поток чтения: {error}"))?;
    Ok(Reading {
        cancelled,
        file,
        thread,
    })
}

/// `None` — чтение отменено.
fn copy_to_temp(
    files: &dyn VideoFiles,
    path: &VirtualPath,
    cancelled: &AtomicBool,
) -> Result<Option<TempFile>, String> {
    let size = files.size(path, cancelled)?;
    let file = TempFile::create(path.as_str())?;
    let mut offset = 0;
    while offset < size {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let end = size.min(offset + READ_BYTES);
        file.append(&files.read(path, offset..end, cancelled)?)?;
        offset = end;
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests;
