use std::collections::{HashMap, VecDeque};

use glam::swizzles::Vec3Swizzles;
use glam::{Vec2, Vec3};

use crate::{BakeError, BakeInput, ConvexVolume, NavConfig, Triangle};

/// Максимальное число XZ-ячеек сетки.
pub const MAX_GRID_CELLS: usize = 4096 * 4096;
/// Максимальное число растеризованных поверхностей.
pub const MAX_SPANS: usize = 16 * 1024 * 1024;
/// Доля клетки, на которую расширяется клетка при проверке непроходимого треугольника: стена,
/// лежащая точно на границе клеток, занимает обе соседние клетки.
const OBSTACLE_MARGIN: f32 = 1.0e-3;

#[derive(Clone, Copy, Debug)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

/// Занятый геометрией интервал высот внутри клетки. `floor` — высота, на которой стоит агент,
/// либо верх препятствия.
#[derive(Clone, Copy, Debug)]
struct RasterSpan {
    bottom: f32,
    floor: f32,
    walkable: bool,
}

/// Разреженный heightfield с поверхностями, сгруппированными по XZ-ячейкам.
#[derive(Clone, Debug)]
pub struct Heightfield {
    bounds: Bounds,
    width: usize,
    depth: usize,
    cell_size: f32,
    cell_height: f32,
    cells: HashMap<usize, Vec<RasterSpan>>,
}

#[derive(Clone, Copy, Debug)]
struct CompactSpan {
    floor: f32,
    /// Низ следующего препятствия; бесконечность, если сверху ничего нет.
    ceiling: f32,
}

/// Компактные проходимые spans после фильтров, статических исключений и эрозии.
#[derive(Clone, Debug)]
pub struct CompactHeightfield {
    bounds: Bounds,
    width: usize,
    depth: usize,
    cell_size: f32,
    cells: HashMap<usize, Vec<CompactSpan>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CompactSpanRecord {
    pub cell_x: usize,
    pub cell_z: usize,
    pub floor: f32,
    pub ceiling: f32,
}

/// Треугольник и признак, что уклон его поверхности проходим.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlopedTriangle {
    pub triangle: Triangle,
    pub walkable: bool,
}

impl SlopedTriangle {
    pub fn new(triangle: Triangle, config: NavConfig) -> Self {
        Self {
            triangle,
            walkable: triangle.normal().y.abs() >= config.max_slope.to_radians().cos(),
        }
    }
}

impl Heightfield {
    pub fn rasterize(triangles: &[Triangle], config: NavConfig) -> Result<Self, BakeError> {
        let input = BakeInput {
            triangles,
            ..BakeInput::default()
        };
        Self::rasterize_input(input, config, &|| false)
    }

