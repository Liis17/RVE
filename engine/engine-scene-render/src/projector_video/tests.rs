use super::*;
use engine_platform::FrameSource;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};

/// Ролик из двух кадров: 0 и 100 мс, длительность 200 мс.
const CLIP: &[u8] = b"a";
const TIMEOUT: Duration = Duration::from_secs(10);

/// Временные файлы, открытые декодером, по порядку.
type Opened = Arc<Mutex<Vec<PathBuf>>>;

struct FakeSource {
    name: u8,
    times: VecDeque<u64>,
}

impl FrameSource for FakeSource {
    fn duration(&self) -> Duration {
        Duration::from_millis(200)
    }

    fn next_frame(&mut self) -> Result<Option<VideoFrame>, String> {
        Ok(self.times.pop_front().map(|time| VideoFrame {
            time: Duration::from_millis(time),
            width: 1,
            height: 1,
            rgba: vec![self.name, time as u8, 0, 255],
        }))
    }
}

fn decode(path: &Path) -> Result<FakeSource, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    match bytes.first() {
        Some(b'!') | None => Err("кодек не поддерживается".to_owned()),
        Some(&name) => Ok(FakeSource {
            name,
            times: [0, 100].into(),
        }),
    }
}

#[derive(Default)]
struct FakeFiles {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// Чтение сообщает сюда начало куска и ждёт разрешения.
    gate: Option<(Sender<u64>, Mutex<Receiver<()>>)>,
}

impl VideoFiles for FakeFiles {
    fn size(&self, path: &VirtualPath, _: &AtomicBool) -> Result<u64, String> {
        let files = self.files.lock().unwrap();
        files
            .get(path.as_str())
            .map(|bytes| bytes.len() as u64)
            .ok_or_else(|| "файл не найден".to_owned())
    }

    fn read(
        &self,
        path: &VirtualPath,
        range: Range<u64>,
        _: &AtomicBool,
    ) -> Result<Vec<u8>, String> {
        assert!(range.end - range.start <= READ_BYTES);
        if let Some((started, gate)) = &self.gate {
            started.send(range.start).unwrap();
            let _ = gate.lock().unwrap().recv();
        }
        Ok(
            self.files.lock().unwrap()[path.as_str()][range.start as usize..range.end as usize]
                .to_vec(),
        )
    }
}

/// Что видно на экране: имя ролика и время кадра, либо темнота.
#[derive(Default)]
struct Screen {
    shown: HashMap<u64, (u8, u8)>,
    history: Vec<(u64, u8)>,
}

impl VideoOutput for Screen {
    fn show(&mut self, key: u64, frame: VideoFrame) {
        self.shown.insert(key, (frame.rgba[0], frame.rgba[1]));
        self.history.push((key, frame.rgba[1]));
    }

    fn forget(&mut self, key: u64) {
        self.shown.remove(&key);
    }
}

struct Rig {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    player: VideoPlayer,
    opened: Opened,
    screen: Screen,
    warnings: Vec<String>,
}

impl Rig {
    fn new() -> Self {
        let files = [("a.mp4", CLIP), ("b.mp4", b"b"), ("bad.mp4", b"!")];
        Self::with_files(FakeFiles {
            files: shared(files.map(|(path, bytes)| (path.to_owned(), bytes.to_vec()))),
            gate: None,
        })
    }

    fn with_files(files: FakeFiles) -> Self {
        let opened = Opened::default();
        let contents = Arc::clone(&files.files);
        let log = Arc::clone(&opened);
        let open = move |file: Arc<TempFile>| {
            log.lock().unwrap().push(file.path().to_owned());
            VideoStream::open_with("test-video", file, VideoOptions::default(), decode)
        };
        Self {
            files: contents,
            player: VideoPlayer::with_opener(Arc::new(files), Box::new(open)),
            opened,
            screen: Screen::default(),
            warnings: Vec::new(),
        }
    }

    fn update(&mut self, requests: &[VideoRequest], time: f64) {
        let warnings = self.player.update(requests, time, &mut self.screen);
        self.warnings.extend(warnings);
    }

    /// Повторяет кадр с тем же временем, пока не выполнится `done`.
    fn until(&mut self, requests: &[VideoRequest], time: f64, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(self) {
            assert!(Instant::now() < deadline, "событие не наступило");
            self.update(requests, time);
            std::thread::yield_now();
        }
    }

