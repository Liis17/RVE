//! Какие чанки тирейна нужны при данной камере и телах: радиус, ёмкость и порядок загрузки.

use engine_physics::WorldBounds;
use engine_terrain::{CHUNK_CELLS, ChunkCoord, TerrainDesc};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Запас вокруг AABB подвижного тела, метры. К нему добавляется путь тела за секунду.
const BODY_MARGIN: f64 = 32.0;

/// Радиус полных чанков объекта: заданный в компоненте или по LOD и растительности `foliage`.
/// Заданный радиус меньше дальности самого грубого LOD поднимается до неё; `Err` — такой радиус
/// вместе с исходным значением для предупреждения.
pub(super) fn stream_radius(
    desc: &TerrainDesc,
    foliage: impl IntoIterator<Item = f32>,
    requested: Option<f32>,
) -> Result<f32, (f32, f32)> {
    let settings = desc.render.clone().unwrap_or_default();
    let coarsest = 8.0 * settings.resolve(desc.cell_size).lod_base_distance;
    match requested {
        Some(distance) if distance < coarsest => Err((coarsest, distance)),
        Some(distance) => Ok(distance),
        None => Ok(foliage.into_iter().fold(coarsest, f32::max)),
    }
}

/// Область полных чанков вокруг камеры для одного тирейна.
#[derive(Debug)]
pub(super) struct StreamArea {
    coords: BTreeSet<ChunkCoord>,
    /// Сторона чанка в метрах.
    side: f64,
    /// Дальше этого расстояния от камеры до прямоугольника чанка он не нужен.
    load: f64,
    /// Загруженный чанк выгружается дальше этого расстояния.
    keep: f64,
}

/// Чанки тирейна, которые нужны сейчас.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Plan {
    /// Полные чанки, ближние первыми, не больше ёмкости.
    pub full: Vec<ChunkCoord>,
    /// Чанки с телами физики: сначала под подвижными телами, затем ближние к камере.
    pub bodies: Vec<ChunkCoord>,
    pub under_count: usize,
    /// Области камеры не хватило ёмкости: дальние её чанки остались без полных данных.
    pub truncated: bool,
}

/// Состояние, от которого зависит план.
pub(super) struct PlanInput<'a> {
    /// XZ камеры в координатах каждого активного объекта с этим тирейном.
    pub cameras: &'a [[f64; 2]],
    /// Положения этих объектов в мировых метрах, как их видит физика.
    pub origins: &'a [[f64; 3]],
    /// Подвижные тела; `None` — их положение неизвестно, загруженные под ними чанки остаются.
    pub moving: Option<&'a [(WorldBounds, Vec3)]>,
    pub capacity: usize,
    pub loaded_full: &'a dyn Fn(ChunkCoord) -> bool,
    pub loaded_bodies: &'a BTreeSet<ChunkCoord>,
}

impl StreamArea {
    pub(super) fn new(desc: &TerrainDesc, radius: f32) -> Self {
        let side = CHUNK_CELLS as f64 * desc.cell_size;
        let load = f64::from(radius) + side * 0.5;
        Self {
            coords: desc.chunks.iter().copied().collect(),
            side,
            load,
            keep: load + side,
        }
    }

    pub(super) fn contains(&self, coord: ChunkCoord) -> bool {
        self.coords.contains(&coord)
    }

