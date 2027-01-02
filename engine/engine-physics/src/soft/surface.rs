//! Сваренная поверхность модели: обобщённый winding number и ближайший треугольник.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use glam::{DVec3, Vec3};

use super::SoftBodyError;
use super::cage::{MAX_SOFT_INPUT_TRIANGLES, MAX_SOFT_INPUT_VERTICES};

const LEAF_TRIANGLES: usize = 8;
/// Дальше стольких радиусов группа треугольников заменяется диполем.
const DIPOLE_DISTANCE: f64 = 3.0;
/// Граница координат модели в метрах: дальше `f32` не различает сантиметры.
pub(super) const MAX_COORDINATE: f32 = 1.0e5;

pub(super) struct Surface {
    /// Уникальные позиции вершин из `triangles` в порядке первого появления.
    pub(super) points: Vec<Vec3>,
    /// Невырожденные треугольники по индексам `points` без повторов с тем же обходом.
    pub(super) triangles: Vec<[u32; 3]>,
    /// Точка каждой исходной вершины; `None`, если вершины нет ни в одном треугольнике. Вершина
    /// одних вырожденных треугольников получает точку, только если совпадает с одной из `points`.
    pub(super) welded: Vec<Option<u32>>,
    /// Ближе этого точка неотличима от лежащей на поверхности.
    pub(super) tolerance: f32,
    /// Сколько узлов дерева, треугольников и ячеек просмотрено для текущей зоны.
    pub(super) work: Cell<u64>,
    nodes: Vec<Node>,
    order: Vec<u32>,
}

struct Node {
    min: Vec3,
    max: Vec3,
    center: DVec3,
    radius: f64,
    /// Сумма нормалей, умноженных на площадь.
    normal: DVec3,
    start: usize,
    end: usize,
    /// Второй потомок; первый идёт сразу за узлом.
    second: Option<usize>,
}

impl Surface {
    pub(super) fn new(positions: &[Vec3], indices: &[[u32; 3]]) -> Result<Self, SoftBodyError> {
        if positions.len() > MAX_SOFT_INPUT_VERTICES {
            return Err(SoftBodyError::TooManyVertices);
        }
        if indices.len() > MAX_SOFT_INPUT_TRIANGLES {
            return Err(SoftBodyError::TooManyTriangles);
        }
        if positions.iter().any(|point| !point.is_finite()) {
            return Err(SoftBodyError::NonFiniteInput);
        }
        if positions
            .iter()
            .any(|point| point.abs().max_element() > MAX_COORDINATE)
        {
            return Err(SoftBodyError::OutsideWorld);
        }

        // `+ 0.0` сводит −0 к +0.
        let key = |point: Vec3| point.to_array().map(|value| (value + 0.0).to_bits());
        let mut points = Vec::new();
        let mut seen = HashMap::new();
        let mut triangles = Vec::with_capacity(indices.len());
        let mut unique = HashSet::new();
        for triangle in indices {
            if triangle
                .iter()
                .any(|&index| index as usize >= positions.len())
            {
                return Err(SoftBodyError::InvalidTriangleIndex);
            }
            let corners = triangle.map(|index| positions[index as usize]);
            let [a, b, c] = corners.map(Vec3::as_dvec3);
            if (b - a).cross(c - a) == DVec3::ZERO {
                continue;
            }
            let corners = corners.map(|point| {
                *seen.entry(key(point)).or_insert_with(|| {
                    points.push(point);
                    points.len() as u32 - 1
                })
            });
            // Повторная грань удвоила бы winding number, и лист без толщины сошёл бы за тело.
            let first = (0..3).min_by_key(|&corner| corners[corner]).unwrap_or(0);
            if unique.insert([0, 1, 2].map(|corner| corners[(first + corner) % 3])) {
                triangles.push(corners);
            }
        }
        let mut welded = vec![None; positions.len()];
        for &index in indices.iter().flatten() {
            let index = index as usize;
            welded[index] = seen.get(&key(positions[index])).copied();
        }
        if triangles.is_empty() {
            return Err(SoftBodyError::EmptyMesh);
        }

        let farthest = points
            .iter()
            .map(|point: &Vec3| point.abs().max_element())
            .fold(0.0, f32::max);
        let mut surface = Self {
            tolerance: farthest * f32::EPSILON * 4.0,
            work: Cell::new(0),
            points,
            order: (0..triangles.len() as u32).collect(),
            triangles,
            welded,
            nodes: Vec::new(),
        };
        surface.build_node(0, surface.order.len());
        Ok(surface)
    }