    fn until_shown(&mut self, requests: &[VideoRequest], time: f64, key: u64, frame: (u8, u8)) {
        self.until(requests, time, |rig| {
            rig.screen.shown.get(&key) == Some(&frame)
        });
    }

    fn busy(&self) -> HashSet<u64> {
        let clips = self.player.clips.iter();
        clips
            .filter(|(_, clip)| clip.state.is_busy())
            .map(|(key, _)| *key)
            .collect()
    }

    /// Ждёт завершения остановленных потоков и проверяет, что файлов не осталось.
    fn assert_closed(&mut self, requests: &[VideoRequest], time: f64) {
        self.until(requests, time, |rig| rig.player.closing.is_empty());
        let playing = self.busy().len();
        let files = self.opened.lock().unwrap();
        let alive = files.iter().filter(|path| path.exists()).count();
        assert_eq!(alive, playing);
    }
}

fn shared<const N: usize>(files: [(String, Vec<u8>); N]) -> Arc<Mutex<HashMap<String, Vec<u8>>>> {
    Arc::new(Mutex::new(files.into()))
}

fn video(key: u64, path: &str) -> VideoRequest {
    VideoRequest {
        key,
        path: VirtualPath::parse(path).unwrap(),
        playing: true,
        looped: true,
        still: false,
    }
}

fn still(key: u64, path: &str) -> VideoRequest {
    VideoRequest {
        still: true,
        ..video(key, path)
    }
}

#[test]
fn projectors_with_one_file_play_independently() {
    let mut rig = Rig::new();
    let first = [video(1, "a.mp4")];
    rig.until_shown(&first, 5.0, 1, (b'a', 0));
    // Второй начинает сначала, хотя файл тот же и первый уже ушёл вперёд.
    let mut both = [video(1, "a.mp4"), video(2, "a.mp4")];
    rig.until_shown(&both, 5.15, 1, (b'a', 100));
    rig.until_shown(&both, 5.15, 2, (b'a', 0));
    assert_eq!(rig.opened.lock().unwrap().len(), 2);
    both[0].playing = false;
    rig.until_shown(&both, 5.25, 2, (b'a', 100));
    assert_eq!(rig.screen.shown[&1], (b'a', 100));
    assert!(rig.warnings.is_empty());
}

#[test]
fn time_moves_only_while_playing_and_the_game_runs() {
    let mut rig = Rig::new();
    let mut request = [video(1, "a.mp4")];
    request[0].playing = false;
    // Первый кадр виден и у остановленного видео, время до него не считается.
    rig.until_shown(&request, 0.0, 1, (b'a', 0));
    rig.update(&request, 0.9);
    request[0].playing = true;
    rig.update(&request, 0.9);
    rig.update(&request, 0.95);
    // Пауза игры: время симуляции стоит.
    for _ in 0..100 {
        rig.update(&request, 0.95);
    }
    // Время назад не отматывает видео.
    rig.update(&request, 0.0);
    rig.update(&request, 0.04);
    assert_eq!(rig.screen.history, [(1, 0)]);
    rig.until_shown(&request, 0.06, 1, (b'a', 100));
}

#[test]
fn a_long_gap_advances_the_video_by_at_most_one_second() {
    let mut rig = Rig::new();
    let request = [video(1, "a.mp4")];
    rig.until_shown(&request, 0.0, 1, (b'a', 0));
    rig.update(&request, 3600.0);
    let State::Playing { position, .. } = &rig.player.clips[&1].state else {
        panic!("видео остановлено");
    };
    assert_eq!(*position, MAX_STEP);
}

#[test]
fn looped_video_starts_over_and_a_single_pass_keeps_the_last_frame_without_a_decoder() {
    let mut rig = Rig::new();
    let mut request = [video(1, "a.mp4")];
    rig.until_shown(&request, 0.0, 1, (b'a', 0));
    for (time, frame) in [(0.1, 100), (0.2, 0), (0.3, 100), (0.4, 0)] {
        rig.until_shown(&request, time + 0.001, 1, (b'a', frame));
    }
    request[0].looped = false;
    rig.until(&request, 0.9, |rig| rig.busy().is_empty());
    assert_eq!(rig.screen.shown[&1], (b'a', 100));
    rig.assert_closed(&request, 0.9);
    // Включённый снова повтор начинает ролик сначала.
    request[0].looped = true;
    rig.until_shown(&request, 0.9, 1, (b'a', 0));
    assert!(rig.warnings.is_empty());
}

