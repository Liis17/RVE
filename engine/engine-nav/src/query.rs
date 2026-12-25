//! Запросы пути, ближайшей точки и raycast по запечённой сетке.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use glam::swizzles::Vec3Swizzles;
use glam::{Vec2, Vec3};

use crate::NavMesh;

/// Максимальное число точек пути, включая начало и конец.
pub const MAX_PATH_POINTS: usize = 256;
/// Максимальное число полигонов, раскрываемых одним поиском пути.
pub const MAX_SEARCH_NODES: usize = 65_536;

/// Наименьшая сторона корзины; у большой сетки она растёт, чтобы число корзин по оси не превысило
/// `MAX_BUCKETS_PER_AXIS`.
const BUCKET_SIZE: f32 = 4.0;
const MAX_BUCKETS_PER_AXIS: f32 = 1024.0;
const EPSILON: f32 = 1.0e-5;
const PORTAL_EPSILON: f32 = 1.0e-4;
const RAYCAST_PROBE: f32 = 1.0e-3;
const NO_PORTAL: u32 = u32::MAX;

/// Итог поиска пути.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStatus {
    /// Цель достижима, путь ведёт к ней.
    Found,
    /// Цель недостижима или вне сетки; путь ведёт к ближайшей достижимой точке.
    Partial,
}

/// Причина, по которой путь не построен.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    /// Координаты старта или цели не конечны.
    InvalidPoint,
    /// Под стартом нет сетки.
    StartOffMesh,
    /// Поиск раскрыл `MAX_SEARCH_NODES` полигонов и не выяснил, достижима ли цель.
    SearchLimit,
    /// Путь длиннее `MAX_PATH_POINTS`.
    TooManyPoints,
}

impl std::fmt::Display for PathError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidPoint => "path points must be finite",
            Self::StartOffMesh => "path start is outside the navigation mesh",
            Self::SearchLimit => "path search exceeded the polygon limit",
            Self::TooManyPoints => "path has too many points",
        })
    }
}

impl std::error::Error for PathError {}

/// Путь и его статус; точки идут от старта к концу.
#[derive(Clone, Debug, PartialEq)]
pub struct PathResult {
    pub status: PathStatus,
    pub points: Vec<Vec3>,
}

/// Ближайшая точка сетки к заданной позиции.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearestPoint {
    pub point: Vec3,
    pub polygon: u32,
    pub distance: f32,
}

/// Результат проверки прямой видимости по сетке.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RaycastResult {
    /// Отрезок целиком лежит на сетке.
    Clear,
    /// Отрезок упирается в границу сетки в указанной точке.
    Blocked(Vec3),
    /// Начало отрезка вне сетки.
    OffMesh,
}

/// Запечённая сетка с индексами для запросов.
#[derive(Debug)]
pub struct NavGraph {
    mesh: NavMesh,
    links: Vec<Vec<u32>>,
    centers: Vec<Vec3>,
    origin: Vec2,
    bucket_size: f32,
    columns: usize,
    buckets: Vec<Vec<u32>>,
}

