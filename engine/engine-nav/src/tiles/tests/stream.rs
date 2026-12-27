use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::task::{Poll, Waker};

use super::*;
use crate::tiles::search::{Search, SearchError};

/// Источник, который отдаёт плитки только после разрешения и умеет отказывать.
#[derive(Default)]
struct Controlled {
    bytes: Vec<u8>,
    /// Первые байты плиток: заголовок и индекс читаются без задержек.
    tiles: Vec<u64>,
    state: Mutex<Control>,
}

#[derive(Default)]
struct Control {
    open: bool,
    /// Плитки, чтение которых стоит и при открытом источнике.
    held: HashSet<u64>,
    /// Опросы стоящих чтений.
    held_polls: usize,
    wakers: Vec<Waker>,
    reads: HashMap<u64, usize>,
    /// Сколько ближайших чтений плитки завершатся указанной ошибкой.
    errors: HashMap<u64, (usize, Option<NavReadError>)>,
}

impl Controlled {
    fn new(bytes: Vec<u8>, open: bool) -> Arc<Self> {
        let file = NavFile::read(&mut Cursor::new(&bytes)).unwrap();
        Arc::new(Self {
            tiles: file
                .index
                .tiles
                .iter()
                .map(|tile| tile.nav.offset)
                .collect(),
            bytes,
            state: Mutex::new(Control {
                open,
                ..Control::default()
            }),
        })
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap();
        state.open = true;
        state.held.clear();
        for waker in state.wakers.drain(..) {
            waker.wake();
        }
    }

    fn hold(&self, tile: usize) {
        self.state.lock().unwrap().held.insert(self.tiles[tile]);
    }

    fn fail(&self, tile: usize, count: usize, error: Option<NavReadError>) {
        let mut state = self.state.lock().unwrap();
        state.errors.insert(self.tiles[tile], (count, error));
    }

    fn reads(&self, tile: usize) -> usize {
        let state = self.state.lock().unwrap();
        state.reads.get(&self.tiles[tile]).copied().unwrap_or(0)
    }
}

/// Мост между `Arc<Controlled>` и future без времени жизни.
struct Reader(Arc<Controlled>);

impl NavReader for Reader {
    fn read(&self, range: std::ops::Range<u64>) -> NavRead {
        let source = self.0.clone();
        let is_tile = source.tiles.contains(&range.start);
        Box::pin(std::future::poll_fn(move |context| {
            let mut state = source.state.lock().unwrap();
            if is_tile && (!state.open || state.held.contains(&range.start)) {
                state.held_polls += 1;
                state.wakers.push(context.waker().clone());
                return Poll::Pending;
            }
            *state.reads.entry(range.start).or_default() += 1;
            let mut bytes = source.bytes[range.start as usize..range.end as usize].to_vec();
            if let Some((count, error)) = state.errors.get_mut(&range.start)
                && *count > 0
            {
                *count -= 1;
                match error {
                    Some(error) => return Poll::Ready(Err(error.clone())),
                    None => bytes[0] ^= 1,
                }
            }
            Poll::Ready(Ok(bytes))
        }))
    }
}

const STREAM: NavMapOptions = NavMapOptions {
    cache_bytes: 64 << 20,
    preload: false,
};

fn open_controlled(source: &Arc<Controlled>, options: NavMapOptions) -> NavMap {
    open(Arc::new(Reader(source.clone())), options)
}

/// Полоса из пяти плиток от -2 до 2 с простенками.
fn strip() -> Vec<u8> {
    Scene::default()
        .floor([-120.0, 120.0], [2.0, 12.0], 0.0)
        .block([-30.0, -0.5, 1.0], [-29.0, 3.0, 9.0])
        .block([40.0, -0.5, 5.0], [41.0, 3.0, 13.0])
        .bake(config())
        .unwrap()
}