#[test]
fn only_four_videos_run_and_a_freed_place_goes_to_the_next() {
    let mut rig = Rig::new();
    let mut requests: Vec<_> = (1..=6).map(|key| video(key, "a.mp4")).collect();
    rig.until(&requests, 0.0, |rig| rig.screen.shown.len() == MAX_VIDEOS);
    for _ in 0..100 {
        rig.update(&requests, 0.0);
    }
    assert_eq!(rig.busy(), HashSet::from([1, 2, 3, 4]));
    assert_eq!(rig.warnings.len(), 2, "{:?}", rig.warnings);

    requests.remove(1);
    rig.until_shown(&requests, 0.0, 5, (b'a', 0));
    assert!(!rig.screen.shown.contains_key(&2));
    // Закончившийся ролик тоже освобождает место, но остаётся на экране.
    requests[0].looped = false;
    rig.until_shown(&requests, 0.3, 6, (b'a', 0));
    assert!(rig.screen.shown.contains_key(&1));
    assert_eq!(rig.busy(), HashSet::from([3, 4, 5, 6]));
    assert_eq!(rig.warnings.len(), 2, "{:?}", rig.warnings);
}

#[test]
fn stills_show_only_the_first_frame_and_free_the_decoder_for_the_next() {
    let mut rig = Rig::new();
    // Больше лимита: каждому видео декодер нужен ненадолго.
    let mut requests: Vec<_> = (1..=6).map(|key| still(key, "a.mp4")).collect();
    rig.update(&requests, 0.0);
    assert!(rig.player.is_loading());
    rig.until(&requests, 0.0, |rig| !rig.player.is_loading());
    assert_eq!(rig.screen.shown.len(), 6);
    assert!(rig.busy().is_empty());
    for step in 1..100 {
        rig.update(&requests, f64::from(step));
        assert!(!rig.player.is_loading());
    }
    assert_eq!(rig.screen.history.len(), 6);
    assert!(rig.screen.shown.values().all(|frame| *frame == (b'a', 0)));
    assert_eq!(rig.opened.lock().unwrap().len(), 6);
    assert!(rig.warnings.is_empty());
    rig.assert_closed(&requests, 100.0);

    // Чужой кадр не остаётся, когда ключ достаётся другому видео.
    requests[0].path = VirtualPath::parse("b.mp4").unwrap();
    rig.update(&requests, 100.0);
    assert!(!rig.screen.shown.contains_key(&1));
    rig.until_shown(&requests, 100.0, 1, (b'b', 0));
}

#[test]
fn only_the_first_frame_counts_as_loading() {
    let mut rig = Rig::new();
    let requests: Vec<_> = (1..=5).map(|key| video(key, "a.mp4")).collect();
    assert!(!rig.player.is_loading());
    rig.update(&requests, 0.0);
    assert!(rig.player.is_loading());
    rig.until(&requests, 0.0, |rig| rig.screen.shown.len() == MAX_VIDEOS);
    // Пятое ждёт места сколько угодно, остановленная игра из-за него не перерисовывается.
    assert!(!rig.player.is_loading());
    let bad = [video(1, "bad.mp4")];
    rig.until(&bad, 0.0, |rig| !rig.warnings.is_empty());
    assert!(!rig.player.is_loading());
}