    /// Лежат ли все точки в одной плоскости. Её нормаль усредняется по треугольникам, повёрнутым
    /// в сторону наибольшего, поэтому обход и округление мелких треугольников не мешают.
    pub(super) fn is_flat(&self) -> bool {
        let normals: Vec<_> = (0..self.triangles.len())
            .map(|triangle| {
                let [a, b, c] = self.corners(triangle).map(Vec3::as_dvec3);
                (b - a).cross(c - a)
            })
            .collect();
        let largest = normals.iter().copied().fold(DVec3::ZERO, |best, normal| {
            if normal.length_squared() > best.length_squared() {
                normal
            } else {
                best
            }
        });
        let normal = normals
            .iter()
            .map(|normal| normal * normal.dot(largest).signum())
            .sum::<DVec3>()
            .normalize();
        let (low, high) = self
            .points
            .iter()
            .map(|point| point.as_dvec3().dot(normal))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), depth| {
                (low.min(depth), high.max(depth))
            });
        high - low <= f64::from(self.tolerance)
    }

    pub(super) fn corners(&self, triangle: usize) -> [Vec3; 3] {
        self.triangles[triangle].map(|index| self.points[index as usize])
    }

    fn build_node(&mut self, start: usize, end: usize) -> usize {
        let mut min = Vec3::INFINITY;
        let mut max = Vec3::NEG_INFINITY;
        let (mut normal, mut weighted, mut area) = (DVec3::ZERO, DVec3::ZERO, 0.0);
        for &triangle in &self.order[start..end] {
            let corners = self.corners(triangle as usize);
            for corner in corners {
                min = min.min(corner);
                max = max.max(corner);
            }
            let [a, b, c] = corners.map(Vec3::as_dvec3);
            let cross = (b - a).cross(c - a) * 0.5;
            normal += cross;
            weighted += (a + b + c) / 3.0 * cross.length();
            area += cross.length();
        }
        let center = weighted / area;
        let radius = self.order[start..end]
            .iter()
            .flat_map(|&triangle| self.corners(triangle as usize))
            .map(|corner| corner.as_dvec3().distance(center))
            .fold(0.0, f64::max);
        let index = self.nodes.len();
        self.nodes.push(Node {
            min,
            max,
            center,
            radius,
            normal,
            start,
            end,
            second: None,
        });
        if end - start > LEAF_TRIANGLES {
            let extent = max - min;
            let axis = (0..3).fold(0, |best, axis| {
                if extent[axis] > extent[best] {
                    axis
                } else {
                    best
                }
            });
            let mut order = self.order[start..end].to_vec();
            order.sort_by_cached_key(|&triangle| {
                let [a, b, c] = self.corners(triangle as usize).map(|corner| corner[axis]);
                (SortKey(a + b + c), triangle)
            });
            self.order[start..end].copy_from_slice(&order);
            let middle = start.midpoint(end);
            self.build_node(start, middle);
            self.nodes[index].second = Some(self.build_node(middle, end));
        }
        index
    }

    pub(super) fn add_work(&self, amount: usize) {
        self.work.set(self.work.get() + amount as u64);
    }

    /// Обобщённый winding number: 1 внутри замкнутой поверхности, 0 снаружи, у отверстий
    /// меняется плавно.
    pub(super) fn winding(&self, point: Vec3) -> f64 {
        let point = point.as_dvec3();
        let mut total = 0.0;
        let mut stack = vec![0];
        let mut work = 0;
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            work += 1;
            let offset = node.center - point;
            let distance = offset.length();
            if distance > node.radius * DIPOLE_DISTANCE {
                total += offset.dot(node.normal) / (distance * distance * distance);
            } else if let Some(second) = node.second {
                stack.extend([second, index + 1]);
            } else {
                work += node.end - node.start;
                for &triangle in &self.order[node.start..node.end] {
                    total += solid_angle(
                        self.corners(triangle as usize)
                            .map(|corner| corner.as_dvec3() - point),
                    );
                }
            }
        }
        self.add_work(work);
        total / (4.0 * std::f64::consts::PI)
    }

    /// Ближайший к точке треугольник (при равенстве — с меньшим номером) и расстояние до него.
    pub(super) fn nearest_triangle(&self, point: Vec3) -> (usize, f32) {
        let mut best = (f32::INFINITY, u32::MAX);
        let mut stack = vec![0];
        let mut work = 0;
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            work += 1;
            if node.distance_squared(point) > best.0 {
                continue;
            }
            if let Some(second) = node.second {
                let (near, far) = if self.nodes[second].distance_squared(point)
                    < self.nodes[index + 1].distance_squared(point)
                {
                    (second, index + 1)
                } else {
                    (index + 1, second)
                };
                stack.extend([far, near]);
            } else {
                work += node.end - node.start;
                for &triangle in &self.order[node.start..node.end] {
                    let closest = closest_on_triangle(point, self.corners(triangle as usize));
                    let candidate = (closest.distance_squared(point), triangle);
                    if candidate < best {
                        best = candidate;
                    }
                }
            }
        }
        self.add_work(work);
        (best.1 as usize, best.0.sqrt())
    }
}