    /// Растеризует поверхности и выпуклые тела. Проходимый треугольник даёт высоту у центра
    /// клетки, непроходимый — препятствие от нижней до верхней точки внутри клетки, тело — один
    /// сплошной интервал. Пересекающиеся интервалы клетки сливаются.
    pub(crate) fn rasterize_input(
        input: BakeInput<'_>,
        config: NavConfig,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, BakeError> {
        config.validate()?;
        let all_triangles = || input.triangles.iter().chain(input.solids.iter().flatten());
        if all_triangles().next().is_none() {
            return Err(BakeError::EmptyGeometry);
        }
        if all_triangles().any(|triangle| !triangle.is_finite()) {
            return Err(BakeError::InvalidGeometry);
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for triangle in all_triangles() {
            min = min.min(triangle.a).min(triangle.b).min(triangle.c);
            max = max.max(triangle.a).max(triangle.b).max(triangle.c);
        }
        let width = grid_extent(max.x - min.x, config.cell_size)?;
        let depth = grid_extent(max.z - min.z, config.cell_size)?;
        let cell_count = width.checked_mul(depth).ok_or(BakeError::GridTooLarge)?;
        if width > 4096 || depth > 4096 || cell_count > MAX_GRID_CELLS {
            return Err(BakeError::GridTooLarge);
        }

        let grid = RasterGrid {
            min,
            width,
            depth,
            cell_size: config.cell_size,
        };
        let mark = |triangle: &Triangle| SlopedTriangle::new(*triangle, config);
        let solids: Vec<Vec<SlopedTriangle>> = input
            .solids
            .iter()
            .map(|solid| solid.iter().map(mark).collect())
            .collect();
        let surfaces: Vec<SlopedTriangle> = input.triangles.iter().map(mark).collect();
        let mut raster = Rasterizer::new(grid, max, config);
        raster.check(&surfaces)?;
        for solid in &solids {
            raster.check(solid)?;
        }
        raster.surfaces(&surfaces, cancelled)?;
        for solid in &solids {
            raster.solid(solid, cancelled)?;
        }
        Ok(raster.finish())
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.width, self.depth)
    }

    pub fn rasterized_span_count(&self) -> usize {
        self.cells.values().map(Vec::len).sum()
    }

    pub fn compact(
        &self,
        exclusions: &[ConvexVolume],
        config: NavConfig,
    ) -> Result<CompactHeightfield, BakeError> {
        config.validate()?;
        for volume in exclusions {
            volume.validate()?;
        }
        let mut cells = HashMap::new();
        let max_climb = config.max_climb;
        let min_clearance = config.agent_height;
        for (&key, spans) in &self.cells {
            let mut compact = Vec::new();
            let mut previous_walkable = None;
            for (index, span) in spans.iter().enumerate() {
                let low_hanging = !span.walkable
                    && previous_walkable.is_some_and(|floor: f32| span.floor - floor <= max_climb);
                if !span.walkable && !low_hanging {
                    continue;
                }
                previous_walkable = Some(span.floor);
                let above = spans.get(index + 1).map(|next| next.bottom - span.floor);
                let clearance = above.unwrap_or(f32::INFINITY);
                if clearance + self.cell_height * 0.51 < min_clearance {
                    continue;
                }
                if exclusions.iter().any(|volume| {
                    span_is_excluded(
                        volume,
                        self.cell_center(key),
                        span.floor,
                        config.agent_height,
                    )
                }) {
                    continue;
                }
                compact.push(CompactSpan {
                    floor: span.floor,
                    ceiling: span.floor + clearance,
                });
            }
            if !compact.is_empty() {
                compact.sort_by(|left, right| left.floor.total_cmp(&right.floor));
                cells.insert(key, compact);
            }
        }
        filter_ledges(&mut cells, self.width, self.depth, max_climb);
        erode(
            &mut cells,
            self.width,
            self.depth,
            self.cell_size,
            config.agent_radius,
            max_climb,
        );
        cells.retain(|_, spans| !spans.is_empty());
        Ok(CompactHeightfield {
            bounds: self.bounds,
            width: self.width,
            depth: self.depth,
            cell_size: self.cell_size,
            cells,
        })
    }

    fn cell_center(&self, key: usize) -> Vec2 {
        let x = key % self.width;
        let z = key / self.width;
        Vec2::new(
            self.bounds.min.x + (x as f32 + 0.5) * self.cell_size,
            self.bounds.min.z + (z as f32 + 0.5) * self.cell_size,
        )
    }
}

impl CompactHeightfield {
    pub fn dimensions(&self) -> (usize, usize) {
        (self.width, self.depth)
    }

    pub fn walkable_span_count(&self) -> usize {
        self.cells.values().map(Vec::len).sum()
    }

    pub fn has_walkable_height(&self, x: f32, z: f32, y: f32, tolerance: f32) -> bool {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || tolerance < 0.0 {
            return false;
        }
        let ix = ((x - self.bounds.min.x) / self.cell_size).floor() as isize;
        let iz = ((z - self.bounds.min.z) / self.cell_size).floor() as isize;
        if ix < 0 || iz < 0 || ix as usize >= self.width || iz as usize >= self.depth {
            return false;
        }
        self.cells
            .get(&(iz as usize * self.width + ix as usize))
            .is_some_and(|spans| spans.iter().any(|span| (span.floor - y).abs() <= tolerance))
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        (self.bounds.min, self.bounds.max)
    }

    pub(crate) fn cell_size(&self) -> f32 {
        self.cell_size
    }