#[test]
fn reload_reads_the_changed_file_again_and_recovers_a_broken_one() {
    let mut rig = Rig::new();
    for make in [video, still] {
        let requests = [make(1, "a.mp4"), make(2, "b.mp4")];
        rig.files
            .lock()
            .unwrap()
            .insert("a.mp4".to_owned(), b"a".to_vec());
        rig.until(&requests, 0.0, |rig| rig.screen.shown.len() == 2);
        let opened = rig.opened.lock().unwrap().len();
        let replace = |rig: &mut Rig, bytes: &[u8]| {
            rig.files
                .lock()
                .unwrap()
                .insert("a.mp4".to_owned(), bytes.to_vec());
            rig.player.reload(|path| path.as_str() == "a.mp4");
            assert!(rig.player.is_loading());
        };
        replace(&mut rig, b"c");
        rig.update(&requests, 0.0);
        assert_eq!(rig.screen.shown[&1], (b'a', 0), "прежний кадр ждёт нового");
        rig.until_shown(&requests, 0.0, 1, (b'c', 0));
        replace(&mut rig, b"!");
        rig.until(&requests, 0.0, |rig| !rig.warnings.is_empty());
        assert!(!rig.screen.shown.contains_key(&1));
        replace(&mut rig, b"d");
        rig.until_shown(&requests, 0.0, 1, (b'd', 0));
        assert_eq!(std::mem::take(&mut rig.warnings).len(), 1);
        // Второй файл не менялся: он не открывается заново.
        assert_eq!(rig.opened.lock().unwrap().len(), opened + 3);
        rig.update(&[], 0.0);
        rig.assert_closed(&[], 0.0);
    }
}

#[test]
fn a_finished_video_changed_without_a_free_place_goes_dark() {
    let mut rig = Rig::new();
    let mut requests = vec![video(1, "b.mp4")];
    requests[0].looped = false;
    rig.until_shown(&requests, 0.0, 1, (b'b', 0));
    rig.until(&requests, 1.0, |rig| rig.busy().is_empty());
    requests.extend((2..=5).map(|key| video(key, "a.mp4")));
    rig.until(&requests, 1.0, |rig| rig.screen.shown.len() == 5);
    assert!(rig.warnings.is_empty());

    rig.player.reload(|path| path.as_str() == "b.mp4");
    for _ in 0..100 {
        rig.update(&requests, 1.0);
    }
    assert!(!rig.screen.shown.contains_key(&1));
    assert_eq!(rig.warnings.len(), 1, "{:?}", rig.warnings);
    requests.pop();
    rig.until_shown(&requests, 1.0, 1, (b'b', 0));
}

#[test]
fn waiting_for_the_resource_queue_stops_after_cancellation() {
    let cancelled = AtomicBool::new(false);
    let attempts = std::cell::Cell::new(0);
    let result = wait::<u8>(&cancelled, || {
        attempts.set(attempts.get() + 1);
        cancelled.store(attempts.get() == 2, Ordering::Relaxed);
        Err(ResourceError::QueueFull)
    });
    assert!(result.is_err());
    assert_eq!(attempts.get(), 2);
}

#[test]
fn new_path_replaces_the_video_but_the_old_frame_stays_until_it_is_ready() {
    let mut rig = Rig::new();
    rig.until_shown(&[video(1, "a.mp4")], 0.0, 1, (b'a', 0));
    let next = [video(1, "b.mp4")];
    rig.update(&next, 0.0);
    assert!(rig.screen.shown.contains_key(&1));
    rig.until_shown(&next, 0.0, 1, (b'b', 0));
    rig.assert_closed(&next, 0.0);

    // Битая замена гасит луч и предупреждает один раз; исправленный путь снова светит.
    let bad = [video(1, "bad.mp4")];
    rig.until(&bad, 0.0, |rig| !rig.warnings.is_empty());
    for _ in 0..100 {
        rig.update(&bad, 0.0);
    }
    assert!(rig.screen.shown.is_empty());
    assert_eq!(rig.warnings.len(), 1);
    assert!(
        rig.warnings[0].contains("/bad.mp4") && rig.warnings[0].contains("кодек"),
        "{:?}",
        rig.warnings
    );
    rig.assert_closed(&bad, 0.0);
    rig.until_shown(&next, 0.0, 1, (b'b', 0));
}

#[test]
fn missing_file_warns_once_and_keeps_the_others_playing() {
    let mut rig = Rig::new();
    let requests = [video(1, "missing.mp4"), video(2, "a.mp4")];
    rig.until_shown(&requests, 0.0, 2, (b'a', 0));
    rig.until(&requests, 0.0, |rig| !rig.warnings.is_empty());
    rig.until_shown(&requests, 0.1, 2, (b'a', 100));
    assert_eq!(rig.warnings.len(), 1);
    assert!(rig.warnings[0].contains("/missing.mp4: файл не найден"));
    assert!(!rig.screen.shown.contains_key(&1));
}

