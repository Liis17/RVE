//! Раскрытие вывернутых тетраэдров, которые упругая сила сама не раскрывает.

use glam::{Mat3A, Quat, Vec3A};

use super::{SoftBody, limit_displacement};
use crate::soft::cage::DisjointSets;

/// За сколько секунд усилие доходит до полного. При задержке начала сетка успевает раскрыться с
/// самоналожением, которое по тетраэдрам уже не распознать.
const UNTANGLE_TIME: f32 = 0.2;
/// Усилие для группы, которая не раскрылась вовремя: её держит опора, и полное усилие только
/// раскачивало бы тело.
const HELD_FRACTION: f32 = 0.1;
/// Во сколько раз закреплённый узел тяжелее всех свободных узлов группы при подгонке формы.
const PINNED_WEIGHT: f32 = 1.0e3;

/// Сколько секунд узлы состоят в группах; 0 — узел вне группы.
#[derive(Clone, Debug)]
pub(super) struct Recovery {
    ages: Vec<f32>,
    active: bool,
}

impl Recovery {
    pub(super) fn new(nodes: usize) -> Self {
        Self {
            ages: vec![0.0; nodes],
            active: false,
        }
    }

    pub(super) fn reset(&mut self) {
        if self.active {
            self.ages.fill(0.0);
            self.active = false;
        }
    }
}

impl SoftBody {
    /// Раскрывает вывернутые тетраэдры, не трогая остальное тело.
    ///
    /// Узел вывернутого тетраэдра вступает в группу и остаётся в ней, пока в группе есть хоть один
    /// вывернутый тетраэдр: отпущенный раньше, он закрепил бы самоналожение спутанных соседей.
    /// Группа — связная по тетраэдрам часть таких узлов; на время шага к ней добавляются узлы,
    /// окружённые ею ([`Self::surround`]), иначе они удержали бы её спутанной.
    ///
    /// Группа тянется к своей форме покоя (с целями — к форме целей), приложенной поворотом и
    /// сдвигом к нынешнему месту группы, поэтому вмятина вокруг остаётся. Усилие растёт до полного
    /// за [`UNTANGLE_TIME`] от появления старшего узла группы и за такое же время спадает до
    /// [`HELD_FRACTION`]. Долго вывернутая группа не расширяется: жёсткий сдвиг соседних слоёв
    /// выворачивал бы следующие тетраэдры, и раскрытие расходилось бы по всему телу.
    pub(super) fn recover(&mut self, dt: f32) {
        if self.inverted.is_empty() {
            self.recovery.reset();
            return;
        }
        let count = self.nodes.len();
        let mut members: Vec<_> = self.recovery.ages.iter().map(|&age| age > 0.0).collect();
        for &node in self.inverted.iter().flatten() {
            members[node as usize] = true;
        }
        let joined = members.clone();
        self.surround(&mut members);
        let mut groups = DisjointSets::new(count);
        for element in &self.elements {
            let mut inside = element.nodes.iter().filter(|node| members[**node as usize]);
            if let Some(&first) = inside.next() {
                inside.for_each(|&node| groups.union(first as usize, node as usize));
            }
        }
        let mut tangled = vec![false; count];
        for nodes in &self.inverted {
            tangled[groups.find(nodes[0] as usize)] = true;
        }
        for (node, age) in self.recovery.ages.iter_mut().enumerate() {
            members[node] &= tangled[groups.find(node)];
            *age = if members[node] && joined[node] {
                *age + dt
            } else {
                0.0
            };
        }
        self.recovery.active = true;

        let mut sorted: Vec<_> = (0..count)
            .filter(|&node| members[node])
            .map(|node| (groups.find(node), node))
            .collect();
        sorted.sort_unstable();
        for group in sorted.chunk_by(|first, second| first.0 == second.0) {
            let age = group
                .iter()
                .map(|&(_, node)| self.recovery.ages[node])
                .fold(0.0, f32::max);
            let time = age / UNTANGLE_TIME;
            self.straighten(group, time.min((2.0 - time).max(HELD_FRACTION)));
        }
    }

    /// Добавляет узлы, у которых большинство соседей по тетраэдрам уже в группах.
    fn surround(&self, members: &mut [bool]) {
        let mut balance = vec![0_i32; members.len()];
        for element in &self.elements {
            let inside = element.nodes.map(|node| i32::from(members[node as usize]));
            let total: i32 = inside.iter().sum();
            for (node, own) in element.nodes.into_iter().zip(inside) {
                balance[node as usize] += 2 * (total - own) - 3;
            }
        }
        for (member, balance) in members.iter_mut().zip(balance) {
            *member |= balance > 0;
        }
    }