    pub(crate) fn records(&self) -> Vec<CompactSpanRecord> {
        let mut keys: Vec<usize> = self.cells.keys().copied().collect();
        keys.sort_unstable();
        keys.into_iter()
            .flat_map(|key| {
                self.cells[&key].iter().map(move |span| CompactSpanRecord {
                    cell_x: key % self.width,
                    cell_z: key / self.width,
                    floor: span.floor,
                    ceiling: span.ceiling,
                })
            })
            .collect()
    }

    pub(crate) fn world_at_cell_corner(&self, x: usize, z: usize) -> Vec2 {
        Vec2::new(
            self.bounds.min.x + x as f32 * self.cell_size,
            self.bounds.min.z + z as f32 * self.cell_size,
        )
    }
}

fn grid_extent(size: f32, cell_size: f32) -> Result<usize, BakeError> {
    let extent = (size / cell_size).ceil();
    if !extent.is_finite() || extent < 0.0 || extent > 4096.0 {
        return Err(BakeError::GridTooLarge);
    }
    Ok((extent as usize).max(1))
}

/// Сетка клеток, по которой растеризуются треугольники.
#[derive(Clone, Copy)]
struct RasterGrid {
    min: Vec3,
    width: usize,
    depth: usize,
    cell_size: f32,
}

impl RasterGrid {
    /// Клетки, которых касается описанный прямоугольник треугольника, включая границы.
    fn triangle_range(self, triangle: Triangle) -> (usize, usize, usize, usize) {
        let low = triangle.a.min(triangle.b).min(triangle.c) - self.min;
        let high = triangle.a.max(triangle.b).max(triangle.c) - self.min;
        let cell = |value: f32, margin: f32, count: usize| {
            ((value / self.cell_size + margin).floor() as isize).clamp(0, count as isize - 1)
                as usize
        };
        (
            cell(low.x, -OBSTACLE_MARGIN, self.width),
            cell(high.x, OBSTACLE_MARGIN, self.width),
            cell(low.z, -OBSTACLE_MARGIN, self.depth),
            cell(high.z, OBSTACLE_MARGIN, self.depth),
        )
    }

    fn for_each_cell(self, triangle: Triangle, mut visit: impl FnMut(usize, Vec2, Vec2)) {
        let (x0, x1, z0, z1) = self.triangle_range(triangle);
        for z in z0..=z1 {
            for x in x0..=x1 {
                let cell_min = Vec2::new(
                    self.min.x + x as f32 * self.cell_size,
                    self.min.z + z as f32 * self.cell_size,
                );
                visit(
                    z * self.width + x,
                    cell_min,
                    cell_min + Vec2::splat(self.cell_size),
                );
            }
        }
    }

    /// Клетки, с которыми проекция треугольника пересекается по площади.
    fn for_each_overlapped_cell(
        self,
        triangle: Triangle,
        mut visit: impl FnMut(usize, Vec2, Vec2),
    ) {
        let points = [triangle.a, triangle.b, triangle.c].map(|point| point.xz());
        self.for_each_cell(triangle, |key, cell_min, cell_max| {
            if triangle_intersects_rect(points, cell_min, cell_max) {
                visit(key, cell_min, cell_max);
            }
        });
    }