impl NavGraph {
    pub fn new(mesh: NavMesh) -> Self {
        let mut links = vec![Vec::new(); mesh.polygons.len()];
        for (index, portal) in mesh.portals.iter().enumerate() {
            links[portal.from as usize].push(index as u32);
            links[portal.to as usize].push(index as u32);
        }
        let centers = mesh
            .polygons
            .iter()
            .map(|polygon| {
                let sum: Vec3 = polygon
                    .vertices
                    .iter()
                    .map(|&index| mesh.vertices[index as usize])
                    .sum();
                sum / polygon.vertices.len() as f32
            })
            .collect();
        let origin = mesh.bounds_min.xz();
        let size = (mesh.bounds_max.xz() - origin).max(Vec2::ZERO);
        let bucket_size = BUCKET_SIZE.max(size.max_element() / MAX_BUCKETS_PER_AXIS);
        let columns = ((size.x / bucket_size).ceil() as usize).max(1);
        let rows = ((size.y / bucket_size).ceil() as usize).max(1);
        let mut buckets = vec![Vec::new(); columns * rows];
        for (index, polygon) in mesh.polygons.iter().enumerate() {
            let points = polygon
                .vertices
                .iter()
                .map(|&vertex| mesh.vertices[vertex as usize].xz());
            let (min, max) = points.fold(
                (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)),
                |(min, max), point| (min.min(point), max.max(point)),
            );
            let (column0, row0) = bucket_coords(min, origin, bucket_size, columns, rows);
            let (column1, row1) = bucket_coords(max, origin, bucket_size, columns, rows);
            for row in row0..=row1 {
                for column in column0..=column1 {
                    buckets[row * columns + column].push(index as u32);
                }
            }
        }
        Self {
            mesh,
            links,
            centers,
            origin,
            bucket_size,
            columns,
            buckets,
        }
    }

    pub fn mesh(&self) -> &NavMesh {
        &self.mesh
    }

    /// Ищет путь от `from` к `to` с лимитом `MAX_SEARCH_NODES` раскрытых полигонов.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Result<PathResult, PathError> {
        self.find_path_limited(from, to, MAX_SEARCH_NODES)
    }

    pub(crate) fn find_path_limited(
        &self,
        from: Vec3,
        to: Vec3,
        max_nodes: usize,
    ) -> Result<PathResult, PathError> {
        if !from.is_finite() || !to.is_finite() {
            return Err(PathError::InvalidPoint);
        }
        let (start, start_y) = self.locate(from).ok_or(PathError::StartOffMesh)?;
        let goal = self.locate(to);
        let polygon_count = self.mesh.polygons.len();
        let mut cost = vec![f32::INFINITY; polygon_count];
        let mut via = vec![NO_PORTAL; polygon_count];
        let mut closed = vec![false; polygon_count];
        let mut open = BinaryHeap::new();
        cost[start] = 0.0;
        open.push(Reverse((
            self.centers[start].distance(to).to_bits(),
            start as u32,
        )));
        let mut reached = None;
        let mut expanded = 0_usize;
        while let Some(Reverse((_, index))) = open.pop() {
            let polygon = index as usize;
            if closed[polygon] {
                continue;
            }
            if goal.is_some_and(|(goal_polygon, _)| goal_polygon == polygon) {
                reached = Some(polygon);
                break;
            }
            if expanded >= max_nodes {
                return Err(PathError::SearchLimit);
            }
            expanded += 1;
            closed[polygon] = true;
            for &portal_index in &self.links[polygon] {
                let portal = self.mesh.portals[portal_index as usize];
                let next = if portal.from as usize == polygon {
                    portal.to as usize
                } else {
                    portal.from as usize
                };
                if closed[next] {
                    continue;
                }
                let middle = (portal.left + portal.right) * 0.5;
                let candidate = cost[polygon]
                    + self.centers[polygon].distance(middle)
                    + middle.distance(self.centers[next]);
                if candidate < cost[next] {
                    cost[next] = candidate;
                    via[next] = portal_index;
                    let estimate = candidate + self.centers[next].distance(to);
                    open.push(Reverse((estimate.to_bits(), next as u32)));
                }
            }
        }

        let (end_polygon, end, status) = match (reached, goal) {
            (Some(polygon), Some((_, goal_y))) => {
                (polygon, Vec3::new(to.x, goal_y, to.z), PathStatus::Found)
            }
            _ => {
                let (polygon, planar) = (0..polygon_count)
                    .filter(|&index| cost[index].is_finite())
                    .map(|index| (index, self.closest_planar(index, to.xz())))
                    .min_by(|(_, a), (_, b)| {
                        a.distance_squared(to.xz())
                            .total_cmp(&b.distance_squared(to.xz()))
                    })
                    .expect("the start polygon always has a finite cost");
                let y = self
                    .surface_height(polygon, planar)
                    .unwrap_or(self.centers[polygon].y);
                (
                    polygon,
                    Vec3::new(planar.x, y, planar.y),
                    PathStatus::Partial,
                )
            }
        };

        let mut chain = Vec::new();
        let mut current = end_polygon;
        while current != start {
            let portal_index = via[current];
            let portal = self.mesh.portals[portal_index as usize];
            let previous = if portal.to as usize == current {
                portal.from as usize
            } else {
                portal.to as usize
            };
            chain.push((portal_index, previous == portal.from as usize));
            current = previous;
        }
        chain.reverse();

        let start_point = Vec3::new(from.x, start_y, from.z);
        let mut sides = Vec::with_capacity(chain.len() + 2);
        sides.push((start_point, start_point));
        for (portal_index, forward) in chain {
            let portal = self.mesh.portals[portal_index as usize];
            sides.push(if forward {
                (portal.left, portal.right)
            } else {
                (portal.right, portal.left)
            });
        }
        sides.push((end, end));
        let points = dedupe(funnel(&sides));
        if points.len() > MAX_PATH_POINTS {
            return Err(PathError::TooManyPoints);
        }
        Ok(PathResult { status, points })
    }

    /// Ближайшая точка сетки: сама точка, если она над поверхностью, иначе ближайшая по 3D.
    pub fn nearest_point(&self, point: Vec3) -> Option<NearestPoint> {
        if let Some((polygon, y)) = self.locate(point) {
            return Some(NearestPoint {
                point: Vec3::new(point.x, y, point.z),
                polygon: polygon as u32,
                distance: (point.y - y).abs(),
            });
        }
        let mut best: Option<NearestPoint> = None;
        for polygon in 0..self.mesh.polygons.len() {
            let planar = self.closest_planar(polygon, point.xz());
            let y = self
                .surface_height(polygon, planar)
                .unwrap_or(self.centers[polygon].y);
            let candidate = Vec3::new(planar.x, y, planar.y);
            let distance = candidate.distance(point);
            if best.is_none_or(|current| distance < current.distance) {
                best = Some(NearestPoint {
                    point: candidate,
                    polygon: polygon as u32,
                    distance,
                });
            }
        }
        best
    }

    /// Проверяет, лежит ли отрезок `from → to` на сетке, переходя через порталы.
    pub fn raycast(&self, from: Vec3, to: Vec3) -> RaycastResult {
        let Some((start_polygon, start_y)) = self.locate(from) else {
            return RaycastResult::OffMesh;
        };
        // Старт может лежать на границе двух полигонов: выбираем тот, в который отрезок входит.
        let probe = from + (to - from) * RAYCAST_PROBE;
        let mut polygon = self.locate(probe).map_or(start_polygon, |(found, _)| found);
        let origin = from.xz();
        let delta = to.xz() - origin;
        let mut entered_at = 0.0_f32;
        let mut last = from;
        for _ in 0..=self.mesh.polygons.len() {
            let planar = self.polygon_planar(polygon);
            let mut exit: Option<f32> = None;
            for index in 0..planar.len() {
                let a = planar[index];
                let edge = planar[(index + 1) % planar.len()] - a;
                let start_side = cross(edge, origin - a);
                let slope = cross(edge, delta);
                if slope < 0.0 && start_side >= -EPSILON {
                    let t = (start_side / -slope).max(0.0);
                    if t >= entered_at - EPSILON && exit.is_none_or(|best| t < best) {
                        exit = Some(t);
                    }
                }
            }
            let Some(t) = exit else {
                return RaycastResult::Clear;
            };
            // Угол пути лежит на границе сетки: погрешность не должна выносить его за край.
            if t >= 1.0 - EPSILON {
                return RaycastResult::Clear;
            }
            let point = origin + delta * t;
            let next = self.links[polygon].iter().find_map(|&portal_index| {
                let portal = self.mesh.portals[portal_index as usize];
                let on_portal = closest_on_segment(point, portal.left.xz(), portal.right.xz())
                    .distance(point)
                    <= PORTAL_EPSILON;
                on_portal.then_some(if portal.from as usize == polygon {
                    portal.to as usize
                } else {
                    portal.from as usize
                })
            });
            let y = self.surface_height(polygon, point).unwrap_or(start_y);
            last = Vec3::new(point.x, y, point.y);
            match next {
                Some(next_polygon) => {
                    polygon = next_polygon;
                    entered_at = t;
                }
                None => return RaycastResult::Blocked(last),
            }
        }
        RaycastResult::Blocked(last)
    }

    /// Полигон над точкой с ближайшей по высоте поверхностью в пределах `agent_height`.
    fn locate(&self, point: Vec3) -> Option<(usize, f32)> {
        let planar = point.xz();
        let bucket = self.bucket_index(planar);
        let vertical = self.mesh.config.agent_height;
        let mut best: Option<(f32, usize, f32)> = None;
        for &polygon in &self.buckets[bucket] {
            let polygon = polygon as usize;
            let Some(y) = self.surface_height(polygon, planar) else {
                continue;
            };
            let difference = (y - point.y).abs();
            if difference > vertical {
                continue;
            }
            let better = best.is_none_or(|(best_difference, best_polygon, _)| {
                difference < best_difference
                    || (difference == best_difference && polygon < best_polygon)
            });
            if better {
                best = Some((difference, polygon, y));
            }
        }
        best.map(|(_, polygon, y)| (polygon, y))
    }

    fn surface_height(&self, polygon: usize, point: Vec2) -> Option<f32> {
        let vertices = &self.mesh.polygons[polygon].vertices;
        let first = self.mesh.vertices[vertices[0] as usize];
        vertices[1..].windows(2).find_map(|pair| {
            let b = self.mesh.vertices[pair[0] as usize];
            let c = self.mesh.vertices[pair[1] as usize];
            barycentric_height(first, b, c, point)
        })
    }

    fn polygon_planar(&self, polygon: usize) -> Vec<Vec2> {
        self.mesh.polygons[polygon]
            .vertices
            .iter()
            .map(|&index| self.mesh.vertices[index as usize].xz())
            .collect()
    }

    /// Ближайшая к точке точка выпуклого полигона в плоскости XZ.
    fn closest_planar(&self, polygon: usize, point: Vec2) -> Vec2 {
        let planar = self.polygon_planar(polygon);
        let inside = (0..planar.len()).all(|index| {
            let a = planar[index];
            let b = planar[(index + 1) % planar.len()];
            cross(b - a, point - a) >= 0.0
        });
        if inside {
            return point;
        }
        (0..planar.len())
            .map(|index| {
                closest_on_segment(point, planar[index], planar[(index + 1) % planar.len()])
            })
            .min_by(|a, b| {
                a.distance_squared(point)
                    .total_cmp(&b.distance_squared(point))
            })
            .unwrap_or(point)
    }

    fn bucket_index(&self, planar: Vec2) -> usize {
        let (column, row) = bucket_coords(
            planar,
            self.origin,
            self.bucket_size,
            self.columns,
            self.buckets.len() / self.columns,
        );
        row * self.columns + column
    }
}