    /// Переносит свободные узлы группы на долю пути к её форме. Центр масс, импульс и момент
    /// импульса свободной группы сохраняются: гасится только движение узлов друг относительно
    /// друга.
    fn straighten(&mut self, group: &[(usize, usize)], fraction: f32) {
        let free_mass: f32 = group
            .iter()
            .map(|&(_, node)| self.nodes[node].w)
            .filter(|&weight| weight > 0.0)
            .map(f32::recip)
            .sum();
        let pinned = group.iter().any(|&(_, node)| self.nodes[node].w == 0.0);
        let mut points: Vec<_> = group
            .iter()
            .map(|&(_, node)| {
                let rest = Vec3A::from(self.cage.nodes[node]);
                let displacement = Vec3A::from_vec4(self.nodes[node]);
                let shape = self
                    .targets
                    .as_ref()
                    .map_or(Vec3A::ZERO, |targets| targets.current[node]);
                let inverse_mass = self.nodes[node].w;
                Point {
                    mass: if inverse_mass > 0.0 {
                        inverse_mass.recip()
                    } else {
                        free_mass * PINNED_WEIGHT
                    },
                    shape: rest + shape,
                    position: rest + displacement,
                    velocity: self.velocities[node],
                }
            })
            .collect();
        let mass: f32 = points.iter().map(|point| point.mass).sum();
        let mean = |value: fn(&Point) -> Vec3A| {
            points
                .iter()
                .map(|point| value(point) * point.mass)
                .sum::<Vec3A>()
                / mass
        };
        let shape_center = mean(|point| point.shape);
        let center = mean(|point| point.position);
        let velocity = mean(|point| point.velocity);
        let mut covariance = Mat3A::ZERO;
        for point in &mut points {
            point.shape -= shape_center;
            point.position -= center;
            point.velocity -= velocity;
            let arm = point.shape * point.mass;
            covariance += outer(point.position, arm);
        }
        let rotation = Mat3A::from_quat(closest_rotation(&covariance));

        let before = angular_momentum(&points);
        for point in &mut points {
            point.position += (rotation * point.shape - point.position) * fraction;
            point.velocity *= 1.0 - fraction;
        }
        let spin = if pinned {
            Vec3A::ZERO
        } else {
            spin(&points, before - angular_momentum(&points))
        };
        for (&(_, node), point) in group.iter().zip(points) {
            let inverse_mass = self.nodes[node].w;
            if inverse_mass > 0.0 {
                let rest = Vec3A::from(self.cage.nodes[node]);
                self.nodes[node] = (center + point.position - rest).extend(inverse_mass);
                if let Some(targets) = &self.targets {
                    let limit = self.settings.max_displacement;
                    limit_displacement(&mut self.nodes[node], targets.current[node], limit);
                }
                self.velocities[node] = velocity + point.velocity + spin.cross(point.position);
            }
        }
    }
}

/// Узел группы; после вычитания средних — относительно центра масс.
struct Point {
    mass: f32,
    shape: Vec3A,
    position: Vec3A,
    velocity: Vec3A,
}

fn outer(column: Vec3A, row: Vec3A) -> Mat3A {
    Mat3A::from_cols(column * row.x, column * row.y, column * row.z)
}

fn angular_momentum(points: &[Point]) -> Vec3A {
    points
        .iter()
        .map(|point| point.position.cross(point.velocity) * point.mass)
        .sum()
}

/// Угловая скорость, дающая узлам этот момент импульса. У точки и отрезка её нет.
fn spin(points: &[Point], momentum: Vec3A) -> Vec3A {
    let mut inertia = Mat3A::ZERO;
    for point in points {
        let squared = point.position.length_squared();
        inertia += (Mat3A::from_diagonal(Vec3A::splat(squared).into())
            - outer(point.position, point.position))
            * point.mass;
    }
    let trace = inertia.x_axis.x + inertia.y_axis.y + inertia.z_axis.z;
    if trace <= f32::MIN_POSITIVE {
        return Vec3A::ZERO;
    }
    let scaled = inertia * trace.recip();
    if scaled.determinant() < 1.0e-5 {
        return Vec3A::ZERO;
    }
    scaled.inverse() * momentum / trace
}

/// Поворот, ближайший к матрице. В отличие от полярного разложения годится и для зеркальной, и для
/// вырожденной: тогда ответ не единственный, но это всегда поворот.
fn closest_rotation(matrix: &Mat3A) -> Quat {
    let mut rotation = Quat::IDENTITY;
    for _ in 0..32 {
        let axes = Mat3A::from_quat(rotation);
        let torque = axes.x_axis.cross(matrix.x_axis)
            + axes.y_axis.cross(matrix.y_axis)
            + axes.z_axis.cross(matrix.z_axis);
        let alignment = axes.x_axis.dot(matrix.x_axis)
            + axes.y_axis.dot(matrix.y_axis)
            + axes.z_axis.dot(matrix.z_axis);
        let turn = torque / (alignment.abs() + torque.length() + f32::MIN_POSITIVE);
        rotation = (Quat::from_scaled_axis(turn.into()) * rotation).normalize();
    }
    rotation
}