    /// Клетки, которых треугольник касается хотя бы границей, с интервалом его высот внутри клетки.
    /// Проекция вертикального треугольника вырождена в отрезок, поэтому площадь не проверяется.
    fn for_each_touched_cell(self, triangle: Triangle, mut visit: impl FnMut(usize, f32, f32)) {
        let margin = Vec2::splat(self.cell_size * OBSTACLE_MARGIN);
        self.for_each_cell(triangle, |key, cell_min, cell_max| {
            if let Some((low, high)) =
                clipped_height_range(triangle, cell_min - margin, cell_max + margin)
            {
                visit(key, low, high);
            }
        });
    }
}

/// Высота поверхности в точке треугольника, ближайшей к `point` в плоскости XZ.
fn surface_height(triangle: Triangle, point: Vec2) -> Option<f32> {
    let planar = [triangle.a, triangle.b, triangle.c].map(|point| point.xz());
    let weights = closest_barycentric(point, planar)?;
    Some(triangle.a.y * weights.x + triangle.b.y * weights.y + triangle.c.y * weights.z)
}

/// Наименьшая и наибольшая высота части треугольника внутри вертикального столба клетки.
fn clipped_height_range(triangle: Triangle, min: Vec2, max: Vec2) -> Option<(f32, f32)> {
    // Отсечение четырьмя плоскостями добавляет к трём вершинам не больше четырёх.
    let mut points = [Vec3::ZERO; 8];
    points[..3].copy_from_slice(&[triangle.a, triangle.b, triangle.c]);
    let mut count = 3;
    let planes: [fn(Vec3, Vec2, Vec2) -> f32; 4] = [
        |point, min, _| point.x - min.x,
        |point, _, max| max.x - point.x,
        |point, min, _| point.z - min.y,
        |point, _, max| max.y - point.z,
    ];
    for plane in planes {
        let mut clipped = [Vec3::ZERO; 8];
        let mut clipped_count = 0;
        for index in 0..count {
            let current = points[index];
            let next = points[(index + 1) % count];
            let current_side = plane(current, min, max);
            let next_side = plane(next, min, max);
            if current_side >= 0.0 {
                clipped[clipped_count] = current;
                clipped_count += 1;
            }
            if (current_side >= 0.0) != (next_side >= 0.0) {
                clipped[clipped_count] =
                    current.lerp(next, current_side / (current_side - next_side));
                clipped_count += 1;
            }
        }
        if clipped_count == 0 {
            return None;
        }
        points = clipped;
        count = clipped_count;
    }
    let heights = points[..count].iter().map(|point| point.y);
    Some((
        heights.clone().fold(f32::INFINITY, f32::min),
        heights.fold(f32::NEG_INFINITY, f32::max),
    ))
}

/// Сливает пересекающиеся и касающиеся интервалы клетки. Слитый интервал проходим, если над одной
/// из его проходимых поверхностей геометрия поднимается не выше `max_climb`; агент стоит на самой
/// высокой такой поверхности. Результат не зависит от порядка интервалов.
fn merge_spans(spans: &mut Vec<RasterSpan>, tolerance: f32, max_climb: f32) {
    spans.sort_by(|left, right| {
        left.bottom
            .total_cmp(&right.bottom)
            .then(left.floor.total_cmp(&right.floor))
    });
    let mut merged = Vec::with_capacity(1);
    let mut start = 0;
    while start < spans.len() {
        let mut top = spans[start].floor;
        let mut end = start + 1;
        while end < spans.len() && spans[end].bottom <= top + tolerance {
            top = top.max(spans[end].floor);
            end += 1;
        }
        let surface = spans[start..end]
            .iter()
            .filter(|span| span.walkable && top - span.floor <= max_climb)
            .map(|span| span.floor)
            .max_by(f32::total_cmp);
        merged.push(RasterSpan {
            bottom: spans[start].bottom,
            floor: surface.unwrap_or(top),
            walkable: surface.is_some(),
        });
        start = end;
    }
    *spans = merged;
}

fn triangle_intersects_rect(points: [Vec2; 3], min: Vec2, max: Vec2) -> bool {
    let rect = [min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)];
    let axes = [
        Vec2::X,
        Vec2::Y,
        (points[1] - points[0]).perp(),
        (points[2] - points[1]).perp(),
        (points[0] - points[2]).perp(),
    ];
    axes.iter().all(|axis| {
        let tri_min = points
            .iter()
            .map(|point| point.dot(*axis))
            .fold(f32::INFINITY, f32::min);
        let tri_max = points
            .iter()
            .map(|point| point.dot(*axis))
            .fold(f32::NEG_INFINITY, f32::max);
        let rect_min = rect
            .iter()
            .map(|point| point.dot(*axis))
            .fold(f32::INFINITY, f32::min);
        let rect_max = rect
            .iter()
            .map(|point| point.dot(*axis))
            .fold(f32::NEG_INFINITY, f32::max);
        // Строгое пересечение: треугольник, лежащий на границе клетки, её не занимает.
        tri_max > rect_min && rect_max > tri_min
    })
}