const FROM: DVec3 = DVec3::new(-115.0, 0.0, 6.0);
const TO: DVec3 = DVec3::new(115.0, 0.0, 6.0);

#[test]
fn a_delayed_read_never_blocks_the_caller_and_is_shared() {
    let source = Controlled::new(strip(), false);
    let map = open_controlled(&source, STREAM);
    assert!(map.is_streaming());
    // Игровой поток продолжает кадры, пока чтение стоит.
    let started = Instant::now();
    for _ in 0..200 {
        assert_eq!(map.find_path(FROM, TO), Err(NavQueryError::Unavailable));
        assert_eq!(
            map.find_path(FROM, TO - DVec3::X),
            Err(NavQueryError::Unavailable)
        );
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(map.stats().pending, 2);
    source.release();
    let path = ask(&map, FROM, TO).unwrap();
    ask(&map, FROM, TO - DVec3::X).unwrap();
    assert_eq!(path.status, PathStatus::Found);
    assert!(path.points.len() > 2);
    for tile in 0..source.tiles.len() {
        assert_eq!(source.reads(tile), 1, "tile {tile}");
    }
    // Готовый ответ отдаётся без нового поиска.
    let expansions = map.stats().expansions;
    assert_eq!(map.find_path(FROM, TO).unwrap(), path);
    assert_eq!(map.stats().expansions, expansions);
    assert_eq!(map.stats().pending, 0);
}

#[test]
fn eviction_keeps_the_search_progress_and_the_budget() {
    let bytes = strip();
    let run = |cache_bytes| {
        let source = Controlled::new(bytes.clone(), true);
        let map = open_controlled(
            &source,
            NavMapOptions {
                cache_bytes,
                preload: false,
            },
        );
        (ask(&map, FROM, TO).unwrap(), map.stats())
    };
    let (path, all) = run(64 << 20);
    // Кеш вмещает две-три плитки из пяти.
    let limit = all.cached_bytes / 2;
    let (evicted, small) = run(limit);
    assert_eq!(evicted, path);
    assert_eq!(small.expansions, all.expansions);
    assert!(small.peak_cached_bytes <= limit, "{small:?}");
    assert!((1..=3).contains(&small.cached_tiles), "{small:?}");
    assert!(small.reads > all.reads);
}

#[test]
fn read_errors_are_retried_a_bounded_number_of_times() {
    let failed = || Some(NavReadError::Failed("disk error".to_owned()));
    // Две ошибки и занятость источника переживаются, порча данных — тоже ошибка чтения.
    let source = Controlled::new(strip(), true);
    source.fail(1, 2, failed());
    source.fail(2, 20, Some(NavReadError::Busy));
    source.fail(3, 1, None);
    let map = open_controlled(&source, STREAM);
    assert_eq!(ask(&map, FROM, TO).unwrap().status, PathStatus::Found);
    assert_eq!(source.reads(1), 3);
    assert_eq!(source.reads(2), 21);
    assert_eq!(source.reads(3), 2);

    // Постоянная ошибка не выдаётся за недостижимость и не мешает остальным плиткам.
    let source = Controlled::new(strip(), true);
    source.fail(2, usize::MAX, failed());
    let map = open_controlled(&source, STREAM);
    let started = Instant::now();
    while source.reads(2) < 3 || map.stats().pending > 0 {
        assert_eq!(map.find_path(FROM, TO), Err(NavQueryError::Unavailable));
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..20 {
        assert_eq!(map.find_path(FROM, TO), Err(NavQueryError::Unavailable));
    }
    assert_eq!(source.reads(2), 3);
    let near = ask(&map, FROM, FROM + DVec3::X * 20.0).unwrap();
    assert_eq!(near.status, PathStatus::Found);
}

#[test]
fn abandoned_requests_do_not_starve_a_repeated_one() {
    let source = Controlled::new(strip(), false);
    let map = open_controlled(&source, STREAM);
    // Агент движется и каждый кадр спрашивает из новой точки, другой повторяет свой запрос.
    for step in 0..300 {
        let from = FROM + DVec3::X * f64::from(step) * 0.05;
        assert_eq!(map.find_path(from, TO), Err(NavQueryError::Unavailable));
        assert_eq!(map.find_path(FROM, -TO + TO * 1.5), {
            Err(NavQueryError::Unavailable)
        });
        assert!(map.stats().pending <= 64 + 4 + 1, "{:?}", map.stats());
    }
    source.release();
    ask(&map, FROM, -TO + TO * 1.5).unwrap();
}

#[test]
fn searches_waiting_for_one_tile_do_not_block_the_others() {
    let last = |source: &Controlled| source.tiles.len() - 1;
    let near = |step: usize| FROM + DVec3::X * (1.0 + step as f64 * 0.1);
    // Чтение стоит бессрочно или источник всё время занят.
    for busy in [false, true] {
        let source = Controlled::new(strip(), true);
        if busy {
            source.fail(0, usize::MAX, Some(NavReadError::Busy));
        } else {
            source.hold(0);
        }
        let map = open_controlled(&source, STREAM);
        // Втрое больше запросов к первой плитке, чем поисков ведётся одновременно.
        // Повторный вызов ставит их впереди: последний запрос не обгонит их до начала работы.
        for step in (0..12).flat_map(|step| [step, step]) {
            let answer = map.find_path(FROM, near(step));
            assert_eq!(answer, Err(NavQueryError::Unavailable));
        }
        // Последней плитки ещё нет в памяти: ответ может дать только фоновый поток.
        let to = TO - DVec3::X * 8.0;
        assert_eq!(map.find_path(TO, to), Err(NavQueryError::Unavailable));
        assert_eq!(ask(&map, TO, to).unwrap().status, PathStatus::Found);
        assert_eq!(source.reads(last(&source)), 1);
        assert_eq!(map.stats().pending, 12);
        if busy {
            source.fail(0, 0, None);
        } else {
            assert_eq!(source.reads(0), 0);
            // Поток спит, пока ждать больше нечего.
            std::thread::sleep(Duration::from_millis(20));
            let polls = source.state.lock().unwrap().held_polls;
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(source.state.lock().unwrap().held_polls, polls);
            source.release();
        }
        for step in 0..12 {
            let path = ask(&map, FROM, near(step)).unwrap();
            assert_eq!(path.status, PathStatus::Found);
        }
        assert_eq!(map.stats().pending, 0);
    }
}

#[test]
fn a_dropped_map_releases_searches_moved_aside() {
    let source = Controlled::new(strip(), true);
    source.hold(0);
    let map = open_controlled(&source, STREAM);
    for step in (0..12).flat_map(|step| [step, step]) {
        let to = FROM + DVec3::X * (1.0 + f64::from(step) * 0.1);
        assert_eq!(map.find_path(FROM, to), Err(NavQueryError::Unavailable));
    }
    ask(&map, TO, TO - DVec3::X * 8.0).unwrap();
    let shared = Arc::downgrade(map.shared());
    drop(map);
    assert!(shared.upgrade().is_none());
    assert_eq!(Arc::strong_count(&source), 1);
}

#[test]
fn searches_moved_aside_keep_their_progress_with_a_small_cache() {
    let bytes = strip();
    let run = |cache_bytes| {
        let source = Controlled::new(bytes.clone(), false);
        let map = open_controlled(
            &source,
            NavMapOptions {
                cache_bytes,
                preload: false,
            },
        );
        let ends = |step: usize| {
            let shift = DVec3::X * step as f64;
            if step.is_multiple_of(2) {
                (FROM + shift, TO)
            } else {
                (TO - shift, FROM)
            }
        };
        for step in 0..24 {
            let (from, to) = ends(step);
            assert_eq!(map.find_path(from, to), Err(NavQueryError::Unavailable));
        }
        source.release();
        let paths: Vec<_> = (0..24)
            .map(|step| ask(&map, ends(step).0, ends(step).1).unwrap())
            .collect();
        (paths, map.stats())
    };
    let (paths, all) = run(64 << 20);
    let limit = all.cached_bytes / 2;
    let (small_paths, small) = run(limit);
    assert_eq!(small_paths, paths);
    assert_eq!(small.expansions, all.expansions);
    assert!(small.peak_cached_bytes <= limit, "{small:?}");
}

#[test]
fn a_dropped_map_ends_its_reads_and_a_reopened_one_reads_new_data() {
    let source = Controlled::new(strip(), false);
    let old = open_controlled(&source, STREAM);
    assert_eq!(old.find_path(FROM, TO), Err(NavQueryError::Unavailable));
    let started = Instant::now();
    drop(old);
    assert!(started.elapsed() < Duration::from_secs(2));
    // Тот же путь, но после замены файла дорога короче и упирается в разрыв.
    let replaced = Scene::default()
        .floor([-120.0, 50.0], [2.0, 12.0], 0.0)
        .bake(config())
        .unwrap();
    let new = open_controlled(&Controlled::new(replaced, true), STREAM);
    source.release();
    let path = ask(&new, FROM, TO).unwrap();
    assert_eq!(path.status, PathStatus::Partial);
    let end = path.points[path.points.len() - 1];
    assert!((end.x - 49.8).abs() < 1.0e-3, "{end}");
}

#[test]
fn a_replaced_file_is_not_mixed_with_the_open_index() {
    // Индекс прежний, плитки уже от другой сетки: хеши не совпадают.
    let mut bytes = strip();
    let end = NavFile::read(&mut Cursor::new(&bytes)).unwrap().index.tiles[2]
        .nav
        .range();
    let source = Controlled::new(bytes.clone(), true);
    bytes[end.start as usize..end.end as usize].fill(0);
    let mixed = Arc::new(Controlled {
        bytes,
        tiles: source.tiles.clone(),
        state: Mutex::new(Control {
            open: true,
            ..Control::default()
        }),
    });
    let map = open_controlled(&mixed, STREAM);
    let started = Instant::now();
    while mixed.reads(2) < 3 {
        assert_eq!(map.find_path(FROM, TO), Err(NavQueryError::Unavailable));
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(map.find_path(FROM, TO), Err(NavQueryError::Unavailable));
}

#[test]
fn search_and_point_limits_are_errors() {
    let source = Controlled::new(strip(), true);
    let map = open_controlled(&source, STREAM);
    ask(&map, FROM, TO).unwrap();
    // Все плитки уже в кеше: поиск не ждёт чтения.
    let limited = |budget| {
        let mut search =
            std::pin::pin!(Search::new(map.shared().clone(), budget).find_path(FROM, TO));
        let mut context = std::task::Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(answer) = search.as_mut().poll(&mut context) {
                return answer;
            }
        }
    };
    assert_eq!(
        limited(3).unwrap_err(),
        SearchError::Path(PathError::SearchLimit)
    );
    assert!(limited(65_536).is_ok());

    // Змейка из 140 простенков даёт больше 256 углов.
    let mut scene = Scene::default().floor([0.0, 560.0], [0.0, 10.0], 0.0);
    for index in 0..139 {
        let x = 4.0 * f64::from(index) + 3.0;
        let z = if index % 2 == 0 {
            [-1.0, 7.0]
        } else {
            [3.0, 11.0]
        };
        scene = scene.block([x, -0.5, z[0]], [x + 1.0, 3.0, z[1]]);
    }
    let source = Controlled::new(scene.bake(config()).unwrap(), true);
    for options in [STREAM, NavMapOptions::default()] {
        let map = open_controlled(&source, options);
        let from = DVec3::new(1.0, 0.0, 5.0);
        assert_eq!(
            ask(&map, from, DVec3::new(558.0, 0.0, 5.0)),
            Err(NavQueryError::Path(PathError::TooManyPoints))
        );
        assert!(ask(&map, from, DVec3::new(100.0, 0.0, 5.0)).is_ok());
    }
}

#[test]
fn a_dropped_map_releases_searches_that_never_finished() {
    let source = Controlled::new(strip(), false);
    let map = open_controlled(&source, STREAM);
    // Больше, чем выполняется одновременно: часть поисков остаётся в очереди.
    for step in 0..40 {
        let to = TO - DVec3::X * f64::from(step);
        assert_eq!(map.find_path(FROM, to), Err(NavQueryError::Unavailable));
    }
    assert_eq!(map.stats().pending, 40);
    let shared = Arc::downgrade(map.shared());
    drop(map);
    assert!(shared.upgrade().is_none());
    // Читатель и его данные тоже освобождены.
    assert_eq!(Arc::strong_count(&source), 1);
}

#[test]
fn identical_requests_from_many_threads_run_once() {
    const THREADS: usize = 8;
    let source = Controlled::new(strip(), false);
    let map = open_controlled(&source, STREAM);
    let barrier = std::sync::Barrier::new(THREADS);
    // Ключей больше очереди: старые записи вытесняются одновременно с новыми.
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                for step in 0..400 {
                    barrier.wait();
                    let to = TO - DVec3::X * f64::from(step) * 0.1;
                    assert_eq!(map.find_path(FROM, to), Err(NavQueryError::Unavailable));
                }
            });
        }
    });
    let pending = map.stats().pending;
    assert!(pending <= 64 + 4, "{pending}");
    source.release();
    let started = Instant::now();
    while map.stats().pending > 0 {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }

    // Один и тот же ключ со всех потоков ищется один раз.
    let single = {
        let map = open_controlled(&source, STREAM);
        ask(&map, FROM, TO).unwrap();
        map.stats().expansions
    };
    for _ in 0..20 {
        let map = open_controlled(&source, STREAM);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    barrier.wait();
                    ask(&map, FROM, TO).unwrap();
                });
            }
        });
        assert_eq!(map.stats().expansions, single);
        assert_eq!(map.stats().pending, 0);
    }
}

