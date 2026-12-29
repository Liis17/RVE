//! Длинные дороги через ресурсы проекта и архива: фоновое чтение, память и точность вдали от нуля.
//!
//! Полная проверка 100 км запекает файл больше 256 МиБ и занимает около минуты, поэтому запускается
//! отдельно: `cargo test --locked -p engine-nav-scene --test long_route -- --ignored --nocapture`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use engine_files::VirtualPath;
use engine_nav::{
    NavFile, NavGraph, NavHeader, NavMap, NavMapOptions, NavPath, NavQueryError, NavRead,
    NavReadError, NavReader, PathStatus,
};
use engine_nav_scene::{NavInputs, bake, open_resource};
use engine_pak::{ArchiveWriter, WriterOptions};
use engine_resources::{
    ResourceConfig, ResourceErrorKind, ResourceHandle, ResourceSystem, SourceMode,
};
use engine_scene::{SceneDocument, World};
use glam::{DVec2, DVec3, Vec3Swizzles};

/// Считает занятую память процесса, чтобы проверка видела пик запекания и поиска.
struct Counting;

static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is forwarded to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let used = USED.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(used, Ordering::Relaxed);
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the pointer came from `alloc` above with the same layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Пик памяти сверх занятой к началу `work`.
fn peak<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let used = USED.load(Ordering::Relaxed);
    PEAK.store(used, Ordering::Relaxed);
    let result = work();
    (result, PEAK.load(Ordering::Relaxed).saturating_sub(used))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "rve-long-route-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Радиус агента по умолчанию и половина проходимой ширины 5 м.
const HALF_ROAD: f64 = 2.8;

/// Дороги с верхом на `y = 0` относительно общего родителя в секторе `[sector, 0, -sector]`.
struct Roads {
    sector: i32,
    objects: String,
    /// Осевые линии проходимых дорог без тупиков.
    lines: Vec<[DVec2; 2]>,
    length: f64,
    count: usize,
}

impl Roads {
    fn new(sector: i32) -> Self {
        Self {
            sector,
            objects: format!(
                "[navigation]\nagent_radius=0.3\n[[objects]]\nid='camera'\n[objects.camera]\n\
                 [[objects]]\nid='area'\n[objects.transform]\n\
                 position_parts={{sector=[{sector},0,{}],offset=[0,0,0]}}\n",
                -sector
            ),
            lines: Vec::new(),
            length: 0.0,
            count: 0,
        }
    }

    fn origin(&self) -> DVec3 {
        let x = f64::from(self.sector) * 1024.0;
        DVec3::new(x, 0.0, -x)
    }

    fn slab(&mut self, center: DVec2, half: DVec2, angle: f64) {
        self.count += 1;
        self.objects += &format!(
            "[[objects]]\nid='road{}'\nparent='area'\n[objects.transform]\n\
             position=[{:?},-0.5,{:?}]\nrotation=[0,{angle:?},0]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[{:?},0.5,{:?}]\n",
            self.count, center.x, center.y, half.x, half.y
        );
    }

    /// Прямые участки между соседними точками; длинные делятся на плиты по 500 м.
    fn path(&mut self, points: &[[f64; 2]]) {
        for pair in points.windows(2) {
            let (a, b) = (DVec2::from(pair[0]), DVec2::from(pair[1]));
            let delta = b - a;
            let length = delta.length();
            self.length += length;
            self.lines.push([a, b]);
            let angle = (-delta.y).atan2(delta.x).to_degrees();
            let parts = (length / 500.0).ceil();
            for part in 0..parts as usize {
                let center = a + delta * ((part as f64 + 0.5) / parts);
                let half = DVec2::new(length / parts * 0.5 + HALF_ROAD, HALF_ROAD);
                self.slab(center, half, angle);
            }
        }
    }

    /// Повороты непрерывной дороги; разорванный прямой участок поворотов не имеет.
    fn turns(&self) -> impl Iterator<Item = DVec2> {
        self.lines
            .windows(2)
            .filter(|pair| pair[0][1] == pair[1][0])
            .map(|pair| pair[0][1])
    }