fn closest_barycentric(point: Vec2, triangle: [Vec2; 3]) -> Option<Vec3> {
    let [a, b, c] = triangle;
    let v0 = b - a;
    let v1 = c - a;
    let v2 = point - a;
    let d00 = v0.dot(v0);
    let d01 = v0.dot(v1);
    let d11 = v1.dot(v1);
    let d20 = v2.dot(v0);
    let d21 = v2.dot(v1);
    let denominator = d00 * d11 - d01 * d01;
    if denominator.abs() < 1.0e-10 {
        return None;
    }
    let v = (d11 * d20 - d01 * d21) / denominator;
    let w = (d00 * d21 - d01 * d20) / denominator;
    let u = 1.0 - v - w;
    if u >= 0.0 && v >= 0.0 && w >= 0.0 {
        return Some(Vec3::new(u, v, w));
    }
    let candidates = [
        closest_segment_barycentric(point, a, b, Vec3::X, Vec3::Y),
        closest_segment_barycentric(point, b, c, Vec3::Y, Vec3::Z),
        closest_segment_barycentric(point, c, a, Vec3::Z, Vec3::X),
    ];
    candidates.into_iter().min_by(|left, right| {
        barycentric_distance(point, triangle, *left)
            .total_cmp(&barycentric_distance(point, triangle, *right))
    })
}