fn bucket_coords(
    point: Vec2,
    origin: Vec2,
    bucket_size: f32,
    columns: usize,
    rows: usize,
) -> (usize, usize) {
    let relative = (point - origin) / bucket_size;
    let column = relative.x.floor().clamp(0.0, (columns - 1) as f32) as usize;
    let row = relative.y.floor().clamp(0.0, (rows - 1) as f32) as usize;
    (column, row)
}

fn barycentric_height(a: Vec3, b: Vec3, c: Vec3, point: Vec2) -> Option<f32> {
    let (a2, b2, c2) = (a.xz(), b.xz(), c.xz());
    let v0 = b2 - a2;
    let v1 = c2 - a2;
    let v2 = point - a2;
    let d00 = v0.dot(v0);
    let d01 = v0.dot(v1);
    let d11 = v1.dot(v1);
    let d20 = v2.dot(v0);
    let d21 = v2.dot(v1);
    let denominator = d00 * d11 - d01 * d01;
    if denominator.abs() < 1.0e-12 {
        return None;
    }
    let v = (d11 * d20 - d01 * d21) / denominator;
    let w = (d00 * d21 - d01 * d20) / denominator;
    let u = 1.0 - v - w;
    if u < -EPSILON || v < -EPSILON || w < -EPSILON {
        return None;
    }
    Some(a.y * u + b.y * v + c.y * w)
}