    fn world(&self) -> World {
        World::from_document(&SceneDocument::parse("roads.rvescene", &self.objects).unwrap())
            .unwrap()
    }

    fn bake(&self, path: &Path) -> engine_nav::NavBakeSummary {
        let world = self.world();
        let inputs = NavInputs {
            world: &world,
            models: &[],
            terrain: &|_| None,
        };
        let mut file = BufWriter::new(File::create(path).unwrap());
        let summary = bake(inputs, &mut file, &|| false).unwrap();
        file.flush().unwrap();
        summary
    }
}

/// Участок с объездом: прямая дорога разорвана, целый путь уходит в сторону на 300 м.
fn detour(roads: &mut Roads, z: f64) {
    roads.path(&[[9000.0, z], [4506.0, z]]);
    roads.path(&[[4494.0, z], [0.0, z]]);
    roads.path(&[
        [5000.0, z],
        [5000.0, z + 300.0],
        [4000.0, z + 300.0],
        [4000.0, z],
    ]);
}

/// Непрерывная дорога: ряды по 9 км через 1 км, объезд в одном из них и диагональ в конце.
fn hundred_kilometers(sector: i32) -> (Roads, DVec3, DVec3) {
    let mut roads = Roads::new(sector);
    for row in 0..10 {
        let z = f64::from(row) * 1000.0;
        let (start, end) = if row % 2 == 0 {
            (0.0, 9000.0)
        } else {
            (9000.0, 0.0)
        };
        if row == 5 {
            detour(&mut roads, z);
        } else {
            roads.path(&[[start, z], [end, z]]);
        }
        if row < 9 {
            roads.path(&[[end, z], [end, z + 1000.0]]);
        }
    }
    roads.path(&[[0.0, 9000.0], [3000.0, 12000.0]]);
    let origin = roads.origin();
    (roads, origin, origin + DVec3::new(3000.0, 0.0, 12000.0))
}

fn pack(root: &Path, file: &Path) {
    let sink = File::create(root.join("base.rvepak")).unwrap();
    let mut archive = ArchiveWriter::new(sink, WriterOptions::default()).unwrap();
    let path = VirtualPath::parse("roads.rvenav").unwrap();
    archive
        .add_local(path, BufReader::new(File::open(file).unwrap()), None)
        .unwrap();
    archive.finish().unwrap();
}

fn resources(root: &Path, packed: bool) -> ResourceSystem {
    ResourceSystem::start(ResourceConfig {
        root: root.to_owned(),
        source_mode: if packed {
            SourceMode::Auto
        } else {
            SourceMode::Loose
        },
        ..ResourceConfig::default()
    })
    .unwrap()
}