#[test]
fn removed_objects_and_a_new_scene_close_streams_and_delete_files() {
    let mut rig = Rig::new();
    let old = [video(1, "a.mp4"), video(2, "b.mp4")];
    rig.until(&old, 0.0, |rig| rig.screen.shown.len() == 2);
    rig.update(&old[1..], 0.0);
    assert_eq!(rig.screen.shown.keys().collect::<Vec<_>>(), [&2]);
    rig.assert_closed(&old[1..], 0.0);
    // Смена сцены: прежних ключей нет, тот же путь у нового объекта начинается сначала.
    let new = [video(1 << 32 | 2, "b.mp4")];
    rig.update(&new, 0.0);
    assert!(rig.screen.shown.is_empty());
    rig.until_shown(&new, 0.0, new[0].key, (b'b', 0));
    rig.assert_closed(&new, 0.0);

    let files = rig.opened.lock().unwrap().clone();
    drop(rig);
    assert!(files.iter().all(|path| !path.exists()));
}

#[test]
fn cancelled_read_stops_after_the_current_part() {
    let (started, parts) = channel();
    let (release, gate) = channel();
    let size = 3 * READ_BYTES as usize;
    let mut rig = Rig::with_files(FakeFiles {
        files: shared([("a.mp4".to_owned(), vec![b'a'; size])]),
        gate: Some((started, Mutex::new(gate))),
    });
    rig.update(&[video(1, "a.mp4")], 0.0);
    assert_eq!(parts.recv_timeout(TIMEOUT), Ok(0));
    release.send(()).unwrap();
    assert_eq!(parts.recv_timeout(TIMEOUT), Ok(READ_BYTES));
    rig.update(&[], 0.0);
    assert!(rig.player.clips.is_empty());
    release.send(()).unwrap();
    rig.until(&[], 0.0, |rig| rig.player.closing.is_empty());
    assert!(parts.try_recv().is_err(), "третий кусок не читается");
    assert!(rig.opened.lock().unwrap().is_empty());
}

#[test]
fn cancelled_copy_removes_its_file_and_a_full_copy_keeps_every_part() {
    let size = READ_BYTES as usize + 3;
    let bytes: Vec<u8> = (0..size).map(|index| index as u8).collect();
    let files = FakeFiles {
        files: shared([("a.mp4".to_owned(), bytes.clone())]),
        gate: None,
    };
    let path = VirtualPath::parse("a.mp4").unwrap();
    let copy = |cancelled| copy_to_temp(&files, &path, &AtomicBool::new(cancelled)).unwrap();
    assert!(copy(true).is_none());
    let file = copy(false).unwrap();
    assert!(std::fs::read(file.path()).unwrap() == bytes);
}

#[test]
fn requests_cover_active_video_projectors_of_the_world() {
    let document = engine_scene::SceneDocument::parse(
        "scene.rvescene",
        r#"
        [[assets]]
        path = "a.mp4"
        [[assets]]
        path = "slide.png"
        [[objects]]
        id = "camera"
        [objects.camera]
        [[objects]]
        id = "screen"
        [objects.spot_light]
        [objects.projector]
        video = "a.mp4"
        loop = false
        [[objects]]
        id = "hidden"
        active = false
        [objects.spot_light]
        [objects.projector]
        video = "a.mp4"
        [[objects]]
        id = "slide"
        [objects.spot_light]
        [objects.projector]
        image = "slide.png"
    "#,
    )
    .unwrap();
    let mut world = World::from_document(&document).unwrap();
    let mut frame = world.build_frame().0;
    let key = video_key(world.handle("screen").unwrap());
    let expected = VideoRequest {
        looped: false,
        ..video(key, "a.mp4")
    };
    assert_eq!(video_requests(&frame.local_lights, &world), [expected]);
    // Картинка без текстуры убирается, видео остаётся: его гасит рендер.
    let images = crate::ProjectorImages::new();
    assert_eq!(
        crate::drop_dark_projectors(&mut frame, &images),
        [world.handle("slide").unwrap()]
    );
    let [
        LocalLightState::Spot {
            projector: Some(state),
            ..
        },
    ] = frame.local_lights[..]
    else {
        panic!("остался один проектор");
    };
    assert_eq!(
        crate::spot_projector(state, &images).source,
        Some(engine_render::ProjectorSource::Video(key))
    );
}
