use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec2, DVec3, Vec3};

use super::*;
use crate::{BakeError, NavConfig, NavGraph, PathError, PathStatus, Triangle};

mod format;
mod stream;

/// Сторона плитки в метрах при клетке 0.2.
fn tile_size() -> f64 {
    TILE_CELLS as f64 * f64::from(0.2_f32)
}

#[derive(Clone, Default)]
struct Scene {
    surfaces: Vec<[DVec3; 3]>,
    solids: Vec<Vec<[DVec3; 3]>>,
}

impl Scene {
    fn floor(mut self, x: [f64; 2], z: [f64; 2], y: f64) -> Self {
        self.quad([
            DVec3::new(x[0], y, z[0]),
            DVec3::new(x[1], y, z[0]),
            DVec3::new(x[1], y, z[1]),
            DVec3::new(x[0], y, z[1]),
        ]);
        self
    }

    fn quad(&mut self, [a, b, c, d]: [DVec3; 4]) {
        self.surfaces.extend([[a, c, b], [a, d, c]]);
    }

    fn block(mut self, min: [f64; 3], max: [f64; 3]) -> Self {
        let corner = |index: usize| {
            let pick = |axis: usize| {
                if index >> axis & 1 == 0 {
                    min[axis]
                } else {
                    max[axis]
                }
            };
            DVec3::new(pick(0), pick(1), pick(2))
        };
        let faces = [
            [0, 1, 3, 2],
            [4, 6, 7, 5],
            [0, 4, 5, 1],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 5, 7, 3],
        ];
        self.solids.push(
            faces
                .iter()
                .flat_map(|[a, b, c, d]| {
                    [
                        [corner(*a), corner(*b), corner(*c)],
                        [corner(*a), corner(*c), corner(*d)],
                    ]
                })
                .collect(),
        );
        self
    }

    fn moved(mut self, by: DVec3) -> Self {
        for point in self
            .surfaces
            .iter_mut()
            .chain(self.solids.iter_mut().flatten())
            .flatten()
        {
            *point += by;
        }
        self
    }

    fn bake(&self, config: NavConfig) -> Result<Vec<u8>, BakeError> {
        let mut output = Cursor::new(Vec::new());
        let source = Source {
            scene: self,
            config,
        };
        bake_tiles(&source, config, [7; 32], &mut output, &|| false)?;
        Ok(output.into_inner())
    }
}

struct Source<'a> {
    scene: &'a Scene,
    config: NavConfig,
}

impl TileSource for Source<'_> {
    fn tiles(&self) -> Vec<[i64; 2]> {
        self.scene
            .surfaces
            .iter()
            .chain(self.scene.solids.iter().flatten())
            .flat_map(|triangle| triangle_tiles(triangle, self.config, 1 << 20).unwrap())
            .collect()
    }

    fn collect(&self, min: DVec2, max: DVec2, output: &mut TileGeometry) {
        let near = |triangle: &&[DVec3; 3]| {
            let low = triangle[0].min(triangle[1]).min(triangle[2]);
            let high = triangle[0].max(triangle[1]).max(triangle[2]);
            low.x <= max.x && high.x >= min.x && low.z <= max.y && high.z >= min.y
        };
        output
            .surfaces
            .extend(self.scene.surfaces.iter().filter(near));
        for solid in &self.scene.solids {
            let part: Vec<_> = solid.iter().filter(near).copied().collect();
            if !part.is_empty() {
                output.solids.push(part);
            }
        }
    }
}

struct Memory(Arc<Vec<u8>>);

impl NavReader for Memory {
    fn read(&self, range: std::ops::Range<u64>) -> NavRead {
        let bytes = self.0.clone();
        Box::pin(std::future::ready(
            bytes
                .get(range.start as usize..range.end as usize)
                .map(<[u8]>::to_vec)
                .ok_or(NavReadError::Failed("out of range".to_owned())),
        ))
    }
}

fn open(reader: Arc<dyn NavReader>, options: NavMapOptions) -> NavMap {
    let header = NavHeader::read(&*reader).unwrap();
    NavMap::open(reader, header, options).unwrap()
}

