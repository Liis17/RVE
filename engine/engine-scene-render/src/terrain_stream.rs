//! Какие чанки тирейна нужны при данной камере и телах: радиус, ёмкость и порядок загрузки.

use engine_physics::WorldBounds;
use engine_render::{TerrainDemand, TerrainPageKey as Key};
use engine_terrain::{CHUNK_CELLS, ChunkCoord, TerrainDesc};
use engine_terrain::{FarRegionCoord as Region, TerrainCoverage};
use glam::Vec3;
use std::collections::VecDeque;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

/// Запас вокруг AABB подвижного тела, метры. К нему добавляется путь тела за секунду.
const BODY_MARGIN: f64 = 32.0;

/// Радиус полных чанков объекта: заданный в компоненте или по LOD и растительности `foliage`.
/// Заданный радиус меньше дальности самого грубого LOD поднимается до неё; `Err` — такой радиус
/// вместе с исходным значением для предупреждения.
pub fn stream_radius(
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
pub struct StreamArea {
    coords: BTreeSet<ChunkCoord>,
    chunks: Spatial,
    roots: Spatial,
    /// Сторона чанка в метрах.
    side: f64,
    /// Дальше этого расстояния от камеры до прямоугольника чанка он не нужен.
    load: f64,
    /// Загруженный чанк выгружается дальше этого расстояния.
    keep: f64,
}

/// Чанки тирейна, которые нужны сейчас.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Полные чанки, ближние первыми, не больше ёмкости.
    pub full: Vec<ChunkCoord>,
    /// Чанки с телами физики: сначала под подвижными телами, затем ближние к камере.
    pub bodies: Vec<ChunkCoord>,
    pub under_count: usize,
    /// Области камеры не хватило ёмкости: дальние её чанки остались без полных данных.
    pub truncated: bool,
}

