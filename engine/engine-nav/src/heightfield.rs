use std::collections::{HashMap, VecDeque};

use glam::{Vec2, Vec3};

use crate::{BakeError, ConvexVolume, NavConfig, Triangle};

/// Максимальное число XZ-ячеек сетки.
pub const MAX_GRID_CELLS: usize = 4096 * 4096;
/// Максимальное число растеризованных поверхностей.
pub const MAX_SPANS: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

#[derive(Clone, Copy, Debug)]
struct RasterSpan {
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
}

impl Heightfield {
    pub fn rasterize(triangles: &[Triangle], config: NavConfig) -> Result<Self, BakeError> {
        config.validate()?;
        if triangles.is_empty() {
            return Err(BakeError::EmptyGeometry);
        }
        if triangles.iter().any(|triangle| !triangle.is_finite()) {
            return Err(BakeError::InvalidGeometry);
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for triangle in triangles {
            min = min.min(triangle.a).min(triangle.b).min(triangle.c);
            max = max.max(triangle.a).max(triangle.b).max(triangle.c);
        }
        let width = grid_extent(max.x - min.x, config.cell_size)?;
        let depth = grid_extent(max.z - min.z, config.cell_size)?;
        let cell_count = width.checked_mul(depth).ok_or(BakeError::GridTooLarge)?;
        if width > 4096 || depth > 4096 || cell_count > MAX_GRID_CELLS {
            return Err(BakeError::GridTooLarge);
        }

        let mut candidate_count = 0usize;
        for triangle in triangles {
            let (x0, x1, z0, z1) =
                triangle_cell_range(*triangle, min, config.cell_size, width, depth);
            let cells = (x1 - x0 + 1)
                .checked_mul(z1 - z0 + 1)
                .ok_or(BakeError::SpanBudgetExceeded)?;
            candidate_count = candidate_count
                .checked_add(cells)
                .ok_or(BakeError::SpanBudgetExceeded)?;
            if candidate_count > MAX_SPANS {
                return Err(BakeError::SpanBudgetExceeded);
            }
        }

        let mut cells: HashMap<usize, Vec<RasterSpan>> = HashMap::new();
        let walkable_threshold = config.max_slope.to_radians().cos();
        let height_tolerance = config.cell_height * 0.51;
        let mut span_count = 0usize;
        for triangle in triangles {
            let (x0, x1, z0, z1) =
                triangle_cell_range(*triangle, min, config.cell_size, width, depth);
            let normal = triangle.normal();
            let walkable = normal.y.abs() >= walkable_threshold;
            let points = [
                Vec2::new(triangle.a.x, triangle.a.z),
                Vec2::new(triangle.b.x, triangle.b.z),
                Vec2::new(triangle.c.x, triangle.c.z),
            ];
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let cell_min = Vec2::new(
                        min.x + x as f32 * config.cell_size,
                        min.z + z as f32 * config.cell_size,
                    );
                    let cell_max = cell_min + Vec2::splat(config.cell_size);
                    if !triangle_intersects_rect(points, cell_min, cell_max) {
                        continue;
                    }
                    let center = (cell_min + cell_max) * 0.5;
                    let Some(weights) = closest_barycentric(center, points) else {
                        continue;
                    };
                    let floor = triangle.a.y * weights.x
                        + triangle.b.y * weights.y
                        + triangle.c.y * weights.z;
                    if !floor.is_finite() {
                        return Err(BakeError::InvalidGeometry);
                    }
                    let key = z * width + x;
                    let spans = cells.entry(key).or_default();
                    if let Some(existing) = spans
                        .iter_mut()
                        .find(|span| (span.floor - floor).abs() <= height_tolerance)
                    {
                        existing.walkable |= walkable;
                        existing.floor = existing.floor.min(floor);
                    } else {
                        span_count += 1;
                        if span_count > MAX_SPANS {
                            return Err(BakeError::SpanBudgetExceeded);
                        }
                        spans.push(RasterSpan { floor, walkable });
                    }
                }
            }
        }
        for spans in cells.values_mut() {
            spans.sort_by(|left, right| left.floor.total_cmp(&right.floor));
        }
        Ok(Self {
            bounds: Bounds { min, max },
            width,
            depth,
            cell_size: config.cell_size,
            cell_height: config.cell_height,
            cells,
        })
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.width, self.depth)
    }

    /// Высоты всех растеризованных поверхностей ячейки, включая отброшенные фильтрами.
    pub(crate) fn floors_at(&self, x: usize, z: usize) -> impl Iterator<Item = f32> + '_ {
        let key = z * self.width + x;
        let spans = (x < self.width && z < self.depth)
            .then(|| self.cells.get(&key))
            .flatten();
        spans.into_iter().flatten().map(|span| span.floor)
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
                let above = spans.get(index + 1).map(|next| next.floor - span.floor);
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
                compact.push(CompactSpan { floor: span.floor });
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

fn triangle_cell_range(
    triangle: Triangle,
    bounds_min: Vec3,
    cell_size: f32,
    width: usize,
    depth: usize,
) -> (usize, usize, usize, usize) {
    let min_x = triangle.a.x.min(triangle.b.x).min(triangle.c.x);
    let max_x = triangle.a.x.max(triangle.b.x).max(triangle.c.x);
    let min_z = triangle.a.z.min(triangle.b.z).min(triangle.c.z);
    let max_z = triangle.a.z.max(triangle.b.z).max(triangle.c.z);
    let x0 = (((min_x - bounds_min.x) / cell_size).floor() as isize).clamp(0, width as isize - 1);
    let x1 = (((max_x - bounds_min.x) / cell_size).floor() as isize).clamp(0, width as isize - 1);
    let z0 = (((min_z - bounds_min.z) / cell_size).floor() as isize).clamp(0, depth as isize - 1);
    let z1 = (((max_z - bounds_min.z) / cell_size).floor() as isize).clamp(0, depth as isize - 1);
    (x0 as usize, x1 as usize, z0 as usize, z1 as usize)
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
        tri_max >= rect_min && rect_max >= tri_min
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
    let keys: Vec<usize> = cells.keys().copied().collect();
    let mut removals = Vec::new();
    for key in keys {
        let x = key % width;
        let z = key / width;
        let neighbors = [
            x.checked_sub(1).map(|nx| z * width + nx),
            (x + 1 < width).then_some(z * width + x + 1),
            z.checked_sub(1).map(|nz| nz * width + x),
            (z + 1 < depth).then_some((z + 1) * width + x),
        ];
        let spans = cells.get(&key).cloned().unwrap_or_default();
        let mut keep = Vec::new();
        for span in spans {
            let connected = neighbors.iter().all(|neighbor| {
                neighbor
                    .and_then(|neighbor| cells.get(&neighbor))
                    .is_some_and(|other| {
                        other
                            .iter()
                            .any(|other_span| (other_span.floor - span.floor).abs() <= max_climb)
                    })
            });
            if connected {
                keep.push(span);
            }
        }
        if keep.is_empty() {
            removals.push(key);
        } else {
            cells.insert(key, keep);
        }
    }
    for key in removals {
        cells.remove(&key);
    }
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