    /// Существующие соседи чанка, включая угловых.
    pub(super) fn neighbors(&self, coord: ChunkCoord) -> impl Iterator<Item = ChunkCoord> + '_ {
        (-1..=1)
            .flat_map(|z| (-1..=1).map(move |x| (x, z)))
            .filter(|offset| *offset != (0, 0))
            .filter_map(move |(x, z)| {
                Some(ChunkCoord::new(
                    coord.x.checked_add(x)?,
                    coord.z.checked_add(z)?,
                ))
            })
            .filter(|neighbor| self.contains(*neighbor))
    }

    /// Наибольшее число чанков, которые один объект может держать полными при любом положении
    /// камеры. Оценка сверху с точностью до клетки размером в чанк.
    pub(super) fn capacity(&self) -> usize {
        let reach = self.keep / self.side;
        let extent = reach.ceil().min(f64::from(u16::MAX)) as i64 + 1;
        // Смещение чанка от клетки камеры: между ними `|offset| - 1` целых сторон.
        let gap = |offset: i64| (offset.abs() - 1).max(0) as f64;
        // Область больше любого осмысленного тирейна: точный подсчёт стоил бы дороже выигрыша.
        if extent > 64 {
            return self.coords.len();
        }
        let offsets: Vec<_> = (-extent..=extent)
            .flat_map(|z| (-extent..=extent).map(move |x| (x, z)))
            .filter(|&(x, z)| gap(x).hypot(gap(z)) <= reach)
            .collect();
        let mut counts = HashMap::<(i64, i64), usize>::new();
        for coord in &self.coords {
            for (x, z) in &offsets {
                *counts
                    .entry((i64::from(coord.x) + x, i64::from(coord.z) + z))
                    .or_default() += 1;
            }
        }
        counts.into_values().max().unwrap_or(0)
    }

    pub(super) fn plan(&self, input: &PlanInput<'_>) -> Plan {
        let mut near = BTreeMap::<ChunkCoord, f64>::new();
        for &camera in input.cameras {
            self.visit(
                camera.map(|axis| axis - self.keep),
                camera.map(|axis| axis + self.keep),
                |coord| {
                    let distance = self.distance(coord, camera);
                    let known = near.entry(coord).or_insert(f64::INFINITY);
                    *known = known.min(distance);
                },
            );
        }
        let region = |loaded: &dyn Fn(ChunkCoord) -> bool| {
            let mut region: Vec<_> = near
                .iter()
                .filter(|&(coord, distance)| {
                    *distance <= self.load || (*distance <= self.keep && loaded(*coord))
                })
                .map(|(coord, distance)| (*distance, *coord))
                .collect();
            region.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            region
                .into_iter()
                .map(|(_, coord)| coord)
                .collect::<Vec<_>>()
        };
        let mut full = region(input.loaded_full);
        let truncated = full.len() > input.capacity;
        full.truncate(input.capacity);

        let mut under = BTreeSet::new();
        let mut kept = BTreeSet::new();
        match input.moving {
            None => kept.clone_from(input.loaded_bodies),
            Some(moving) => {
                for (bounds, velocity) in moving {
                    let WorldBounds { min, max } = bounds.swept(*velocity);
                    let (min, max) = (min - BODY_MARGIN, max + BODY_MARGIN);
                    for origin in input.origins {
                        let min = [min.x - origin[0], min.z - origin[2]];
                        let max = [max.x - origin[0], max.z - origin[2]];
                        self.visit(min, max, |coord| {
                            under.insert(coord);
                        });
                        self.visit(
                            min.map(|axis| axis - self.side),
                            max.map(|axis| axis + self.side),
                            |coord| {
                                if input.loaded_bodies.contains(&coord) {
                                    kept.insert(coord);
                                }
                            },
                        );
                    }
                }
            }
        }
        let camera = region(&|coord| input.loaded_bodies.contains(&coord));
        let mut seen = BTreeSet::new();
        let under_count = under.len();
        let bodies = under
            .into_iter()
            .chain(camera)
            .chain(kept)
            .filter(|coord| seen.insert(*coord))
            .collect();
        Plan {
            full,
            bodies,
            under_count,
            truncated,
        }
    }

    /// Расстояние по XZ от точки до прямоугольника чанка в координатах тирейна.
    fn distance(&self, coord: ChunkCoord, point: [f64; 2]) -> f64 {
        let axis = |coord: i32, point: f64| {
            let min = f64::from(coord) * self.side;
            (min - point).max(point - (min + self.side)).max(0.0)
        };
        axis(coord.x, point[0]).hypot(axis(coord.z, point[1]))
    }

    /// Расстояние от камеры до чанка ближайшего объекта.
    pub(super) fn nearest(&self, coord: ChunkCoord, cameras: &[[f64; 2]]) -> f64 {
        cameras
            .iter()
            .map(|camera| self.distance(coord, *camera))
            .fold(f64::INFINITY, f64::min)
    }

    /// Существующие чанки, чьи прямоугольники пересекают прямоугольник `min..=max`.
    fn visit(&self, min: [f64; 2], max: [f64; 2], mut visit: impl FnMut(ChunkCoord)) {
        if min.into_iter().chain(max).any(f64::is_nan) {
            return;
        }
        let low = min.map(|axis| (axis / self.side).floor() as i32);
        let high = max.map(|axis| (axis / self.side).floor() as i32);
        let span = |axis: usize| i64::from(high[axis]) - i64::from(low[axis]) + 1;
        if span(0).saturating_mul(span(1)) > self.coords.len() as i64 {
            for coord in &self.coords {
                if (low[0]..=high[0]).contains(&coord.x) && (low[1]..=high[1]).contains(&coord.z) {
                    visit(*coord);
                }
            }
            return;
        }
        for z in low[1]..=high[1] {
            for x in low[0]..=high[0] {
                let coord = ChunkCoord::new(x, z);
                if self.contains(coord) {
                    visit(coord);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_terrain::TerrainLayer;
    use glam::DVec3;

    fn desc(side: i32) -> TerrainDesc {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "/ground.png")]);
        desc.chunks = (0..side)
            .flat_map(|z| (0..side).map(move |x| ChunkCoord::new(x, z)))
            .collect();
        desc
    }

    fn plan_at(area: &StreamArea, camera: [f64; 2], loaded: &BTreeSet<ChunkCoord>) -> Plan {
        area.plan(&PlanInput {
            cameras: &[camera],
            origins: &[[0.0; 3]],
            moving: Some(&[]),
            capacity: usize::MAX,
            loaded_full: &|coord| loaded.contains(&coord),
            loaded_bodies: loaded,
        })
    }

    #[test]
    fn radius_follows_lod_foliage_and_the_component() {
        let desc = desc(1);
        assert_eq!(stream_radius(&desc, [], None), Ok(480.0));
        assert_eq!(stream_radius(&desc, [60.0, 900.0], None), Ok(900.0));
        assert_eq!(stream_radius(&desc, [900.0], Some(600.0)), Ok(600.0));
        assert_eq!(
            stream_radius(&desc, [900.0], Some(100.0)),
            Err((480.0, 100.0))
        );
    }

    #[test]
    fn camera_region_is_ordered_and_leaves_with_hysteresis() {
        let area = StreamArea::new(&desc(32), 480.0);
        let first = plan_at(&area, [2000.0, 2000.0], &BTreeSet::new());
        assert_eq!(first.full[0], ChunkCoord::new(7, 7));
        assert_eq!(first.full, first.bodies);
        assert!(!first.truncated);
        let distance = |coord| area.distance(coord, [2000.0, 2000.0]);
        assert!(first.full.is_sorted_by(|a, b| distance(*a) <= distance(*b)));
        assert!(
            area.coords
                .iter()
                .all(|&coord| first.full.contains(&coord) == (distance(coord) <= 608.0))
        );

        // Сдвиг меньше стороны чанка ничего не выгружает, дальний — выгружает.
        let loaded: BTreeSet<_> = first.full.iter().copied().collect();
        let near = plan_at(&area, [2200.0, 2000.0], &loaded);
        assert!(loaded.iter().all(|coord| near.full.contains(coord)));
        assert!(near.full.len() > loaded.len());
        let far = plan_at(&area, [6000.0, 2000.0], &loaded);
        assert!(loaded.iter().all(|coord| !far.full.contains(coord)));
        assert_eq!(far, plan_at(&area, [6000.0, 2000.0], &BTreeSet::new()));
    }

    #[test]
    fn capacity_covers_every_camera_position_and_never_exceeds_the_terrain() {
        assert_eq!(StreamArea::new(&desc(2), 480.0).capacity(), 4);
        assert_eq!(StreamArea::new(&desc(3), 1.0e9).capacity(), 9);
        let area = StreamArea::new(&desc(32), 480.0);
        let capacity = area.capacity();
        assert!(capacity < 100, "{capacity}");
        let everything = area.coords.clone();
        for step in 0..=64 {
            let shift = f64::from(step) * 4.0;
            for camera in [[4000.0 + shift, 4000.0], [4000.0 + shift, 4000.0 + shift]] {
                assert!(plan_at(&area, camera, &everything).full.len() <= capacity);
            }
        }
    }

    #[test]
    fn capacity_keeps_the_nearest_chunks_of_diverging_instances() {
        let area = StreamArea::new(&desc(8), 480.0);
        let plan = area.plan(&PlanInput {
            cameras: &[[100.0, 100.0], [1700.0, 1700.0]],
            origins: &[[0.0; 3], [-1600.0, 0.0, -1600.0]],
            moving: Some(&[]),
            capacity: 5,
            loaded_full: &|_| false,
            loaded_bodies: &BTreeSet::new(),
        });
        assert!(plan.truncated);
        assert_eq!(plan.full.len(), 5);
        // Камера стоит на чанке (0, 0) первого экземпляра и на (6, 6) второго.
        assert!(plan.full.contains(&ChunkCoord::new(0, 0)));
        assert!(plan.full.contains(&ChunkCoord::new(6, 6)));
        assert!(plan.bodies.len() > 5);
    }

    #[test]
    fn moving_bodies_need_chunks_along_their_path_and_keep_them_with_hysteresis() {
        let area = StreamArea::new(&desc(32), 480.0);
        let plan = |x: f64, speed: f32, loaded: &BTreeSet<ChunkCoord>, known: bool| {
            let center = DVec3::new(x, 10.0, 5000.0);
            let body = (
                WorldBounds {
                    min: center - 0.5,
                    max: center + 0.5,
                },
                Vec3::X * speed,
            );
            area.plan(&PlanInput {
                cameras: &[[0.0; 2]],
                origins: &[[0.0; 3]],
                moving: known.then_some(&[body]),
                capacity: usize::MAX,
                loaded_full: &|_| false,
                loaded_bodies: loaded,
            })
        };
        let none = BTreeSet::new();
        let at = |x| ChunkCoord::new(x, 19);
        // Чанк (19, 19) занимает x от 4864 до 5120.
        let still = plan(5000.0, 0.0, &none, true);
        assert_eq!(still.bodies[0], at(19));
        assert!(!still.full.contains(&at(19)));
        assert!(!still.bodies.contains(&at(20)));
        let fast = plan(5000.0, 100.0, &none, true);
        assert_eq!(fast.bodies[..2], [at(19), at(20)]);
        let loaded = BTreeSet::from([at(19)]);
        assert!(plan(5300.0, 0.0, &loaded, true).bodies.contains(&at(19)));
        assert!(!plan(5600.0, 0.0, &loaded, true).bodies.contains(&at(19)));
        // Сразу после смены сцены тела ещё не известны, их чанки остаются.
        assert!(plan(5600.0, 0.0, &loaded, false).bodies.contains(&at(19)));
    }

    #[test]
    fn distant_instances_and_large_fractional_chunk_indexes_pick_exact_chunks() {
        let index = 40_000_000;
        let mut desc = desc(0);
        desc.cell_size = 0.3;
        desc.chunks = [-index - 1, -index, index, index + 1]
            .map(|x| ChunkCoord::new(x, -7))
            .to_vec();
        let area = StreamArea::new(&desc, 1.0);
        let side = CHUNK_CELLS as f64 * desc.cell_size;
        let origins = [[-1.0e7, 0.0, 3.3], [1.0e7, 5.0, -8.8]];
        for (origin, x) in origins.into_iter().zip([index, -index]) {
            // Тело в сантиметре от шва, путь за секунду остаётся в чанке; запас захватывает соседа.
            let seam = f64::from(x) * side;
            let center = DVec3::new(origin[0] + seam + 32.52, 0.0, origin[2] - 6.5 * side);
            let body = |shift: f64| {
                let center = center + DVec3::X * shift;
                let bounds = WorldBounds {
                    min: center - 0.5,
                    max: center + 0.5,
                };
                (bounds, Vec3::ZERO)
            };
            let plan = |moving: &[(WorldBounds, Vec3)]| {
                area.plan(&PlanInput {
                    cameras: &[[f64::MAX; 2]],
                    origins: &[origin],
                    moving: Some(moving),
                    capacity: usize::MAX,
                    loaded_full: &|_| false,
                    loaded_bodies: &BTreeSet::new(),
                })
                .bodies
            };
            let near = |x| ChunkCoord::new(x, -7);
            assert_eq!(plan(&[body(0.0)]), [near(x)]);
            assert_eq!(plan(&[body(-0.04)]).len(), 1 + usize::from(x == -index));
        }
    }

    #[test]
    fn unusual_positions_do_not_hang_or_overflow() {
        let area = StreamArea::new(&desc(4), 480.0);
        for camera in [[f64::MAX, 0.0], [f64::NAN, 0.0], [-1.0e9, 1.0e9]] {
            assert!(plan_at(&area, camera, &BTreeSet::new()).full.is_empty());
        }
        let wide = WorldBounds {
            min: DVec3::splat(-1.0e12),
            max: DVec3::splat(1.0e12),
        };
        let plan = area.plan(&PlanInput {
            cameras: &[[1.0e9; 2]],
            origins: &[[0.0; 3]],
            moving: Some(&[(wide, Vec3::ZERO)]),
            capacity: 0,
            loaded_full: &|_| false,
            loaded_bodies: &BTreeSet::new(),
        });
        assert_eq!(plan.bodies.len(), 16);
    }
}