fn closest_on_segment(point: Vec2, a: Vec2, b: Vec2) -> Vec2 {
    let segment = b - a;
    let length_squared = segment.length_squared();
    let t = if length_squared > 0.0 {
        ((point - a).dot(segment) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    a + segment * t
}

/// Положительно, если `b` лежит левее направления `a` в плоскости XZ.
fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

/// Simple stupid funnel по порталам (левая, правая точка) в плоскости XZ.
fn funnel(sides: &[(Vec3, Vec3)]) -> Vec<Vec3> {
    let start = sides[0].0;
    let end = sides[sides.len() - 1].0;
    let mut corners = vec![start];
    let (mut apex, mut left, mut right) = (start, start, start);
    let (mut left_index, mut right_index) = (0_usize, 0_usize);
    let mut index = 1_usize;
    let mut steps = 0_usize;
    let limit = 4 * sides.len() + 16;
    while index < sides.len() && steps < limit {
        steps += 1;
        let (side_left, side_right) = sides[index];
        if cross_xz(right - apex, side_right - apex) >= 0.0 {
            if apex == right || cross_xz(left - apex, side_right - apex) <= 0.0 {
                right = side_right;
                right_index = index;
            } else {
                // Правая граница пересекла левую: левая точка становится новым углом.
                corners.push(left);
                let restart = left_index;
                apex = left;
                right = apex;
                right_index = restart;
                index = restart + 1;
                continue;
            }
        }
        if cross_xz(left - apex, side_left - apex) <= 0.0 {
            if apex == left || cross_xz(right - apex, side_left - apex) >= 0.0 {
                left = side_left;
                left_index = index;
            } else {
                // Левая граница пересекла правую: правая точка становится новым углом.
                corners.push(right);
                let restart = right_index;
                apex = right;
                left = apex;
                left_index = restart;
                index = restart + 1;
                continue;
            }
        }
        index += 1;
    }
    corners.push(end);
    corners
}

fn cross_xz(a: Vec3, b: Vec3) -> f32 {
    a.x * b.z - a.z * b.x
}

fn dedupe(points: Vec<Vec3>) -> Vec<Vec3> {
    let mut result: Vec<Vec3> = Vec::with_capacity(points.len());
    for point in points {
        if result
            .last()
            .is_none_or(|last| last.distance_squared(point) > EPSILON * EPSILON)
        {
            result.push(point);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NavConfig, Triangle, bake_navmesh};

    fn floor(x0: f32, x1: f32, z0: f32, z1: f32, y: f32) -> Vec<Triangle> {
        let a = Vec3::new(x0, y, z0);
        let b = Vec3::new(x1, y, z0);
        let c = Vec3::new(x1, y, z1);
        let d = Vec3::new(x0, y, z1);
        vec![Triangle::new(a, c, b), Triangle::new(a, d, c)]
    }

    fn config() -> NavConfig {
        NavConfig {
            cell_size: 0.2,
            cell_height: 0.05,
            agent_radius: 0.0,
            region_min_size: 1,
            region_merge_size: 1,
            ..NavConfig::default()
        }
    }

    fn graph(triangles: &[Triangle]) -> NavGraph {
        NavGraph::new(bake_navmesh(triangles, &[], config()).unwrap())
    }

    fn length(points: &[Vec3]) -> f32 {
        points
            .windows(2)
            .map(|pair| pair[0].distance(pair[1]))
            .sum()
    }

    #[test]
    fn open_floor_gives_straight_path_with_two_points() {
        let graph = graph(&floor(0.0, 10.0, 0.0, 2.0, 0.0));
        let result = graph
            .find_path(Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 0.0, 1.0))
            .unwrap();
        assert_eq!(result.status, PathStatus::Found);
        assert_eq!(result.points.len(), 2);
        assert!((length(&result.points) - 8.0).abs() < 1e-3);
    }

    #[test]
    fn l_shaped_corridor_bends_around_the_inner_corners() {
        let mut triangles = floor(0.0, 10.0, 0.0, 2.0, 0.0);
        triangles.extend(floor(8.0, 10.0, 0.0, 10.0, 0.0));
        let graph = graph(&triangles);
        let result = graph
            .find_path(Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 0.0, 9.0))
            .unwrap();
        assert_eq!(result.status, PathStatus::Found);
        // Два вогнутых угла шва: (8.0, 1.8) и (8.2, 2.0); прямой путь через пустоту невозможен.
        assert_eq!(result.points.len(), 4, "points: {:?}", result.points);
        assert!((result.points[1] - Vec3::new(8.0, 0.0, 1.8)).length() < 1e-3);
        assert!((result.points[2] - Vec3::new(8.2, 0.0, 2.0)).length() < 1e-3);
    }

    #[test]
    fn target_on_another_island_gives_partial_path_to_the_nearest_reachable_point() {
        let mut triangles = floor(0.0, 4.0, 0.0, 4.0, 0.0);
        triangles.extend(floor(6.0, 10.0, 0.0, 4.0, 0.0));
        let graph = graph(&triangles);
        let result = graph
            .find_path(Vec3::new(1.0, 0.0, 2.0), Vec3::new(9.0, 0.0, 2.0))
            .unwrap();
        assert_eq!(result.status, PathStatus::Partial);
        let end = *result.points.last().unwrap();
        assert!((end.x - 3.8).abs() < 1e-3);
        assert!((end.z - 2.0).abs() < 1e-3);
    }

    #[test]
    fn step_within_climb_is_walkable_and_higher_step_is_not() {
        let mut low = floor(0.0, 4.0, 0.0, 4.0, 0.0);
        low.extend(floor(4.0, 8.0, 0.0, 4.0, 0.2));
        let mut high = floor(0.0, 4.0, 0.0, 4.0, 0.0);
        high.extend(floor(4.0, 8.0, 0.0, 4.0, 0.6));
        let start = Vec3::new(1.0, 0.0, 2.0);
        let found = graph(&low)
            .find_path(start, Vec3::new(7.0, 0.2, 2.0))
            .unwrap();
        assert_eq!(found.status, PathStatus::Found);
        assert!((found.points.last().unwrap().y - 0.2).abs() < 1e-3);
        let partial = graph(&high)
            .find_path(start, Vec3::new(7.0, 0.6, 2.0))
            .unwrap();
        assert_eq!(partial.status, PathStatus::Partial);
    }

    #[test]
    fn ramp_path_follows_the_surface_height() {
        let slope = 20.0_f32.to_radians().tan();
        let mut triangles = Vec::new();
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(8.0, slope * 8.0, 0.0);
        let c = Vec3::new(8.0, slope * 8.0, 4.0);
        let d = Vec3::new(0.0, 0.0, 4.0);
        triangles.push(Triangle::new(a, c, b));
        triangles.push(Triangle::new(a, d, c));
        let graph = graph(&triangles);
        let result = graph
            .find_path(Vec3::new(1.0, slope, 2.0), Vec3::new(7.0, slope * 7.0, 2.0))
            .unwrap();
        assert_eq!(result.status, PathStatus::Found);
        for point in &result.points {
            assert!((point.y - slope * point.x).abs() < 0.1);
        }
    }

    #[test]
    fn stacked_floor_is_not_reachable_without_a_climb() {
        let mut triangles = floor(0.0, 4.0, 0.0, 4.0, 0.0);
        // Верхний этаж на 2.5 м, иначе он срезает нижний как потолок при agent_height 1.8.
        triangles.extend(floor(0.0, 4.0, 0.0, 4.0, 2.5));
        let graph = graph(&triangles);
        let result = graph
            .find_path(Vec3::new(1.0, 0.0, 2.0), Vec3::new(1.0, 2.5, 2.0))
            .unwrap();
        assert_eq!(result.status, PathStatus::Partial);
        assert!(result.points.iter().all(|point| point.y.abs() < 1e-3));
    }

    #[test]
    fn start_outside_the_mesh_and_invalid_points_are_errors() {
        let graph = graph(&floor(0.0, 4.0, 0.0, 4.0, 0.0));
        let result = graph.find_path(Vec3::new(-5.0, 0.0, 2.0), Vec3::new(1.0, 0.0, 2.0));
        assert_eq!(result, Err(PathError::StartOffMesh));
        let invalid = graph.find_path(Vec3::new(1.0, 0.0, 2.0), Vec3::splat(f32::NAN));
        assert_eq!(invalid, Err(PathError::InvalidPoint));
    }

    #[test]
    fn search_node_limit_is_an_error_and_not_a_partial_path() {
        let mut config = config();
        config.edge_max_len = 0.6;
        let graph =
            NavGraph::new(bake_navmesh(&floor(0.0, 20.0, 0.0, 4.0, 0.0), &[], config).unwrap());
        let start = Vec3::new(1.0, 0.0, 2.0);
        let goal = Vec3::new(18.0, 0.0, 2.0);
        assert_eq!(
            graph.find_path(start, goal).unwrap().status,
            PathStatus::Found
        );
        assert_eq!(
            graph.find_path_limited(start, goal, 2),
            Err(PathError::SearchLimit)
        );
    }

    #[test]
    fn serpentine_maze_path_keeps_every_segment_on_the_mesh() {
        let mut triangles = floor(0.0, 8.0, 0.0, 2.0, 0.0);
        triangles.extend(floor(6.0, 8.0, 2.0, 4.0, 0.0));
        triangles.extend(floor(0.0, 8.0, 4.0, 6.0, 0.0));
        triangles.extend(floor(0.0, 2.0, 6.0, 8.0, 0.0));
        triangles.extend(floor(0.0, 8.0, 8.0, 10.0, 0.0));
        let graph = graph(&triangles);
        let from = Vec3::new(1.0, 0.0, 1.0);
        let to = Vec3::new(7.0, 0.0, 9.0);
        let result = graph.find_path(from, to).unwrap();
        assert_eq!(result.status, PathStatus::Found);
        assert!(result.points.len() >= 4, "points: {:?}", result.points);
        assert!(length(&result.points) >= from.distance(to));
        for pair in result.points.windows(2) {
            assert_eq!(
                graph.raycast(pair[0], pair[1]),
                RaycastResult::Clear,
                "segment {:?} -> {:?} leaves the mesh",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn repeated_queries_are_deterministic() {
        let mut triangles = floor(0.0, 10.0, 0.0, 2.0, 0.0);
        triangles.extend(floor(8.0, 10.0, 0.0, 10.0, 0.0));
        let first = graph(&triangles);
        let second = graph(&triangles);
        let from = Vec3::new(1.0, 0.0, 1.0);
        let to = Vec3::new(9.0, 0.0, 9.0);
        assert_eq!(first.find_path(from, to), second.find_path(from, to));
        assert_eq!(first.find_path(from, to), first.find_path(from, to));
    }

    #[test]
    fn raycast_is_clear_inside_and_blocked_at_the_edge() {
        let graph = graph(&floor(0.0, 4.0, 0.0, 4.0, 0.0));
        let from = Vec3::new(1.0, 0.0, 2.0);
        assert_eq!(
            graph.raycast(from, Vec3::new(3.0, 0.0, 2.0)),
            RaycastResult::Clear
        );
        match graph.raycast(from, Vec3::new(9.0, 0.0, 2.0)) {
            RaycastResult::Blocked(point) => {
                assert!((point.x - 3.8).abs() < 1e-3);
                assert!((point.z - 2.0).abs() < 1e-3);
            }
            other => panic!("expected blocked ray, got {other:?}"),
        }
        assert_eq!(
            graph.raycast(Vec3::new(-5.0, 0.0, 2.0), from),
            RaycastResult::OffMesh
        );
    }

    #[test]
    fn nearest_point_projects_inside_and_clamps_outside() {
        let graph = graph(&floor(0.0, 4.0, 0.0, 4.0, 0.0));
        let above = graph.nearest_point(Vec3::new(2.0, 0.5, 2.0)).unwrap();
        assert_eq!(above.point, Vec3::new(2.0, 0.0, 2.0));
        assert!((above.distance - 0.5).abs() < 1e-5);
        let outside = graph.nearest_point(Vec3::new(6.0, 0.0, 2.0)).unwrap();
        assert!((outside.point.x - 3.8).abs() < 1e-3);
        assert!((outside.distance - 2.2).abs() < 1e-3);
    }
}