/// Состояние, от которого зависит план.
pub struct PlanInput<'a> {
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
    pub fn new(desc: &TerrainDesc, radius: f32) -> Self {
        let side = CHUNK_CELLS as f64 * desc.cell_size;
        let load = f64::from(radius) + side * 0.5;
        Self {
            coords: desc.chunks.iter().copied().collect(),
            chunks: Spatial::new(desc.chunks.clone(), side),
            roots: Spatial::new(
                desc.chunks
                    .iter()
                    .map(|c| ChunkCoord::new(c.x >> 4, c.z >> 4))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                16. * side,
            ),
            side,
            load,
            keep: load + side,
        }
    }

    pub fn contains(&self, coord: ChunkCoord) -> bool {
        self.coords.contains(&coord)
    }

    /// Существующие соседи чанка, включая угловых.
    pub fn neighbors(&self, coord: ChunkCoord) -> impl Iterator<Item = ChunkCoord> + '_ {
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
    pub fn capacity(&self) -> usize {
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
        offsets.len().min(self.coords.len())
    }

    /// Only v1 uses the unbounded capacity for GPU arrays. All chunks in a
    /// camera window must lie within this diameter of any one member.
    pub fn legacy_capacity(&self) -> usize {
        let diameter = (2.0 * self.keep / self.side + 1.0).floor() as u32;
        let upper = self.capacity();
        let mut best = 0;
        for c in &self.coords {
            best = best.max(
                self.coords
                    .iter()
                    .filter(|p| c.x.abs_diff(p.x) <= diameter && c.z.abs_diff(p.z) <= diameter)
                    .count(),
            );
            if best >= upper {
                return upper;
            }
        }
        best
    }

    pub fn plan(&self, input: &PlanInput<'_>) -> Plan {
        let motions = input.moving.map(|moving| {
            moving.iter().flat_map(|&(bounds, velocity)| {
                input
                    .origins
                    .iter()
                    .map(move |&origin| (bounds, velocity, origin))
            })
        });
        self.select(
            input.cameras,
            motions,
            input.capacity,
            input.loaded_full,
            input.loaded_bodies,
        )
    }

    /// Assemble only body/placement pairs allowed by the collision matrix or
    /// controller sweep mask. Camera residency is independent of collisions.
    pub fn plan_with_layers(
        &self,
        cameras: &[[f64; 2]],
        instances: &[([f64; 3], u32)],
        moving: &[engine_physics::query::TerrainMotion],
        capacity: usize,
        loaded_full: &dyn Fn(ChunkCoord) -> bool,
        loaded_bodies: &BTreeSet<ChunkCoord>,
    ) -> Plan {
        let motions = moving.iter().flat_map(|body| {
            instances.iter().filter_map(move |&(origin, layer)| {
                (body.mask & 1u32.checked_shl(layer)? != 0).then_some((
                    body.bounds,
                    body.velocity,
                    origin,
                ))
            })
        });
        self.select(cameras, Some(motions), capacity, loaded_full, loaded_bodies)
    }

    fn select(
        &self,
        cameras: &[[f64; 2]],
        motions: Option<impl Iterator<Item = (WorldBounds, Vec3, [f64; 3])>>,
        capacity: usize,
        loaded_full: &dyn Fn(ChunkCoord) -> bool,
        loaded_bodies: &BTreeSet<ChunkCoord>,
    ) -> Plan {
        let mut near = BTreeMap::<ChunkCoord, f64>::new();
        for &camera in cameras {
            self.chunks.nearest(
                camera,
                camera,
                self.keep,
                capacity.saturating_add(1),
                |coord, distance| {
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
        let mut full = region(loaded_full);
        let truncated = full.len() > capacity;
        if cameras.len() > 1 {
            // Reserve the nearest chunk of every placement before any second choice.
            let nearest: BTreeSet<_> = cameras
                .iter()
                .filter_map(|eye| {
                    full.iter()
                        .min_by(|&&a, &&b| {
                            self.distance(a, *eye).total_cmp(&self.distance(b, *eye))
                        })
                        .copied()
                })
                .collect();
            full.sort_by_key(|c| !nearest.contains(c));
        }
        full.truncate(capacity);

        let mut under = BTreeSet::new();
        let mut kept = BTreeSet::new();
        if let Some(motions) = motions {
            let limit = engine_physics::MAX_TERRAIN_BODIES;
            for (bounds, velocity, origin) in motions {
                let WorldBounds { min, max } = bounds.swept(velocity);
                let (min, max) = (min - BODY_MARGIN, max + BODY_MARGIN);
                let min = [min.x - origin[0], min.z - origin[2]];
                let max = [max.x - origin[0], max.z - origin[2]];
                // One extra *distinct* cell distinguishes a full budget from
                // a truncated query. Never allocate an extra physics body.
                self.query(min, max, limit + 1, |coord| {
                    if under.len() <= limit {
                        under.insert(coord);
                    }
                });
                if under.len() > limit {
                    break;
                }
                self.visit(
                    min.map(|axis| axis - self.side),
                    max.map(|axis| axis + self.side),
                    |coord| {
                        if loaded_bodies.contains(&coord) {
                            kept.insert(coord);
                        }
                    },
                );
            }
        } else {
            kept.clone_from(loaded_bodies);
        }
        let camera = region(&|coord| loaded_bodies.contains(&coord));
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
    pub fn nearest(&self, coord: ChunkCoord, cameras: &[[f64; 2]]) -> f64 {
        cameras
            .iter()
            .map(|camera| self.distance(coord, *camera))
            .fold(f64::INFINITY, f64::min)
    }

    pub fn visit(&self, min: [f64; 2], max: [f64; 2], mut visit: impl FnMut(ChunkCoord)) {
        self.chunks
            .nearest(min, max, 0., engine_physics::MAX_TERRAIN_BODIES, |c, _| {
                visit(c)
            });
    }
    pub fn tile_distance(&self, c: ChunkCoord, level: u8, cameras: &[[f64; 2]]) -> f64 {
        let lo = [c.x, c.z].map(|n| f64::from(n) * self.side);
        cameras
            .iter()
            .map(|eye| {
                let axis = |i: usize| {
                    (lo[i] - eye[i])
                        .max(eye[i] - lo[i] - self.side * (1 << level) as f64)
                        .max(0.)
                };
                axis(0).hypot(axis(1))
            })
            .fold(f64::INFINITY, f64::min)
    }
    pub fn roots(&self, cameras: &[[f64; 2]], far: f64, cap: usize) -> Vec<ChunkCoord> {
        let mut roots = BTreeMap::new();
        for &eye in cameras {
            self.roots.nearest(eye, eye, far, cap, |r, d| {
                let v = roots
                    .entry(ChunkCoord::new(r.x * 16, r.z * 16))
                    .or_insert(f64::INFINITY);
                *v = v.min(d);
            });
        }
        let mut sorted: Vec<_> = roots.into_iter().collect();
        sorted.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        sorted.into_iter().take(cap).map(|v| v.0).collect()
    }
}

// Median split over occupied cells only. The priority queue contains distances
// to bounding boxes; stopping after N leaves also bounds very wide camera views.
#[derive(Debug)]
struct Spatial {
    nodes: Vec<Node>,
    side: f64,
}
#[derive(Debug)]
struct Node {
    min: ChunkCoord,
    max: ChunkCoord,
    children: Option<[usize; 2]>,
}
impl Spatial {
    fn new(mut coords: Vec<ChunkCoord>, side: f64) -> Self {
        let mut s = Self {
            nodes: Vec::with_capacity(coords.len() * 2),
            side,
        };
        if !coords.is_empty() {
            s.split(&mut coords);
        }
        s
    }
    fn split(&mut self, coords: &mut [ChunkCoord]) -> usize {
        let (mut min, mut max) = (coords[0], coords[0]);
        for c in coords.iter() {
            min.x = min.x.min(c.x);
            min.z = min.z.min(c.z);
            max.x = max.x.max(c.x);
            max.z = max.z.max(c.z);
        }
        let index = self.nodes.len();
        self.nodes.push(Node {
            min,
            max,
            children: None,
        });
        if coords.len() > 1 {
            let mid = coords.len() / 2;
            coords.select_nth_unstable_by_key(mid, |c| {
                if max.x.abs_diff(min.x) > max.z.abs_diff(min.z) {
                    (c.x, c.z)
                } else {
                    (c.z, c.x)
                }
            });
            let (a, b) = coords.split_at_mut(mid);
            self.nodes[index].children = Some([self.split(a), self.split(b)]);
        }
        index
    }
    fn nearest(
        &self,
        min: [f64; 2],
        max: [f64; 2],
        radius: f64,
        limit: usize,
        mut visit: impl FnMut(ChunkCoord, f64),
    ) -> usize {
        if self.nodes.is_empty() || min.into_iter().chain(max).any(f64::is_nan) {
            return 0;
        }
        let mut queue = BinaryHeap::new();
        let distance = |i: usize| {
            let n = &self.nodes[i];
            let gap = |a: i32, b: i32, j: usize| {
                (f64::from(a) * self.side - max[j])
                    .max(min[j] - (f64::from(b) + 1.) * self.side)
                    .max(0.)
            };
            gap(n.min.x, n.max.x, 0).hypot(gap(n.min.z, n.max.z, 1))
        };
        queue.push(std::cmp::Reverse((distance(0).to_bits(), 0usize)));
        let mut found = 0;
        let mut work = 0;
        while let Some(std::cmp::Reverse((bits, i))) = queue.pop() {
            let d = f64::from_bits(bits);
            if d > radius || found >= limit {
                break;
            }
            work += 1;
            let node = &self.nodes[i];
            if let Some(children) = node.children {
                for child in children {
                    queue.push(std::cmp::Reverse((distance(child).to_bits(), child)));
                }
            } else {
                visit(node.min, d);
                found += 1;
            }
        }
        work
    }
}

pub fn key(c: ChunkCoord, level: u8) -> Key {
    Key {
        level,
        coord: [c.x >> level, c.z >> level],
    }
}
pub fn base(k: Key) -> ChunkCoord {
    ChunkCoord::new(k.coord[0] << k.level, k.coord[1] << k.level)
}
pub fn parent(k: Key) -> Key {
    key(base(k), k.level + 1)
}
pub fn children(k: Key) -> [Key; 4] {
    std::array::from_fn(|i| Key {
        level: k.level - 1,
        coord: [
            k.coord[0] * 2 + (i & 1) as i32,
            k.coord[1] * 2 + (i >> 1) as i32,
        ],
    })
}

/// Parameters of a single bounded traversal. Cameras and far are terrain-local metres.
/// Failed keys and unavailable full data belong to this version only.
pub struct PageInput<'a> {
    pub cameras: &'a [[f64; 2]],
    pub far: f64,
    pub full: &'a [ChunkCoord],
    pub initial: bool,
    pub capacity: usize,
    pub failed: &'a BTreeSet<Key>,
    pub bad_full: &'a BTreeSet<ChunkCoord>,
}

pub fn occupied(coverage: &TerrainCoverage<'_>, k: Key) -> bool {
    coverage
        .region_chunks(Region::of(base(k)))
        .iter()
        .any(|&c| key(c, k.level) == k)
}

impl StreamArea {
    /// Allocated node storage for both spatial indexes, excluding the membership set.
    pub fn tree_bytes(&self) -> usize {
        (self.chunks.nodes.capacity() + self.roots.nodes.capacity()) * std::mem::size_of::<Node>()
    }

    /// Count occupied chunks inside inclusive integer bounds. A fully
    /// enclosed binary subtree of n nodes contains (n+1)/2 leaves.
    pub fn count_in(&self, lo: ChunkCoord, hi: ChunkCoord) -> usize {
        fn count(
            nodes: &[Node],
            first: usize,
            end: usize,
            lo: ChunkCoord,
            hi: ChunkCoord,
        ) -> usize {
            let n = &nodes[first];
            if n.max.x < lo.x || n.min.x > hi.x || n.max.z < lo.z || n.min.z > hi.z {
                return 0;
            }
            if lo.x <= n.min.x && n.max.x <= hi.x && lo.z <= n.min.z && n.max.z <= hi.z {
                return (end - first).div_ceil(2);
            }
            n.children.map_or(0, |[a, b]| {
                count(nodes, a, b, lo, hi) + count(nodes, b, end, lo, hi)
            })
        }
        let nodes = &self.chunks.nodes;
        if nodes.is_empty() {
            return 0;
        }
        count(nodes, 0, nodes.len(), lo, hi)
    }

    /// Traverse actual coverage in ray-entry order. A callback can stop at
    /// the first exact hit or pending page. No stepping through empty space.
    pub fn visit_ray(
        &self,
        origin: [f64; 2],
        direction: [f64; 2],
        max_t: f64,
        mut visit: impl FnMut(ChunkCoord) -> bool,
    ) {
        if self.chunks.nodes.is_empty()
            || !max_t.is_finite()
            || max_t < 0.
            || !origin.into_iter().chain(direction).all(f64::is_finite)
        {
            return;
        }
        let entry = |i: usize| {
            let node = &self.chunks.nodes[i];
            let (mut start, mut end) = (0.0f64, max_t);
            for (j, (lo, hi)) in [(node.min.x, node.max.x), (node.min.z, node.max.z)]
                .into_iter()
                .enumerate()
            {
                let a = f64::from(lo) * self.side - origin[j];
                let b = (f64::from(hi) + 1.) * self.side - origin[j];
                let d = direction[j];
                if d == 0. {
                    if a > 0. || b < 0. {
                        return None;
                    }
                    continue;
                }
                start = start.max((a / d).min(b / d));
                end = end.min((a / d).max(b / d));
                if start > end {
                    return None;
                }
            }
            Some(std::cmp::Reverse((start.to_bits(), i)))
        };
        let mut queue = BinaryHeap::new();
        queue.extend(entry(0));
        while let Some(std::cmp::Reverse((_, i))) = queue.pop() {
            let node = &self.chunks.nodes[i];
            if let Some(children) = node.children {
                queue.extend(children.into_iter().filter_map(entry));
            } else if !visit(node.min) {
                break;
            }
        }
    }

    /// Bounds in chunk coordinates, inclusive. Empty terrains have no bounds.
    pub fn bounds(&self) -> Option<(ChunkCoord, ChunkCoord)> {
        self.chunks.nodes.first().map(|n| (n.min, n.max))
    }
    /// Visit at most limit occupied cells touching a closed rectangle, including both sides of seams.
    pub fn query(
        &self,
        min: [f64; 2],
        max: [f64; 2],
        limit: usize,
        mut visit: impl FnMut(ChunkCoord),
    ) {
        self.chunks.nearest(min, max, 0., limit, |c, _| visit(c));
    }
    pub fn pages(
        &self,
        coverage: &TerrainCoverage<'_>,
        input: PageInput<'_>,
    ) -> Vec<TerrainDemand> {
        let PageInput {
            cameras,
            far,
            full,
            initial,
            capacity: cap,
            failed,
            bad_full,
        } = input;
        let blocked = |k: Key| (k.level..=4).any(|level| failed.contains(&key(base(k), level)));
        let occupied_tile = |k| occupied(coverage, k);
        let mut seen = BTreeSet::new();
        let mut desired = Vec::new();
        // Admit entire sibling groups. A partial group cannot refine the cut.
        let mut request = |k: Key| {
            if blocked(k) {
                return false;
            }
            if k.level == 4 {
                if seen.len() < cap && seen.insert(k) {
                    desired.push((k, false));
                }
                return seen.contains(&k);
            }
            if !seen.contains(&parent(k)) {
                return false;
            }
            if seen.contains(&k) {
                return true;
            }
            let siblings = children(parent(k));
            let occupied = |v: &&Key| occupied_tile(**v);
            let group = siblings.iter().filter(occupied);
            if group.clone().any(|&v| blocked(v)) || group.clone().count() > cap - seen.len() {
                return false;
            }
            for &v in group {
                if seen.insert(v) {
                    desired.push((v, false));
                }
            }
            true
        };
        for &c in full {
            for level in (0..=4).rev() {
                if !request(key(c, level)) {
                    break;
                }
            }
        }
        if !initial {
            let roots = self.roots(cameras, far, cap);
            for &c in &roots {
                request(key(c, 4));
            }
            // Sorted nearest first. Only expand groups for which the view can use a finer cut.
            let base_distance = f64::from(
                coverage
                    .description()
                    .render
                    .clone()
                    .unwrap_or_default()
                    .resolve(coverage.description().cell_size)
                    .lod_base_distance,
            );
            let mut queue: VecDeque<_> = roots.into_iter().map(|c| key(c, 4)).collect();
            let mut work = 0;
            while let Some(k) = queue.pop_front() {
                if work >= cap {
                    break;
                }
                work += 1;
                if k.level == 0
                    || self.tile_distance(base(k), k.level, cameras)
                        > far.min(base_distance * (4 << k.level) as f64 * 1.2)
                {
                    continue;
                }
                for child in children(k) {
                    if occupied_tile(child) && request(child) {
                        queue.push_back(child);
                    }
                }
            }
        }
        for (k, f) in &mut desired {
            *f = k.level == 0 && full.contains(&base(*k)) && !bad_full.contains(&base(*k));
        }
        desired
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

    #[test]
    fn queries_include_diagonals_and_limit_broad_searches() {
        let d = desc(128);
        let area = StreamArea::new(&d, 480.);
        assert_eq!(
            area.bounds(),
            Some((ChunkCoord::new(0, 0), ChunkCoord::new(127, 127)))
        );
        let mut coords = BTreeSet::new();
        area.query([256.; 2], [256.; 2], 5, |c| {
            coords.insert(c);
        });
        assert_eq!(coords, desc(2).chunks.into_iter().collect());
        let mut visited = 0;
        area.query([-1e10; 2], [1e10; 2], 65, |_| {
            visited += 1;
        });
        assert_eq!(visited, 65);
        let coverage = TerrainCoverage::new(&d).unwrap();
        let leaves = [ChunkCoord::new(0, 0), ChunkCoord::new(127, 127)];
        let demand = area.pages(
            &coverage,
            PageInput {
                cameras: &[[0.; 2], [32767.; 2]],
                far: 1e10,
                full: &leaves,
                initial: false,
                capacity: 48,
                failed: &BTreeSet::new(),
                bad_full: &BTreeSet::new(),
            },
        );
        assert!(demand.len() <= 48);
        for c in leaves {
            assert!(demand.contains(&(key(c, 0), true)));
        }
        for (k, _) in &demand {
            if k.level < 4 {
                assert!(demand.iter().any(|(v, _)| *v == parent(*k)));
                for sibling in children(parent(*k)) {
                    assert!(demand.iter().any(|(v, _)| *v == sibling));
                }
            }
        }
    }

    #[test]
    fn ray_order_and_range_count_are_sparse_signed_and_closed() {
        let mut d = desc(0);
        d.chunks = [-32767, -10, 0, 1, 300, 32767]
            .map(|x| ChunkCoord::new(x, -2))
            .to_vec();
        let area = StreamArea::new(&d, 300.);
        let mut hits = Vec::new();
        area.visit_ray([10000000., -300.], [-1., 0.], 20000000., |c| {
            hits.push(c.x);
            hits.len() < 3
        });
        assert_eq!(hits, [32767, 300, 1]);
        let mut edges = Vec::new();
        area.visit_ray([256., -256.], [0., 0.], 5., |c| {
            edges.push(c.x);
            true
        });
        edges.sort();
        assert_eq!(edges, [0, 1]);
        assert_eq!(
            area.count_in(ChunkCoord::new(-10, -2), ChunkCoord::new(300, 0)),
            4
        );
        assert_eq!(
            area.count_in(ChunkCoord::new(-10, -1), ChunkCoord::new(300, 0)),
            0
        );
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
    fn terrain_motion_distinguishes_full_capacity_from_truncation() {
        let limit = engine_physics::MAX_TERRAIN_BODIES;
        for count in [limit, limit + 1, limit + 128] {
            let mut d = desc(65);
            d.chunks.truncate(count);
            let area = StreamArea::new(&d, 480.);
            let bounds = WorldBounds {
                min: DVec3::ZERO,
                max: DVec3::splat(20_000.),
            };
            let plan = area.plan(&PlanInput {
                cameras: &[],
                origins: &[[0.; 3]],
                moving: Some(&[(bounds, Vec3::ZERO)]),
                capacity: 48,
                loaded_full: &|_| false,
                loaded_bodies: &BTreeSet::new(),
            });
            assert_eq!(plan.under_count, count.min(limit + 1));
        }
    }

    #[test]
    fn terrain_motion_mask_filters_controller_sweeps_without_hiding_camera_demand() {
        let area = StreamArea::new(&desc(16), 480.);
        let bounds = WorldBounds {
            min: DVec3::splat(2590.),
            max: DVec3::splat(2591.),
        };
        let sweep = engine_physics::query::TerrainMotion {
            bounds,
            velocity: Vec3::ZERO,
            mask: 1 << 4,
            dynamic: false,
            held: true,
        };
        let plan = area.plan_with_layers(
            &[[10., 10.]],
            &[([0.; 3], 1), ([768., 0., 0.], 4)],
            &[sweep],
            16,
            &|_| false,
            &BTreeSet::new(),
        );
        assert!(plan.bodies.contains(&ChunkCoord::new(0, 0)));
        assert!(plan.bodies.contains(&ChunkCoord::new(7, 10)));
        assert!(!plan.bodies.contains(&ChunkCoord::new(10, 10)));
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
    fn legacy_capacity_does_not_allocate_one_slot_per_sparse_chunk() {
        let mut d = desc(32);
        for c in &mut d.chunks {
            c.x *= 64;
            c.z *= 64;
        }
        let area = StreamArea::new(&d, 4608.);
        assert_eq!(area.legacy_capacity(), 1);
    }

    #[test]
    fn regional_queries_visit_only_local_nodes_and_bound_a_world_sized_radius() {
        for side in [32, 64, 128] {
            for stride in [1, 2] {
                let mut d = desc(side);
                for c in &mut d.chunks {
                    c.x *= stride;
                    c.z *= stride;
                }
                let area = StreamArea::new(&d, 480.);
                let eye = [5248.; 2];
                let local = area.chunks.nearest(eye, eye, 864., 128, |_, _| {});
                let wide = area.chunks.nearest(eye, eye, 1e12, 32, |_, _| {});
                assert!(local < 256 && wide < 150, "{side}/{stride}: {local}/{wide}");
                let other = area.roots(&[eye, [128.; 2]], 1024., 32);
                assert!(
                    other.contains(&ChunkCoord::new(0, 0))
                        && other.contains(&ChunkCoord::new(16, 16))
                );
            }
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