#[test]
fn the_nearest_point_of_a_streamed_mesh_is_found_in_the_background() {
    let source = Controlled::new(strip(), true);
    let map = open_controlled(&source, STREAM);
    ask(&map, FROM, TO).unwrap();
    // Плитки уже в кеше: обычный короткий путь отвечает сразу, а перебор всех компонент — нет.
    let near = map.find_path(FROM, FROM + DVec3::X * 3.0).unwrap();
    assert_eq!(near.status, PathStatus::Found);
    let outside = FROM - DVec3::Z * 30.0;
    assert_eq!(
        map.find_path(FROM, outside),
        Err(NavQueryError::Unavailable)
    );
    assert_eq!(
        ask(&map, FROM, outside).unwrap().status,
        PathStatus::Partial
    );
}

#[test]
fn a_visible_goal_costs_one_shared_budget() {
    // Полигон в одну клетку: прямой коридор длиной 70 000 полигонов проходит 274 плитки.
    let config = NavConfig {
        edge_max_len: 0.2,
        ..config()
    };
    let bytes = Scene::default()
        .floor([0.0, 14_000.0], [2.0, 2.6], 0.0)
        .bake(config)
        .unwrap();
    let map = open_controlled(&Controlled::new(bytes, true), STREAM);
    let from = DVec3::new(1.0, 0.0, 2.3);
    assert_eq!(
        ask(&map, from, from.with_x(13_990.0)),
        Err(NavQueryError::Path(PathError::SearchLimit))
    );
    assert_eq!(map.stats().expansions, 65_536);
    let path = ask(&map, from, from.with_x(12_000.0)).unwrap();
    assert_eq!(path.points.len(), 2);
}