/// Повторяет запрос, пока ответ не готов.
fn ask(map: &NavMap, from: DVec3, to: DVec3) -> Result<NavPath, NavQueryError> {
    let started = Instant::now();
    loop {
        let answer = map.find_path(from, to);
        if answer != Err(NavQueryError::Unavailable) || started.elapsed() > Duration::from_secs(20)
        {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn config() -> NavConfig {
    NavConfig {
        cell_size: 0.2,
        cell_height: 0.05,
        agent_radius: 0.0,
        ..NavConfig::default()
    }
}

/// Одна сетка во всех режимах: целиком в памяти, с подгрузкой в кеш и в кеш на две-три плитки.
struct Maps {
    maps: Vec<(&'static str, NavMap)>,
    reference: NavGraph,
    origin: DVec3,
}

impl Maps {
    fn new(scene: &Scene, config: NavConfig, origin: DVec3) -> Self {
        let bytes = Arc::new(scene.bake(config).unwrap());
        let mut input = Cursor::new(bytes.as_slice());
        let file = NavFile::read(&mut input).unwrap();
        let reference = NavGraph::new(file.read_mesh(&mut input, origin).unwrap());
        let largest = (0..file.index.tiles.len() as u32)
            .map(|tile| {
                let range = file.index.tiles[tile as usize].nav.range();
                let bytes = &bytes[range.start as usize..range.end as usize];
                format_tile(bytes, &file, tile).memory()
            })
            .max()
            .unwrap();
        let reader = || Arc::new(Memory(bytes.clone()));
        let streaming = |cache_bytes| NavMapOptions {
            cache_bytes,
            preload: false,
        };
        Self {
            maps: vec![
                ("direct", open(reader(), NavMapOptions::default())),
                ("streaming", open(reader(), streaming(64 << 20))),
                ("small cache", open(reader(), streaming(largest * 2))),
            ],
            reference,
            origin,
        }
    }

    /// Проверяет путь во всех режимах: длину против полной сетки и каждый отрезок по ней.
    fn check(&self, from: DVec3, to: DVec3, status: PathStatus) -> Vec<NavPath> {
        let local = |point: DVec3| (point - self.origin).as_vec3();
        let expected = self.reference.find_path(local(from), local(to)).unwrap();
        assert_eq!(expected.status, status, "reference");
        let expected_length: f32 = expected
            .points
            .windows(2)
            .map(|pair| pair[0].distance(pair[1]))
            .sum();
        self.maps
            .iter()
            .map(|(name, map)| {
                let path = ask(map, from, to).unwrap();
                assert_eq!(path.status, status, "{name}");
                for pair in path.points.windows(2) {
                    self.assert_on_mesh(name, local(pair[0]), local(pair[1]));
                }
                let length = length(&path);
                assert!(
                    length <= f64::from(expected_length) * 1.03 + 0.01,
                    "{name}: {length} against {expected_length}: {:?}",
                    path.points
                );
                path
            })
            .collect()
    }
}

impl Maps {
    /// Точки отрезка через каждые 5 см лежат на поверхности полной сетки.
    fn assert_on_mesh(&self, name: &str, from: Vec3, to: Vec3) {
        let steps = (from.distance(to) / 0.05).ceil().max(1.0) as usize;
        for step in 0..=steps {
            let point = from.lerp(to, step as f32 / steps as f32);
            let nearest = self.reference.nearest_point(point).unwrap().point;
            let gap = (nearest - point).with_y(0.0).length();
            assert!(gap < 2.0e-3, "{name}: {point} is {gap} off the mesh");
        }
    }
}

fn format_tile(bytes: &[u8], file: &NavFile, tile: u32) -> NavTile {
    super::format::decode_tile(bytes, &file.index, tile).unwrap()
}

fn length(path: &NavPath) -> f64 {
    path.points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum()
}

#[test]
fn open_ground_gives_two_points_across_any_number_of_seams() {
    let scene = Scene::default().floor([-150.0, 150.0], [-150.0, 150.0], 0.0);
    let maps = Maps::new(&scene, config(), DVec3::ZERO);
    let point = |x, z| DVec3::new(x, 0.0, z);
    for (from, to) in [
        (point(-140.0, -130.0), point(145.0, 120.0)),
        // Вдоль самих швов x = 0 и z = 0 и по их пересечению.
        (point(0.0, -140.0), point(0.0, 140.0)),
        (point(-140.0, 0.0), point(140.0, 0.0)),
        (
            point(-tile_size(), -tile_size()),
            point(tile_size(), tile_size()),
        ),
        (point(0.0, 0.0), point(tile_size(), 3.0)),
    ] {
        for path in maps.check(from, to, PathStatus::Found) {
            assert_eq!(path.points, [from, to]);
        }
    }
}

#[test]
fn corridor_bends_only_at_real_corners() {
    // Коридор пересекает швы x = 0, x = 51.2 и z = 0, повороты лежат внутри плиток.
    let scene = Scene::default()
        .floor([-30.0, 80.0], [-20.0, -16.0], 0.0)
        .floor([76.0, 80.0], [-20.0, 70.0], 0.0)
        .floor([10.0, 80.0], [66.0, 70.0], 0.0);
    let maps = Maps::new(&scene, config(), DVec3::ZERO);
    let paths = maps.check(
        DVec3::new(-28.0, 0.0, -18.0),
        DVec3::new(12.0, 0.0, 68.0),
        PathStatus::Found,
    );
    for path in paths {
        assert_eq!(path.points.len(), 6, "{:?}", path.points);
    }
}

#[test]
fn faces_split_differently_on_both_sides_of_a_seam() {
    // Столбики по обе стороны шва режут соседние грани на разные прямоугольники.
    let mut scene = Scene::default().floor([-20.0, 20.0], [-20.0, 20.0], 0.0);
    for index in 0..9 {
        let z = -18.0 + 4.0 * f64::from(index);
        scene = scene
            .block([-1.0, -0.5, z], [-0.4, 3.0, z + 1.0])
            .block([0.6, -0.5, z + 1.7], [1.2, 3.0, z + 2.9]);
    }
    let maps = Maps::new(&scene, config(), DVec3::ZERO);
    for (from, to) in [(-17.5, 13.0), (0.3, 0.3), (9.1, -16.0)] {
        maps.check(
            DVec3::new(-15.0, 0.0, from),
            DVec3::new(15.0, 0.0, to),
            PathStatus::Found,
        );
    }
}

#[test]
fn narrow_door_wall_and_gap_on_the_seam() {
    let ground = || Scene::default().floor([-20.0, 20.0], [-20.0, 20.0], 0.0);
    let from = DVec3::new(-10.0, 0.0, 12.0);
    let to = DVec3::new(10.0, 0.0, 12.0);
    // Стена стоит точно на шве x = 0; единственный проход — две клетки.
    let door = ground()
        .block([-0.1, -0.5, -20.5], [0.1, 3.0, -8.95])
        .block([-0.1, -0.5, -8.0], [0.1, 3.0, 20.5]);
    let maps = Maps::new(&door, config(), DVec3::ZERO);
    for path in maps.check(from, to, PathStatus::Found) {
        assert!(
            path.points
                .windows(2)
                .any(|pair| (pair[0].x <= 0.0 && pair[1].x >= 0.0)
                    && pair[0].z.min(pair[1].z) < -8.0),
            "{:?}",
            path.points
        );
    }
    let wall = ground().block([-0.1, -0.5, -20.5], [0.1, 3.0, 20.5]);
    let gap = Scene::default()
        .floor([-20.0, -0.4], [-20.0, 20.0], 0.0)
        .floor([0.4, 20.0], [-20.0, 20.0], 0.0);
    for scene in [wall, gap] {
        let maps = Maps::new(&scene, config(), DVec3::ZERO);
        for path in maps.check(from, to, PathStatus::Partial) {
            let end = path.points[path.points.len() - 1];
            assert!(end.x < 0.0 && end.x > -1.0, "{end}");
            assert!((end.z - 12.0).abs() < 1.0e-9, "{end}");
        }
    }
}

#[test]
fn a_step_and_a_low_ceiling_on_the_seam_block_the_passage() {
    let from = DVec3::new(-5.0, 0.0, 1.0);
    let floors = |step: f64| {
        Scene::default()
            .floor([-10.0, 0.0], [-10.0, 10.0], 0.0)
            .floor([0.0, 10.0], [-10.0, 10.0], step)
    };
    let to = |step: f64| DVec3::new(5.0, step, 1.0);
    for (step, status) in [(0.25, PathStatus::Found), (0.6, PathStatus::Partial)] {
        Maps::new(&floors(step), config(), DVec3::ZERO).check(from, to(step), status);
    }
    // Каждый пол по отдельности имеет просвет 1.9 м, но общий просвет ступени — 1.65 м.
    let low = floors(0.25)
        .block([-10.0, 1.9, -10.0], [0.0, 2.2, 10.0])
        .block([0.0, 2.15, -10.0], [10.0, 2.4, 10.0]);
    Maps::new(&low, config(), DVec3::ZERO).check(from, to(0.25), PathStatus::Partial);
}

#[test]
fn floors_and_a_bridge_stay_separate_across_seams() {
    // Мост над дорогой у пересечения четырёх плиток; пандус поднимается вдали от него.
    let mut scene = Scene::default()
        .floor([-40.0, 40.0], [-3.0, 3.0], 0.0)
        .floor([-3.0, 3.0], [-40.0, 40.0], 4.0);
    scene.quad([
        DVec3::new(-3.0, 4.0, 40.0),
        DVec3::new(-3.0, 4.0, 37.0),
        DVec3::new(-20.0, 0.0, 37.0),
        DVec3::new(-20.0, 0.0, 40.0),
    ]);
    let separate = Maps::new(&scene, config(), DVec3::ZERO);
    let road = [DVec3::new(-35.0, 0.0, 1.0), DVec3::new(35.0, 0.0, -1.0)];
    let bridge = [DVec3::new(1.0, 4.0, -35.0), DVec3::new(-1.0, 4.0, 35.0)];
    for [from, to] in [road, bridge] {
        for path in separate.check(from, to, PathStatus::Found) {
            assert_eq!(path.points, [from, to]);
        }
    }
    separate.check(road[0], bridge[1], PathStatus::Partial);

    let joined = scene.floor([-35.0, -20.0], [-3.0, 40.0], 0.0);
    let maps = Maps::new(&joined, config(), DVec3::ZERO);
    for path in maps.check(road[1], bridge[0], PathStatus::Found) {
        assert!(length(&path) > 100.0, "{:?}", path.points);
    }
}

#[test]
fn a_route_reenters_another_component_of_the_same_tile() {
    // Стена делит плитку 0 на две части; обойти её можно только через плитку -1.
    let scene = Scene::default()
        .floor([-10.0, 40.0], [2.0, 40.0], 0.0)
        .block([-4.0, -0.5, 20.0], [41.0, 3.0, 20.4]);
    let maps = Maps::new(&scene, config(), DVec3::ZERO);
    let file = NavFile::read(&mut Cursor::new(scene.bake(config()).unwrap())).unwrap();
    let main = file.index.column(0, 0).start as usize;
    assert_eq!(file.index.tiles[main].components, 2);
    for path in maps.check(
        DVec3::new(30.0, 0.0, 10.0),
        DVec3::new(30.0, 0.0, 30.0),
        PathStatus::Found,
    ) {
        assert!(path.points.iter().any(|point| point.x < -3.9));
        assert!(length(&path) < 73.0, "{:?}", path.points);
    }
}

#[test]
fn a_thin_strip_beyond_a_seam_is_kept_and_a_lone_scrap_is_not() {
    // Полоса заходит в соседнюю плитку на одну клетку; отдельный лоскут из четырёх клеток лишний.
    let scene = Scene::default()
        .floor([-0.4, 10.0], [2.0, 10.0], 0.0)
        .floor([20.0, 20.8], [20.0, 20.8], 0.0);
    let file = NavFile::read(&mut Cursor::new(scene.bake(config()).unwrap())).unwrap();
    assert_eq!(file.index.tiles.len(), 2);
    let islands: std::collections::BTreeSet<_> = file
        .index
        .components
        .iter()
        .map(|component| component.island)
        .collect();
    assert_eq!(islands.len(), 1);
}

#[test]
fn erosion_does_not_depend_on_the_tile_border() {
    // Эрозия у стены рядом со швом: проходимая область совпадает с запеканием одной сеткой.
    let scene = Scene::default()
        .floor([-20.0, 20.05], [-20.0, 20.05], 0.0)
        .block([0.45, -0.5, -19.95], [1.45, 3.0, 8.05])
        .block([-9.05, -0.5, -1.65], [-1.45, 3.0, -0.65]);
    let config = NavConfig {
        agent_radius: 0.8,
        ..config()
    };
    let mut input = Cursor::new(scene.bake(config).unwrap());
    let file = NavFile::read(&mut input).unwrap();
    let tiled = file.read_mesh(&mut input, DVec3::ZERO).unwrap();
    let solids: Vec<Vec<Triangle>> = scene
        .solids
        .iter()
        .map(|solid| solid.iter().map(as_triangle).collect())
        .collect();
    let triangles: Vec<Triangle> = scene.surfaces.iter().map(as_triangle).collect();
    let whole = crate::bake_navmesh_cancellable(
        crate::BakeInput {
            triangles: &triangles,
            solids: &solids,
            exclusions: &[],
        },
        config,
        &|| false,
    )
    .unwrap();
    assert_eq!(tiled.detail_triangle_count(), whole.detail_triangle_count());
}

fn as_triangle(triangle: &[DVec3; 3]) -> Triangle {
    let [a, b, c] = triangle.map(|point| point.as_vec3());
    Triangle::new(a, b, c)
}

#[test]
fn distant_worlds_repeat_the_path_with_centimetre_accuracy() {
    let scene = Scene::default()
        .floor([-30.0, 60.0], [-20.0, 30.0], 0.31)
        .block([-10.0, -0.5, -21.0], [-9.0, 3.0, 25.0])
        .block([20.0, -0.5, -10.0], [21.0, 3.0, 31.0]);
    let from = DVec3::new(-25.13, 0.31, -11.07);
    let to = DVec3::new(55.21, 0.31, 21.43);
    let near = Maps::new(&scene, config(), DVec3::ZERO).check(from, to, PathStatus::Found);
    // Сдвиг кратен плитке, поэтому клетки повторяются; высота дробная.
    let tiles = (10_000_000.0 / tile_size()).round() * tile_size();
    for (x, y, z) in [(1.0, 1.0, -1.0), (-1.0, -1.0, 1.0), (-1.0, 0.0, -1.0)] {
        let shift = DVec3::new(x * tiles, y * 9_999_999.37, z * tiles);
        let far = Maps::new(&scene.clone().moved(shift), config(), shift).check(
            from + shift,
            to + shift,
            PathStatus::Found,
        );
        for (near, far) in near.iter().zip(&far) {
            assert_eq!(near.points.len(), far.points.len());
            for (near, far) in near.points.iter().zip(&far.points) {
                assert!(
                    near.distance(*far - shift) < 1.0e-3,
                    "{near} {}",
                    *far - shift
                );
            }
        }
    }
}

#[test]
fn heights_far_apart_in_one_column_use_their_own_base() {
    let high = 5_000_000.25;
    let scene = Scene::default()
        .floor([-10.0, 10.0], [-10.0, 10.0], 0.0)
        .floor([-10.0, 10.0], [-10.0, 10.0], high);
    let bytes = Arc::new(scene.bake(config()).unwrap());
    let map = open(Arc::new(Memory(bytes)), NavMapOptions::default());
    for y in [0.0, high] {
        let from = DVec3::new(-9.0, y, -9.0);
        let to = DVec3::new(9.0, y, 9.0);
        for (found, expected) in map
            .find_path(from, to)
            .unwrap()
            .points
            .iter()
            .zip([from, to])
        {
            assert!(found.distance(expected) < 1.0e-6);
        }
    }
}

#[test]
fn obstacle_fields_match_the_whole_mesh() {
    // Псевдослучайные препятствия на девяти плитках: статус и длина сверяются с полной сеткой.
    let mut seed = 0x1234_5678_u32;
    let mut random = |limit: f64| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / f64::from(1_u32 << 24) * limit
    };
    let mut scene = Scene::default().floor([-60.0, 60.0], [-60.0, 60.0], 0.0);
    for _ in 0..220 {
        let (x, z) = (random(120.0) - 60.0, random(120.0) - 60.0);
        let (width, depth) = (0.5 + random(9.0), 0.5 + random(9.0));
        scene = scene.block([x, -0.5, z], [x + width, 3.0, z + depth]);
    }
    let maps = Maps::new(&scene, config(), DVec3::ZERO);
    let mut compared = 0;
    for _ in 0..60 {
        let from = DVec3::new(random(118.0) - 59.0, 0.0, random(118.0) - 59.0);
        let to = DVec3::new(random(118.0) - 59.0, 0.0, random(118.0) - 59.0);
        let Ok(expected) = maps.reference.find_path(from.as_vec3(), to.as_vec3()) else {
            for (_, map) in &maps.maps {
                assert_eq!(
                    ask(map, from, to),
                    Err(NavQueryError::Path(PathError::StartOffMesh))
                );
            }
            continue;
        };
        maps.check(from, to, expected.status);
        compared += 1;
    }
    assert!(compared > 20, "{compared}");
}

#[test]
fn limits_are_reported() {
    let config = config();
    // Ступени по 0.3 м дробят плитку на полосы: лимит полигонов общий для запроса.
    let scene = Scene::default().floor([0.0, 100.0], [0.0, 100.0], 0.0);
    let bytes = scene.bake(config).unwrap();
    let wide = [
        DVec3::new(-3.0e7, 0.0, 0.0),
        DVec3::new(3.0e7, 0.0, 0.0),
        DVec3::new(0.0, 0.0, 10.0),
    ];
    assert_eq!(
        triangle_tiles(&wide, config, 1000),
        Err(BakeError::IndexTooLarge)
    );
    assert!(NavFile::read(&mut Cursor::new(bytes)).is_ok());
    let cancelled = Source {
        scene: &scene,
        config,
    };
    assert_eq!(
        bake_tiles(
            &cancelled,
            config,
            [0; 32],
            &mut Cursor::new(Vec::new()),
            &|| true
        ),
        Err(BakeError::Cancelled)
    );
    assert_eq!(
        Scene::default().bake(config).unwrap_err(),
        BakeError::EmptyGeometry
    );
    let tower = Scene::default().block([0.0, 0.0, 0.0], [5.0, 20_000.0, 5.0]);
    assert_eq!(tower.bake(config).unwrap_err(), BakeError::TileTooComplex);
}

#[test]
fn heights_follow_a_ridge_inside_one_tile() {
    // Двускатный подъём: соседние клетки отличаются меньше чем на две ячейки высоты, а прямая
    // между краями прошла бы на 2.2 м ниже конька.
    let config = NavConfig {
        cell_height: 0.1,
        max_climb: 0.3,
        ..config()
    };
    let ground = |x: f64| (2.2 - (x - 15.0).abs() * 0.44).max(0.0);
    let mut scene = Scene::default()
        .floor([5.0, 10.0], [5.0, 15.0], 0.0)
        .floor([20.0, 25.0], [5.0, 15.0], 0.0)
        // Второй этаж над коньком.
        .floor([12.0, 18.0], [5.0, 15.0], 4.1);
    for x in [10.0, 15.0] {
        let at = |x: f64, z: f64| DVec3::new(x, ground(x), z);
        scene.quad([at(x, 5.0), at(x + 5.0, 5.0), at(x + 5.0, 15.0), at(x, 15.0)]);
    }
    let tiles = (10_000_000.0 / tile_size()).round() * tile_size();
    for x in [0.0, tiles, -tiles] {
        let origin = DVec3::new(x, 0.0, x);
        let maps = Maps::new(&scene.clone().moved(origin), config, origin);
        let mesh = maps.reference.mesh();
        // Подробная геометрия полной сетки — независимое от полигонов описание высот.
        let detail = |at: DVec3| {
            mesh.polygons
                .iter()
                .flat_map(|polygon| &polygon.detail_triangles)
                .map(|triangle| triangle.map(|vertex| mesh.vertices[vertex as usize]))
                .filter_map(|[a, b, c]| {
                    let point = (at - origin).as_vec3();
                    let area = |p: Vec3, q: Vec3, r: Vec3| {
                        (q.x - p.x) * (r.z - p.z) - (q.z - p.z) * (r.x - p.x)
                    };
                    let whole = area(a, b, c);
                    let weights = [area(b, c, point), area(c, a, point), area(a, b, point)]
                        .map(|part| part / whole);
                    weights
                        .iter()
                        .all(|weight| *weight >= -1.0e-3)
                        .then(|| a.y * weights[0] + b.y * weights[1] + c.y * weights[2])
                })
                .map(f64::from)
                .min_by(|a, b| (a - at.y).abs().total_cmp(&(b - at.y).abs()))
                .unwrap()
        };
        let check = |point: DVec3| {
            let gap = point.y - ground(point.x - origin.x);
            assert!(gap.abs() < 0.21, "{point} is {gap} off the ground");
            let gap = point.y - detail(point);
            assert!(gap.abs() < 0.16, "{point} is {gap} off the detail mesh");
        };
        for step in 0..=18 {
            let at = 6.0 + f64::from(step);
            // Ноги чуть выше пола: ошибочная высота выбрала бы второй этаж.
            let from = origin + DVec3::new(at, ground(at) + 0.15, 6.1);
            let to = origin + DVec3::new(30.0 - at, ground(at) + 0.15, 13.9);
            for (name, map) in &maps.maps {
                let path = ask(map, from, to).unwrap();
                assert_eq!(path.status, PathStatus::Found, "{name} {at}");
                path.points.iter().copied().for_each(check);
            }
            let outside = origin + DVec3::new(at, ground(at), 17.0);
            for (name, map) in &maps.maps {
                let path = ask(map, from, outside).unwrap();
                assert_eq!(path.status, PathStatus::Partial, "{name} {at}");
                let end = path.points[path.points.len() - 1];
                assert!((end.x - outside.x).abs() < 1.0e-6, "{name}: {end}");
                check(end);
            }
        }
    }
}

#[test]
fn tiles_outside_the_file_range_are_not_baked() {
    // Первый номер, который отвергает и чтение файла.
    let end = 1_i64 << 44;
    let config = config();
    let row = |axis: usize, at: f64| {
        let mut points = [
            DVec3::new(1.0, 0.0, 1.0),
            DVec3::new(9.0, 0.0, 1.0),
            DVec3::new(1.0, 0.0, 9.0),
        ];
        points.iter_mut().for_each(|point| point[axis] = at);
        points
    };
    let edge = end as f64 * tile_size();
    for axis in [0, 2] {
        for sign in [-1.0, 1.0] {
            for at in [f64::from(f32::MAX), f64::MAX, edge * 1.001, f64::NAN] {
                assert_eq!(
                    triangle_tiles(&row(axis, at * sign), config, 1000),
                    Err(BakeError::InvalidGeometry),
                    "{axis} {at} {sign}"
                );
            }
            let inside = triangle_tiles(&row(axis, edge * 0.999 * sign), config, 1000).unwrap();
            assert!(!inside.is_empty());
        }
    }

    struct Far([i64; 2]);
    impl TileSource for Far {
        fn tiles(&self) -> Vec<[i64; 2]> {
            vec![[0, 0], self.0]
        }
        fn collect(&self, min: DVec2, max: DVec2, output: &mut TileGeometry) {
            let [low, high] = [min, max].map(|at| DVec3::new(at.x, 0.0, at.y));
            output.surfaces.push([low, high, high.with_x(low.x)]);
            output.surfaces.push([low, high.with_z(low.z), high]);
        }
    }
    let bake = |tile| {
        let mut output = Cursor::new(Vec::new());
        bake_tiles(&Far(tile), config, [0; 32], &mut output, &|| false)?;
        Ok(output.into_inner())
    };
    for far in [i64::MIN, i64::MIN + 1, -end, end, i64::MAX - 1, i64::MAX] {
        for tile in [[far, 0], [0, far]] {
            assert_eq!(bake(tile), Err(BakeError::InvalidGeometry), "{tile:?}");
        }
    }
    // Крайние допустимые плитки запекаются, и файл с ними читается.
    for near in [1 - end, end - 1] {
        for tile in [[near, 0], [0, near]] {
            let bytes = bake(tile).unwrap();
            let file = NavFile::read(&mut Cursor::new(&bytes)).unwrap();
            assert_eq!(file.index.tiles.len(), 2, "{tile:?}");
        }
    }
}

#[test]
fn unrepresentable_points_are_invalid() {
    let scene = Scene::default().floor([-20.0, 20.0], [-20.0, 20.0], 0.0);
    let maps = Maps::new(&scene, config(), DVec3::ZERO);
    let huge = f64::from(f32::MAX);
    for (name, map) in &maps.maps {
        for axis in [DVec3::X, DVec3::Y, DVec3::Z, DVec3::ONE, DVec3::NAN] {
            for point in [axis * huge, axis * -huge, axis * f64::MAX] {
                for (from, to) in [(point, DVec3::ZERO), (DVec3::ZERO, point), (point, point)] {
                    assert_eq!(
                        ask(map, from, to),
                        Err(NavQueryError::Path(PathError::InvalidPoint)),
                        "{name}: {from} -> {to}"
                    );
                }
            }
        }
        // Обычная далёкая цель остаётся частичным путём.
        let far = ask(map, DVec3::ZERO, DVec3::new(1.0e7, 0.0, 0.0)).unwrap();
        assert_eq!(far.status, PathStatus::Partial, "{name}");
    }
}