impl Node {
    fn distance_squared(&self, point: Vec3) -> f32 {
        point.distance_squared(point.clamp(self.min, self.max))
    }
}

#[derive(PartialEq)]
struct SortKey(f32);

impl Eq for SortKey {}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

fn solid_angle([a, b, c]: [DVec3; 3]) -> f64 {
    let (la, lb, lc) = (a.length(), b.length(), c.length());
    let denominator = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
    2.0 * a.dot(b.cross(c)).atan2(denominator)
}

fn closest_on_triangle(point: Vec3, [a, b, c]: [Vec3; 3]) -> Vec3 {
    let (ab, ac) = (b - a, c - a);
    let normal = ab.cross(ac);
    let offset = point - a;
    let length_squared = normal.length_squared();
    let v = offset.cross(ac).dot(normal);
    let w = ab.cross(offset).dot(normal);
    if length_squared > 0.0 && v >= 0.0 && w >= 0.0 && v + w <= length_squared {
        return point - normal * (offset.dot(normal) / length_squared);
    }
    [(a, b), (b, c), (c, a)]
        .map(|(start, end)| {
            let edge = end - start;
            let fraction = (point - start).dot(edge) / edge.length_squared().max(f32::MIN_POSITIVE);
            start + edge * fraction.clamp(0.0, 1.0)
        })
        .into_iter()
        .min_by(|first, second| {
            first
                .distance_squared(point)
                .total_cmp(&second.distance_squared(point))
        })
        .expect("a triangle has three edges")
}

/// Пересекает ли треугольник внутренность коробки с центром в нуле. Касание не считается.
pub(super) fn triangle_crosses_box(corners: [Vec3; 3], half: Vec3) -> bool {
    let edges = [
        corners[1] - corners[0],
        corners[2] - corners[1],
        corners[0] - corners[2],
    ];
    let separated = |axis: Vec3| {
        let [a, b, c] = corners.map(|corner| corner.dot(axis));
        let reach = half.dot(axis.abs());
        // Нулевая ось от параллельного ребра ничего не разделяет.
        reach > 0.0 && (a.min(b).min(c) >= reach || a.max(b).max(c) <= -reach)
    };
    !Vec3::AXES
        .into_iter()
        .chain([edges[0].cross(edges[1])])
        .chain(
            edges
                .into_iter()
                .flat_map(|edge| Vec3::AXES.map(|axis| axis.cross(edge))),
        )
        .any(separated)
}