fn closest_segment_barycentric(
    point: Vec2,
    a: Vec2,
    b: Vec2,
    basis_a: Vec3,
    basis_b: Vec3,
) -> Vec3 {
    let segment = b - a;
    let t = if segment.length_squared() > 0.0 {
        ((point - a).dot(segment) / segment.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    basis_a * (1.0 - t) + basis_b * t
}

fn barycentric_distance(point: Vec2, triangle: [Vec2; 3], weights: Vec3) -> f32 {
    let closest = triangle[0] * weights.x + triangle[1] * weights.y + triangle[2] * weights.z;
    point.distance_squared(closest)
}

fn span_is_excluded(volume: &ConvexVolume, point: Vec2, floor: f32, agent_height: f32) -> bool {
    if floor < volume.min_y - agent_height || floor > volume.max_y {
        return false;
    }
    let padding_squared = volume.padding * volume.padding;
    let mut positive_cross = false;
    let mut negative_cross = false;
    let mut min_distance_squared = f32::INFINITY;
    for index in 0..volume.vertices.len() {
        let a = volume.vertices[index];
        let b = volume.vertices[(index + 1) % volume.vertices.len()];
        let cross = (b - a).perp_dot(point - a);
        positive_cross |= cross > 0.0;
        negative_cross |= cross < 0.0;
        min_distance_squared = min_distance_squared.min(distance_to_segment_squared(point, a, b));
    }
    (!positive_cross || !negative_cross) || min_distance_squared <= padding_squared
}

fn distance_to_segment_squared(point: Vec2, a: Vec2, b: Vec2) -> f32 {
    let segment = b - a;
    let t = if segment.length_squared() > 0.0 {
        ((point - a).dot(segment) / segment.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    point.distance_squared(a + segment * t)
}

fn filter_ledges(
    cells: &mut HashMap<usize, Vec<CompactSpan>>,
    width: usize,
    depth: usize,
    max_climb: f32,
) {
    // Решения принимаются по исходному снимку, иначе результат зависел бы от порядка обхода HashMap.
    let kept: Vec<(usize, Vec<CompactSpan>)> = cells
        .iter()
        .filter_map(|(&key, spans)| {
            let x = key % width;
            let z = key / width;
            let neighbors = [
                x.checked_sub(1).map(|nx| z * width + nx),
                (x + 1 < width).then_some(z * width + x + 1),
                z.checked_sub(1).map(|nz| nz * width + x),
                (z + 1 < depth).then_some((z + 1) * width + x),
            ];
            let keep: Vec<CompactSpan> = spans
                .iter()
                .copied()
                .filter(|span| {
                    neighbors.iter().all(|neighbor| {
                        neighbor
                            .and_then(|neighbor| cells.get(&neighbor))
                            .is_some_and(|other| {
                                other.iter().any(|other_span| {
                                    (other_span.floor - span.floor).abs() <= max_climb
                                })
                            })
                    })
                })
                .collect();
            (!keep.is_empty()).then_some((key, keep))
        })
        .collect();
    cells.clear();
    cells.extend(kept);
}

fn erode(
    cells: &mut HashMap<usize, Vec<CompactSpan>>,
    width: usize,
    depth: usize,
    cell_size: f32,
    radius: f32,
    max_climb: f32,
) {
    if radius <= 0.0 || cells.is_empty() {
        return;
    }
    let mut nodes = Vec::new();
    let mut index = HashMap::new();
    for (&key, spans) in cells.iter() {
        for (span_index, span) in spans.iter().enumerate() {
            index.insert((key, span_index), nodes.len());
            nodes.push((key, span_index, span.floor));
        }
    }
    let mut distances = vec![u32::MAX; nodes.len()];
    let mut queue = VecDeque::new();
    for (node_index, &(key, _, floor)) in nodes.iter().enumerate() {
        let x = key % width;
        let z = key / width;
        let neighbors = [
            x.checked_sub(1).map(|nx| z * width + nx),
            (x + 1 < width).then_some(z * width + x + 1),
            z.checked_sub(1).map(|nz| nz * width + x),
            (z + 1 < depth).then_some((z + 1) * width + x),
        ];
        let boundary = neighbors.iter().any(|neighbor| {
            neighbor
                .and_then(|neighbor| cells.get(&neighbor))
                .is_none_or(|other| {
                    !other
                        .iter()
                        .any(|other_span| (other_span.floor - floor).abs() <= max_climb)
                })
        });
        if boundary {
            distances[node_index] = 0;
            queue.push_back(node_index);
        }
    }
    while let Some(node_index) = queue.pop_front() {
        let (key, _, floor) = nodes[node_index];
        let x = key % width;
        let z = key / width;
        let neighbors = [
            x.checked_sub(1).map(|nx| z * width + nx),
            (x + 1 < width).then_some(z * width + x + 1),
            z.checked_sub(1).map(|nz| nz * width + x),
            (z + 1 < depth).then_some((z + 1) * width + x),
        ];
        for neighbor in neighbors.into_iter().flatten() {
            let Some(other_spans) = cells.get(&neighbor) else {
                continue;
            };
            for (other_index, other_span) in other_spans.iter().enumerate() {
                if (other_span.floor - floor).abs() > max_climb {
                    continue;
                }
                let Some(&next_node) = index.get(&(neighbor, other_index)) else {
                    continue;
                };
                if distances[next_node] == u32::MAX {
                    distances[next_node] = distances[node_index].saturating_add(1);
                    queue.push_back(next_node);
                }
            }
        }
    }
    let required_cells = radius / cell_size;
    for (&key, spans) in cells.iter_mut() {
        let mut span_index = 0;
        spans.retain(|_| {
            let keep = index
                .get(&(key, span_index))
                .is_some_and(|&node| distances[node] as f32 >= required_cells.ceil());
            span_index += 1;
            keep
        });
    }
}

/// One heightfield across all blocks of a layer. The span budget is cumulative.
pub(crate) struct Rasterizer {
    grid: RasterGrid,
    max: Vec3,
    config: NavConfig,
    candidates: usize,
    cells: HashMap<usize, Vec<RasterSpan>>,
}

impl Rasterizer {
    fn new(grid: RasterGrid, max: Vec3, config: NavConfig) -> Self {
        Self {
            grid,
            max,
            config,
            candidates: 0,
            cells: HashMap::new(),
        }
    }

    pub(crate) fn window(min: Vec2, side: usize, config: NavConfig) -> Self {
        let grid = RasterGrid {
            min: Vec3::new(min.x, 0.0, min.y),
            width: side,
            depth: side,
            cell_size: config.cell_size,
        };
        let size = side as f32 * config.cell_size;
        let max = grid.min + Vec3::new(size, 0.0, size);
        Self::new(grid, max, config)
    }

    pub(crate) fn check(&mut self, triangles: &[SlopedTriangle]) -> Result<(), BakeError> {
        for sloped in triangles {
            let (x0, x1, z0, z1) = self.grid.triangle_range(sloped.triangle);
            let cells = (x1 - x0 + 1)
                .checked_mul(z1 - z0 + 1)
                .ok_or(BakeError::SpanBudgetExceeded)?;
            self.candidates = self
                .candidates
                .checked_add(cells)
                .ok_or(BakeError::SpanBudgetExceeded)?;
            if self.candidates > MAX_SPANS {
                return Err(BakeError::SpanBudgetExceeded);
            }
        }

        Ok(())
    }

    pub(crate) fn surfaces(
        &mut self,
        surfaces: &[SlopedTriangle],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), BakeError> {
        let grid = self.grid;
        let cells = &mut self.cells;
        for SlopedTriangle { triangle, walkable } in surfaces {
            if cancelled() {
                return Err(BakeError::Cancelled);
            }
            if *walkable {
                grid.for_each_overlapped_cell(*triangle, |key, cell_min, cell_max| {
                    let Some(floor) = surface_height(*triangle, (cell_min + cell_max) * 0.5) else {
                        return;
                    };
                    let bottom = clipped_height_range(*triangle, cell_min, cell_max)
                        .map_or(floor, |(low, _)| low.min(floor));
                    cells.entry(key).or_default().push(RasterSpan {
                        bottom,
                        floor,
                        walkable: true,
                    });
                });
            } else {
                grid.for_each_touched_cell(*triangle, |key, low, high| {
                    cells.entry(key).or_default().push(RasterSpan {
                        bottom: low,
                        floor: high,
                        walkable: false,
                    });
                });
            }
        }
        Ok(())
    }

    pub(crate) fn solid(
        &mut self,
        solid: &[SlopedTriangle],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), BakeError> {
        let grid = self.grid;
        let cells = &mut self.cells;
        if cancelled() {
            return Err(BakeError::Cancelled);
        }
        let mut columns = HashMap::<usize, (f32, f32)>::new();
        for SlopedTriangle { triangle, walkable } in solid {
            if cancelled() {
                return Err(BakeError::Cancelled);
            }
            grid.for_each_overlapped_cell(*triangle, |key, cell_min, cell_max| {
                let Some((low, high)) = clipped_height_range(*triangle, cell_min, cell_max) else {
                    return;
                };
                let column = columns.entry(key).or_insert((low, high));
                column.0 = column.0.min(low);
                column.1 = column.1.max(high);
                if *walkable
                    && let Some(floor) = surface_height(*triangle, (cell_min + cell_max) * 0.5)
                {
                    cells.entry(key).or_default().push(RasterSpan {
                        bottom: floor,
                        floor,
                        walkable: true,
                    });
                }
            });
        }
        for (key, (bottom, floor)) in columns {
            cells.entry(key).or_default().push(RasterSpan {
                bottom,
                floor,
                walkable: false,
            });
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Heightfield {
        let Self {
            grid,
            max,
            config,
            mut cells,
            ..
        } = self;
        for spans in cells.values_mut() {
            merge_spans(spans, config.cell_height * 0.51, config.max_climb);
        }
        Heightfield {
            bounds: Bounds { min: grid.min, max },
            width: grid.width,
            depth: grid.depth,
            cell_size: config.cell_size,
            cell_height: config.cell_height,
            cells,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_cell_extent_over_budget_before_surface_storage() {
        let triangles = [
            Triangle::new(
                Vec3::ZERO,
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 1.0),
            ),
            Triangle::new(
                Vec3::ZERO,
                Vec3::new(1.0, 0.0, 1.0),
                Vec3::new(0.0, 0.0, 1.0),
            ),
        ];
        let config = NavConfig {
            cell_size: 0.0001,
            ..NavConfig::default()
        };
        assert_eq!(
            Heightfield::rasterize(&triangles, config).unwrap_err(),
            BakeError::GridTooLarge
        );
    }

    #[test]
    fn rejects_span_budget_before_surface_storage() {
        let triangle = Triangle::new(
            Vec3::ZERO,
            Vec3::new(8.0, 0.0, 0.0),
            Vec3::new(8.0, 0.0, 8.0),
        );
        let triangles = vec![triangle; 27];
        let config = NavConfig {
            cell_size: 0.01,
            ..NavConfig::default()
        };
        assert_eq!(
            Heightfield::rasterize(&triangles, config).unwrap_err(),
            BakeError::SpanBudgetExceeded
        );
    }
}