/// Спрашивает путь каждый «кадр»; возвращает ответ, полное время и самый долгий вызов.
fn ask(map: &NavMap, from: DVec3, to: DVec3) -> (NavPath, Duration, Duration) {
    let started = Instant::now();
    let mut longest = Duration::ZERO;
    loop {
        let call = Instant::now();
        let answer = map.find_path(from, to);
        longest = longest.max(call.elapsed());
        match answer {
            Ok(path) => return (path, started.elapsed(), longest),
            Err(error) => assert_eq!(error, NavQueryError::Unavailable),
        }
        assert!(started.elapsed() < Duration::from_secs(300), "no answer");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Расстояние в плоскости от точки до ближайшей из линий.
fn distance_to(point: DVec2, lines: impl IntoIterator<Item = [DVec2; 2]>) -> f64 {
    lines
        .into_iter()
        .map(|[a, b]| {
            let along = (point - a).dot(b - a) / (b - a).length_squared();
            point.distance(a.lerp(b, along.clamp(0.0, 1.0)))
        })
        .fold(f64::INFINITY, f64::min)
}

/// Наибольшее отклонение точек пути через каждые `step` метров от линий.
fn deviation(path: &[DVec3], step: f64, lines: &[[DVec2; 2]]) -> f64 {
    path.windows(2)
        .flat_map(|pair| {
            let (a, b) = (pair[0].xz(), pair[1].xz());
            let count = (a.distance(b) / step).ceil() as usize;
            (0..=count).map(move |index| a.lerp(b, index as f64 / count as f64))
        })
        .map(|point| distance_to(point, lines.iter().copied()))
        .fold(0.0, f64::max)
}

fn lines(points: &[DVec3]) -> Vec<[DVec2; 2]> {
    points
        .windows(2)
        .map(|pair| [pair[0].xz(), pair[1].xz()])
        .collect()
}

fn length(points: &[DVec3]) -> f64 {
    points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum()
}

#[test]
fn a_large_mesh_streams_from_loose_files_and_archives_while_the_caller_keeps_running() {
    for (packed, sector) in [(false, 0), (true, 9765)] {
        let directory = TempDir::new();
        let mut roads = Roads::new(sector);
        roads.path(&[[0.0, 0.0], [5000.0, 5000.0]]);
        let file = directory.0.join("roads.rvenav");
        roads.bake(&file);
        if packed {
            pack(&directory.0, &file);
            std::fs::remove_file(&file).unwrap();
        }
        let system = resources(&directory.0, packed);
        let gate = Arc::new((Mutex::new(true), Condvar::new()));
        let started = Arc::new(AtomicBool::new(false));
        let handle = system.handle().with_job_hook({
            let (gate, started) = (gate.clone(), started.clone());
            Arc::new(move |_, _| {
                let mut open = gate.0.lock().unwrap();
                started.store(!*open, Ordering::Relaxed);
                while !*open {
                    open = gate.1.wait(open).unwrap();
                }
            })
        });
        let map = open_resource(&handle, "roads.rvenav", None).unwrap();
        assert!(map.is_streaming());
        *gate.0.lock().unwrap() = false;
        let from = roads.origin();
        let to = from + DVec3::new(5000.0, 0.0, 5000.0);
        // Чтение стоит в ресурсах, а вызывающий поток получает отказ и идёт дальше.
        let calls = Instant::now();
        for _ in 0..500 {
            assert_eq!(map.find_path(from, to), Err(NavQueryError::Unavailable));
        }
        assert!(calls.elapsed() < Duration::from_secs(2));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !started.load(Ordering::Relaxed) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        let (path, ..) = ask(&map, from, to);
        assert_eq!(path.status, PathStatus::Found);
        assert!(path.points[0].distance(from) < 1.0e-6);
        assert!(path.points[path.points.len() - 1].distance(to) < 1.0e-6);
        assert!((length(&path.points) - roads.length).abs() < 0.5);
    }
}

/// Диапазоны через ресурсы с произвольным размером кеша.
struct Ranges(ResourceHandle);

impl NavReader for Ranges {
    fn read(&self, range: std::ops::Range<u64>) -> NavRead {
        let request = self.0.read_range("roads.rvenav", range);
        Box::pin(async move {
            match request {
                Ok(request) => request.receive().await,
                Err(error) => Err(error),
            }
            .map_err(|error| match error.kind() {
                ResourceErrorKind::QueueFull => NavReadError::Busy,
                _ => NavReadError::Failed(error.to_string()),
            })
        })
    }
}

fn long_route(sector: i32, plaza: bool) {
    let directory = TempDir::new();
    let (mut roads, from, to) = hundred_kilometers(sector);
    if plaza {
        // Площадь сбоку от начала дороги: объём файла выше предела одного чтения.
        for index in 0..2 {
            let x = 1000.0 + 2000.0 * f64::from(index);
            roads.slab(DVec2::new(x, -350.0), DVec2::new(750.0, 350.0), 0.0);
        }
    }
    let file = directory.0.join("roads.rvenav");
    let clock = Instant::now();
    let (summary, bake_peak) = peak(|| roads.bake(&file));
    eprintln!(
        "sector {sector}: {:.1} km of roads, bake {:?}, peak {} MiB, {summary:?}",
        roads.length / 1000.0,
        clock.elapsed(),
        bake_peak >> 20
    );
    assert_eq!(plaza, summary.file_len > 256 << 20);
    let clock = Instant::now();
    pack(&directory.0, &file);
    std::fs::remove_file(&file).unwrap();
    let packed = std::fs::metadata(directory.0.join("base.rvepak")).unwrap();
    eprintln!(
        "  packed in {:?}, {} MiB",
        clock.elapsed(),
        packed.len() >> 20
    );

    let system = resources(&directory.0, true);
    if plaza {
        let whole = system.handle().read_all("roads.rvenav").unwrap().wait();
        assert_eq!(whole.unwrap_err().kind(), ResourceErrorKind::BudgetExceeded);
    }
    let clock = Instant::now();
    let (map, open_peak) = peak(|| open_resource(&system.handle(), "roads.rvenav", None).unwrap());
    eprintln!("  open {:?}, peak {} KiB", clock.elapsed(), open_peak >> 10);
    let ((path, cold, longest), search_peak) = peak(|| ask(&map, from, to));
    assert_eq!(path.status, PathStatus::Found);
    let stats = map.stats();
    let read = system.handle().stats();
    let (repeated, warm, _) = ask(&map, from, to);
    assert_eq!(repeated, path);
    let (back, back_time, _) = ask(&map, to, from);
    let back_expansions = map.stats().expansions - stats.expansions;
    let total = length(&path.points);
    eprintln!(
        "  {:.1} m, {} points, cold {cold:?} (longest call {longest:?}), repeated {warm:?}, \
         back {back_time:?} and {back_expansions} expansions, peak {} MiB\n  {stats:?}\n  {read:?}",
        total,
        path.points.len(),
        search_peak >> 20
    );
    // Диагональ и повороты срезаются в пределах ширины дороги, прямая через разрыв невозможна.
    assert!((100_000.0..roads.length).contains(&total), "{total}");
    assert!((length(&back.points) - total).abs() < 0.1);
    assert!(path.points[0].distance(from) < 1.0e-6);
    assert!(path.points[path.points.len() - 1].distance(to) < 1.0e-6);
    assert!(stats.peak_cached_bytes <= 64 << 20);
    // Весь путь идёт по полотну, и каждый поворот дороги обойдён рядом с ним.
    let local: Vec<_> = path.points.iter().map(|point| *point - from).collect();
    let off_road = deviation(&local, 5.0, &roads.lines);
    let route = lines(&local);
    let missed = roads
        .turns()
        .map(|turn| distance_to(turn, route.iter().copied()))
        .fold(0.0, f64::max);
    eprintln!("  off the centre line {off_road:.3} m, off the turns {missed:.3} m");
    // У самого острого поворота, 135°, внутренний угол полотна дальше всего от оси.
    let corner = HALF_ROAD / std::f64::consts::FRAC_PI_8.sin();
    assert!(off_road <= HALF_ROAD * 2.0_f64.sqrt() && missed <= corner);
    drop(map);

    // Кеш на две-три плитки: путь длиннее кеша во много раз и остаётся тем же.
    let reader: Arc<dyn NavReader> = Arc::new(Ranges(system.handle()));
    let header = NavHeader::read(&*reader).unwrap();
    // Плитки разного размера, поэтому предел в байтах подбирается по их наибольшему числу в кеше.
    let mut cache_bytes = stats.cached_bytes / stats.cached_tiles * 2;
    let (map, small, time, longest, small_peak) = loop {
        let options = NavMapOptions {
            cache_bytes,
            preload: false,
        };
        let map = NavMap::open(reader.clone(), header, options).unwrap();
        let ((small, time, longest), small_peak) = peak(|| ask(&map, from, to));
        if map.stats().peak_cached_tiles <= 3 {
            break (map, small, time, longest, small_peak);
        }
        cache_bytes = cache_bytes * 3 / 4;
    };
    let small_stats = map.stats();
    assert!((2..=3).contains(&small_stats.peak_cached_tiles));
    eprintln!(
        "  small cache of {cache_bytes} bytes: {time:?} (longest call {longest:?}), peak {} KiB\n  {small_stats:?}",
        small_peak >> 10
    );
    assert_eq!(small, path);
    assert_eq!(small_stats.expansions, stats.expansions);
    drop(map);

    // Участок с объездом целиком в памяти даёт ту же длину и те же повороты.
    let mut section = Roads::new(sector);
    detour(&mut section, 5000.0);
    let map = open_resource(&system.handle(), "roads.rvenav", None).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    let world = section.world();
    let inputs = NavInputs {
        world: &world,
        models: &[],
        terrain: &|_| None,
    };
    bake(inputs, &mut bytes, &|| false).unwrap();
    let nav = NavFile::read(&mut bytes).unwrap();
    let origin = roads.origin() + DVec3::new(4500.0, 0.0, 5000.0);
    let graph = NavGraph::new(nav.read_mesh(&mut bytes, origin).unwrap());
    for (x, end) in [(5100.0, 3900.0), (3990.0, 5010.0), (4520.0, 4480.0)] {
        let (from, to) = (
            DVec3::new(x - 4500.0, 0.0, 0.0),
            DVec3::new(end - 4500.0, 0.0, 0.0),
        );
        let whole = graph.find_path(from.as_vec3(), to.as_vec3()).unwrap();
        let (path, ..) = ask(&map, origin + from, origin + to);
        assert_eq!(whole.status, PathStatus::Found);
        assert_eq!(path.status, PathStatus::Found);
        let points: Vec<_> = whole.points.iter().map(|point| point.as_dvec3()).collect();
        let (whole, streamed) = (length(&points), length(&path.points));
        eprintln!(
            "  detour {whole:.3} m whole ({} points), {streamed:.3} m streamed ({} points)",
            points.len(),
            path.points.len()
        );
        assert!(streamed <= whole + 0.5 && streamed >= whole * 0.99);
        // Натянутая нить касается четырёх внутренних углов полотна объезда.
        let mut taut = vec![DVec2::new(from.x, 0.0)];
        let foot = if from.x.abs() > 500.0 { 502.5 } else { 497.5 };
        for [x, z] in [[foot, 2.5], [497.5, 297.5], [-497.5, 297.5], [-foot, 2.5]] {
            taut.push(DVec2::new(x, z));
        }
        taut.push(DVec2::new(to.x, 0.0));
        if from.x < to.x {
            taut[1..5].reverse();
        }
        let taut: Vec<_> = taut.windows(2).map(|pair| [pair[0], pair[1]]).collect();
        let streamed: Vec<_> = path.points.iter().map(|point| *point - origin).collect();
        for (name, points) in [("whole", &points), ("streamed", &streamed)] {
            let route = lines(points);
            let away = deviation(points, 0.5, &taut);
            let missed = taut[1..]
                .iter()
                .map(|line| distance_to(line[0], route.iter().copied()))
                .fold(0.0, f64::max);
            eprintln!("    {name}: {away:.3} m off the taut line, corners missed by {missed:.3} m");
            assert!(
                name == "whole" || away.max(missed) < 0.5,
                "{:?}",
                path.points
            );
        }
    }
}

#[test]
#[ignore = "bakes a 100 km road and a file over 256 MiB"]
fn hundred_kilometer_road_at_zero_from_a_file_over_256_mib() {
    long_route(0, true);
}

#[test]
#[ignore = "bakes a 100 km road"]
fn hundred_kilometer_road_ten_thousand_kilometers_east() {
    long_route(9765, false);
}

#[test]
#[ignore = "bakes a 100 km road"]
fn hundred_kilometer_road_ten_thousand_kilometers_west() {
    long_route(-9765, false);
}

#[path = "long_route/terrain_windows.rs"]
mod terrain_windows;
