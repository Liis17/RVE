//! Расчёт деформации: XPBD на тетраэдрах с устойчивым материалом Neo-Hookean.

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};

use glam::{DMat4, DVec4, Mat3A, Quat, Vec3, Vec3A, Vec4};

use super::{SoftBodyError, SoftCage};
use crate::{ExactPose, ExactPosition};

/// Дальше коэффициент Пуассона делает объёмную связь неразличимо жёсткой для `f32`.
pub const MAX_SOFT_POISSON_RATIO: f32 = 0.49;
pub const MAX_SOFT_MICROSTEPS: u32 = 32;

/// Тело, ушедшее дальше от своей опоры, переносит её на целое число метров.
const REBASE_DISTANCE: f32 = 4.0;
/// Наибольшие μ и λ̂ в долях ρ·(ячейка / микрошаг)². Найдены замером: выше сильно сжатое или
/// скрученное тело не возвращает форму.
const MAX_SHEAR_RATIO: f32 = 2.0;
const MAX_BULK_RATIO: f32 = 32.0;
/// Тетраэдр, сохранивший меньшую долю объёма, считается вывернутым.
const INVERTED_VOLUME: f32 = 0.02;
/// За сколько секунд усилие, собирающее вывернутое тело в форму покоя, доходит до полного. При
/// задержке сетка успевает раскрыться с самоналожением, которое по тетраэдрам уже не распознать.
const UNTANGLE_TIME: f32 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoftBodySettings {
    /// Модуль Юнга, Па. Солвер различает жёсткость примерно до 6·ρ·(ячейка / микрошаг)²: выше
    /// она ограничивается, и для более жёсткого тела нужно больше микрошагов или крупнее ячейка.
    pub young_modulus: f32,
    /// Коэффициент Пуассона, от 0 до [`MAX_SOFT_POISSON_RATIO`]: чем больше, тем лучше держится
    /// объём.
    pub poisson_ratio: f32,
    /// Плотность, кг/м³.
    pub density: f32,
    /// Затухание скорости относительно цели узла, 1/с. Без целей — относительно мира.
    pub damping: f32,
    pub gravity_scale: f32,
    /// Частота пружины, возвращающей узел к цели, Гц. Не зависит от массы и детализации.
    pub follow_frequency: f32,
    /// Наибольшее удаление узла от цели, м.
    pub max_displacement: f32,
    /// Чем их меньше и чем мельче ячейка, тем мягче тело. При E = 20 кПа и ячейках 12–16 мм 8
    /// микрошагов дают прогиб в 1,2 раза больше теоретического, а 4 — в 1,7–2,1 раза.
    pub microsteps: u32,
}

impl Default for SoftBodySettings {
    fn default() -> Self {
        Self {
            young_modulus: 20_000.0,
            poisson_ratio: 0.45,
            density: 1_000.0,
            damping: 2.0,
            gravity_scale: 1.0,
            follow_frequency: 2.0,
            max_displacement: 0.1,
            microsteps: 8,
        }
    }
}

impl SoftBodySettings {
    fn is_valid(&self) -> bool {
        (1.0..=1.0e9).contains(&self.young_modulus)
            && (0.0..=MAX_SOFT_POISSON_RATIO).contains(&self.poisson_ratio)
            && (1.0..=1.0e5).contains(&self.density)
            && (0.0..=1.0e4).contains(&self.damping)
            && (-1.0e3..=1.0e3).contains(&self.gravity_scale)
            && (0.0..=1.0e3).contains(&self.follow_frequency)
            && (1.0e-5..=1.0e4).contains(&self.max_displacement)
            && (1..=MAX_SOFT_MICROSTEPS).contains(&self.microsteps)
    }
}

/// Состояние одного мягкого тела. Узел хранится смещением от покоя относительно опоры, поэтому
/// недеформированное тело не накапливает ошибок округления.
#[derive(Clone, Debug)]
pub struct SoftBody {
    cage: Arc<SoftCage>,
    settings: SoftBodySettings,
    elements: Vec<Element>,
    origin: ExactPosition,
    /// Смещение узла; `w` — обратная масса, 0 у закреплённого.
    pub(super) nodes: Vec<Vec4>,
    pub(super) velocities: Vec<Vec3A>,
    targets: Option<Targets>,
    started: Vec<Vec3A>,
    prepared_step: f32,
    /// Сколько секунд подряд в теле есть вывернутые тетраэдры.
    inverted_time: f32,
}

/// Смещения целей в начале и в конце шага.
#[derive(Clone, Debug)]
struct Targets {
    previous: Vec<Vec3A>,
    current: Vec<Vec3A>,
}

#[derive(Clone, Debug)]
struct Element {
    nodes: [u32; 4],
    /// Градиенты барицентрических весов второго, третьего и четвёртого узлов.
    gradients: [Vec3A; 3],
    /// Объём покоя с учётом заполнения.
    volume: f32,
    /// Строки матрицы [`Element::prepare`] для шага `SoftBody::prepared_step`.
    response: [Vec4; 4],
}

/// Величины, общие для всех тетраэдров тела на микрошаге.
struct Stiffness {
    shear: f32,
    bulk: f32,
    step_squared: f32,
    max_correction: f32,
}

impl SoftBody {
    /// Недеформированное тело в заданной позе. Сетка уже содержит масштаб модели.
    pub fn new(
        cage: Arc<SoftCage>,
        settings: SoftBodySettings,
        pose: ExactPose,
    ) -> Result<Self, SoftBodyError> {
        if !settings.is_valid() {
            return Err(SoftBodyError::InvalidSettings);
        }
        let pose = ExactPose::new(pose.position, pose.rotation)
            .map_err(|_| SoftBodyError::OutsideWorld)?;
        let mut masses = vec![0.0; cage.nodes.len()];
        let mut elements: Vec<_> = cage
            .tetrahedra
            .iter()
            .zip(&cage.fill)
            .map(|(&nodes, fill)| {
                let edges = cage.edges(nodes);
                let volume = edges.determinant() / 6.0 * fill;
                for node in nodes {
                    masses[node as usize] += volume * settings.density * 0.25;
                }
                let inverse = edges.inverse().transpose();
                Element {
                    nodes,
                    gradients: [inverse.x_axis, inverse.y_axis, inverse.z_axis].map(Vec3A::from),
                    volume,
                    response: [Vec4::ZERO; 4],
                }
            })
            .collect();
        elements.retain(|element: &Element| {
            let free = |node: u32| cage.softness[node as usize] > 0.0;
            element.nodes.into_iter().any(free)
        });
        let nodes = cage
            .nodes
            .iter()
            .zip(&cage.softness)
            .zip(masses)
            .map(|((&rest, &softness), mass)| {
                let inverse_mass = if softness > 0.0 { 1.0 / mass } else { 0.0 };
                let placed = if pose.rotation == Quat::IDENTITY {
                    rest
                } else {
                    pose.rotation * rest
                };
                (placed - rest).extend(inverse_mass)
            })
            .collect::<Vec<_>>();
        Ok(Self {
            velocities: vec![Vec3A::ZERO; nodes.len()],
            started: vec![Vec3A::ZERO; nodes.len()],
            settings,
            elements,
            origin: pose.position,
            nodes,
            targets: None,
            prepared_step: 0.0,
            inverted_time: 0.0,
            cage,
        })
    }

    pub fn cage(&self) -> &Arc<SoftCage> {
        &self.cage
    }

    pub fn settings(&self) -> &SoftBodySettings {
        &self.settings
    }

    /// Опора, относительно которой заданы [`Self::positions`]. Может смениться на любом шаге.
    pub fn origin(&self) -> ExactPosition {
        self.origin
    }

    /// Положения узлов относительно [`Self::origin`].
    pub fn positions(&self) -> impl ExactSizeIterator<Item = Vec3> + '_ {
        self.cage
            .nodes
            .iter()
            .zip(&self.nodes)
            .map(|(&rest, node)| rest + node.truncate())
    }

    pub fn velocities(&self) -> impl ExactSizeIterator<Item = Vec3> + '_ {
        self.velocities.iter().map(|&velocity| velocity.into())
    }

    /// Задаёт цели узлов к концу следующего шага: `positions` относительно `origin`. Закреплённые
    /// узлы следуют им точно, остальные — через пружину. Внутри шага цель идёт по прямой от
    /// прежней; до первого вызова прежней целью служит положение узла.
    pub fn set_targets(
        &mut self,
        origin: ExactPosition,
        positions: &[Vec3],
    ) -> Result<(), SoftBodyError> {
        let current = self.target_displacements(origin, positions)?;
        if let Some(targets) = &mut self.targets {
            targets.current = current;
        } else {
            self.targets = Some(Targets {
                previous: self.nodes.iter().copied().map(Vec3A::from_vec4).collect(),
                current,
            });
        }
        Ok(())
    }

    /// Переносит тело в новые цели без деформации и скорости: телепорт или сброс позы.
    pub fn reset_to_targets(
        &mut self,
        origin: ExactPosition,
        positions: &[Vec3],
    ) -> Result<(), SoftBodyError> {
        if origin.to_world().is_none() {
            return Err(SoftBodyError::OutsideWorld);
        }
        let previous_origin = std::mem::replace(&mut self.origin, origin);
        let current = match self.target_displacements(origin, positions) {
            Ok(current) => current,
            Err(error) => {
                self.origin = previous_origin;
                return Err(error);
            }
        };
        for (node, target) in self.nodes.iter_mut().zip(&current) {
            *node = target.extend(node.w);
        }
        self.velocities.fill(Vec3A::ZERO);
        self.inverted_time = 0.0;
        self.targets = Some(Targets {
            previous: current.clone(),
            current,
        });
        Ok(())
    }

    fn target_displacements(
        &self,
        origin: ExactPosition,
        positions: &[Vec3],
    ) -> Result<Vec<Vec3A>, SoftBodyError> {
        if positions.len() != self.nodes.len() {
            return Err(SoftBodyError::TargetCountMismatch);
        }
        let shift = origin.local(self.origin);
        if !shift.is_finite() || positions.iter().any(|position| !position.is_finite()) {
            return Err(SoftBodyError::NonFiniteInput);
        }
        Ok(positions
            .iter()
            .zip(&self.cage.nodes)
            .map(|(&position, &rest)| (position - rest + shift).into())
            .collect())
    }

    /// Сдвиг на целые метры не округляет смещения: их шаг сетки `f32` не крупнее метра.
    fn rebase(&mut self) {
        let sum: Vec3A = self.nodes.iter().copied().map(Vec3A::from_vec4).sum();
        let mean = sum / self.nodes.len() as f32;
        if mean.abs().max_element() <= REBASE_DISTANCE {
            return;
        }
        let shift = mean.round();
        self.origin += Vec3::from(shift);
        for node in &mut self.nodes {
            *node -= shift.extend(0.0);
        }
        if let Some(targets) = &mut self.targets {
            for target in targets.previous.iter_mut().chain(&mut targets.current) {
                *target -= shift;
            }
        }
    }

    fn step(&mut self, dt: f32, gravity: Vec3) {
        self.rebase();
        let settings = self.settings;
        let step = dt / settings.microsteps as f32;
        // Жёстче этого один проход не разрешает волну длиной в ячейку, и тело сминается.
        let cell = self.cage.cell_size();
        let limit = settings.density * (cell / step).powi(2);
        let shear = settings.young_modulus / (2.0 * (1.0 + settings.poisson_ratio));
        // Второй параметр Ламе плюс μ: иначе малые деформации дали бы другой модуль Юнга.
        let bulk = shear / (1.0 - 2.0 * settings.poisson_ratio);
        let stiffness = Stiffness {
            shear: shear.min(limit * MAX_SHEAR_RATIO),
            bulk: bulk.min(limit * MAX_BULK_RATIO),
            step_squared: step * step,
            max_correction: cell,
        };
        if self.prepared_step != step {
            for element in &mut self.elements {
                element.prepare(&self.nodes, stiffness.shear, step);
            }
            self.prepared_step = step;
        }
        let impulse = Vec3A::from(gravity * settings.gravity_scale * step);
        let decay = (-settings.damping * step).exp();
        let frequency = settings.follow_frequency * std::f32::consts::TAU * step;
        let follow = frequency * frequency / (1.0 + frequency * frequency);

        let mut inverted = false;
        for microstep in 1..=settings.microsteps {
            let fraction = microstep as f32 / settings.microsteps as f32;
            self.predict(step, dt, fraction, impulse, decay);
            if let Some(targets) = &self.targets {
                for (node, target) in self.nodes.iter_mut().zip(targets.at(fraction)) {
                    if node.w > 0.0 {
                        *node += ((target - Vec3A::from_vec4(*node)) * follow).extend(0.0);
                    }
                }
            }
            // Встречные проходы не дают порядку тетраэдров вытянуть форму в одну сторону.
            inverted = false;
            let mut solve = |element: &Element| {
                inverted |= element.solve(&mut self.nodes, &self.started, &stiffness);
            };
            if microstep % 2 == 1 {
                self.elements.iter().for_each(&mut solve);
            } else {
                self.elements.iter().rev().for_each(&mut solve);
            }
            if let Some(targets) = &self.targets {
                for (node, target) in self.nodes.iter_mut().zip(targets.at(fraction)) {
                    let offset = Vec3A::from_vec4(*node) - target;
                    if offset.length_squared() > settings.max_displacement.powi(2) {
                        let limited =
                            target + offset.normalize_or_zero() * settings.max_displacement;
                        *node = limited.extend(node.w);
                    }
                }
            }
            for ((velocity, node), started) in self
                .velocities
                .iter_mut()
                .zip(&self.nodes)
                .zip(&self.started)
            {
                *velocity = (Vec3A::from_vec4(*node) - *started) / step;
            }
        }
        if let Some(targets) = &mut self.targets {
            targets.previous.copy_from_slice(&targets.current);
        }
        self.inverted_time = if inverted {
            self.inverted_time + dt
        } else {
            0.0
        };
        if inverted {
            self.untangle((self.inverted_time / UNTANGLE_TIME).min(1.0));
        }
    }

    /// Переносит свободные узлы на долю пути к целям, а без них — к жёстко приложенной форме
    /// покоя. Упругая сила может удерживать спутанную сетку в равновесии бесконечно; при доле 1
    /// тело заведомо раскрыто. Скорости сходятся к средней: импульс свободного тела сохраняется,
    /// вращение гасится.
    fn untangle(&mut self, fraction: f32) {
        let rest = &self.cage.nodes;
        let mut mass = 0.0;
        let (mut rest_center, mut center, mut velocity) = (Vec3A::ZERO, Vec3A::ZERO, Vec3A::ZERO);
        let free = self.nodes.iter().zip(rest).zip(&self.velocities);
        for ((node, &rest), &node_velocity) in free.filter(|((node, _), _)| node.w > 0.0) {
            let (weight, rest) = (node.w.recip(), Vec3A::from(rest));
            mass += weight;
            rest_center += rest * weight;
            center += (rest + Vec3A::from_vec4(*node)) * weight;
            velocity += node_velocity * weight;
        }
        rest_center /= mass;
        center /= mass;
        velocity /= mass;
        let mut covariance = Mat3A::ZERO;
        for (node, &rest) in self.nodes.iter().zip(rest).filter(|(node, _)| node.w > 0.0) {
            let arm = (Vec3A::from(rest) - rest_center) * node.w.recip();
            let offset = Vec3A::from(rest) + Vec3A::from_vec4(*node) - center;
            covariance += Mat3A::from_cols(offset * arm.x, offset * arm.y, offset * arm.z);
        }
        let rotation = Mat3A::from_quat(closest_rotation(&covariance));
        for (index, node) in self.nodes.iter_mut().enumerate() {
            if node.w == 0.0 {
                continue;
            }
            let goal = self.targets.as_ref().map_or_else(
                || {
                    let rest = Vec3A::from(rest[index]);
                    center + rotation * (rest - rest_center) - rest
                },
                |targets| targets.current[index],
            );
            *node += ((goal - Vec3A::from_vec4(*node)) * fraction).extend(0.0);
            let node_velocity = &mut self.velocities[index];
            *node_velocity += (velocity - *node_velocity) * fraction;
        }
    }

    /// Двигает свободные узлы по скорости, закреплённые — точно в цель.
    fn predict(&mut self, step: f32, dt: f32, fraction: f32, impulse: Vec3A, decay: f32) {
        for (index, ((node, velocity), started)) in self
            .nodes
            .iter_mut()
            .zip(&self.velocities)
            .zip(&mut self.started)
            .enumerate()
        {
            *started = Vec3A::from_vec4(*node);
            let target = self.targets.as_ref().map(|targets| {
                let motion = targets.current[index] - targets.previous[index];
                (targets.previous[index] + motion * fraction, motion / dt)
            });
            let moved = if node.w > 0.0 {
                let carried = target.map_or(Vec3A::ZERO, |(_, velocity)| velocity);
                *started + (carried + (*velocity - carried) * decay + impulse) * step
            } else {
                target.map_or(*started, |(position, _)| position)
            };
            *node = moved.extend(node.w);
        }
    }
}

impl Targets {
    /// Равные цели дают точно то же значение при любой доле.
    fn at(&self, fraction: f32) -> impl Iterator<Item = Vec3A> + '_ {
        self.previous
            .iter()
            .zip(&self.current)
            .map(move |(&previous, &current)| previous + (current - previous) * fraction)
    }
}

impl Element {
    /// Отклик узлов на силы с учётом массы и девиаторной связи.
    #[inline]
    fn respond(&self, forces: &[Vec3A; 4]) -> [Vec3A; 4] {
        self.response.map(|row| {
            forces[0] * row.x + forces[1] * row.y + forces[2] * row.z + forces[3] * row.w
        })
    }

    /// Матрица (M + h²K)⁻¹ девиаторной связи; строки и столбцы закреплённых узлов нулевые.
    /// Она не зависит от деформации. Множитель 2: вблизи покоя объёмный член −μ·(det F − 1)
    /// удваивает жёсткость сдвига, и без него короткие волны раскачиваются.
    fn prepare(&mut self, nodes: &[Vec4], shear: f32, step: f32) {
        let scale = 2.0 * f64::from(self.volume * shear) * f64::from(step * step);
        let [b, c, d] = self.gradients.map(|gradient| gradient.as_dvec3());
        let gradients = [-(b + c + d), b, c, d];
        let masses = self.nodes.map(|node| f64::from(nodes[node as usize].w));
        let matrix = DMat4::from_cols_array_2d(&std::array::from_fn(|column| {
            std::array::from_fn(|row| {
                let identity = if row == column { 1.0 } else { 0.0 };
                identity + masses[row] * scale * gradients[row].dot(gradients[column])
            })
        }));
        let response = matrix.inverse() * DMat4::from_diagonal(DVec4::from_array(masses));
        self.response = response
            .transpose()
            .to_cols_array_2d()
            .map(|row| DVec4::from_array(row).as_vec4());
    }

    /// Девиаторная связь F и объёмная det F решаются вместе: по отдельности они не уравновешены в
    /// покое. Правая часть записана через упругую силу, которая при F = I точно равна нулю.
    /// Возвращает, был ли тетраэдр вывернут.
    #[inline]
    fn solve(&self, nodes: &mut [Vec4], started: &[Vec3A], stiffness: &Stiffness) -> bool {
        let [a, b, c, d] = self.nodes.map(|node| nodes[node as usize]);
        let origin = Vec3A::from_vec4(a);
        let edges = [b, c, d].map(|node| Vec3A::from_vec4(node) - origin);
        let [p, q, r] = self.gradients;
        let column = |axis: usize| edges[0] * p[axis] + edges[1] * q[axis] + edges[2] * r[axis];
        let deformation = Mat3A::from_cols(
            Vec3A::X + column(0),
            Vec3A::Y + column(1),
            Vec3A::Z + column(2),
        );
        let cofactor = Mat3A::from_cols(
            deformation.y_axis.cross(deformation.z_axis),
            deformation.z_axis.cross(deformation.x_axis),
            deformation.x_axis.cross(deformation.y_axis),
        );
        let with_first = |[b, c, d]: [Vec3A; 3]| [-(b + c + d), b, c, d];
        let stretch = with_first(self.gradients.map(|gradient| deformation * gradient));
        let volume = with_first(self.gradients.map(|gradient| cofactor * gradient));
        let strain = deformation.x_axis.dot(cofactor.x_axis) - 1.0;
        let scale = self.volume * stiffness.step_squared;
        let shear = scale * stiffness.shear;
        let bulk = scale * stiffness.bulk;
        // Вязкость объёмной связи длиной в микрошаг: один несимметричный проход сам по себе
        // раскачивает жёсткий объём, и покой становится неустойчивым.
        let motion = self
            .nodes
            .map(|node| Vec3A::from_vec4(nodes[node as usize]) - started[node as usize]);
        let rate = volume[1].dot(motion[1] - motion[0])
            + volume[2].dot(motion[2] - motion[0])
            + volume[3].dot(motion[3] - motion[0]);
        // Вывернутому тетраэдру вязкость мешала бы раскрыться.
        let (damped_strain, bulk) = if strain > -1.0 {
            ((strain + rate) * 0.5, bulk * 2.0)
        } else {
            (strain, bulk)
        };
        let pressure = shear - bulk * damped_strain;
        let forces: [Vec3A; 4] =
            std::array::from_fn(|corner| volume[corner] * pressure - stretch[corner] * shear);

        let stretched = self.respond(&forces);
        let along_volume = self.respond(&volume);
        let dot = |first: &[Vec3A; 4], second: &[Vec3A; 4]| -> f32 {
            first
                .iter()
                .zip(second)
                .map(|(first, second)| first.dot(*second))
                .sum()
        };
        let multiplier =
            bulk * dot(&volume, &stretched) / (1.0 + bulk * dot(&volume, &along_volume));
        let corrections: [Vec3A; 4] =
            std::array::from_fn(|corner| stretched[corner] - along_volume[corner] * multiplier);
        let largest = corrections
            .iter()
            .map(|correction| correction.length_squared())
            .fold(0.0, f32::max);
        // Общий множитель четырёх узлов сохраняет импульс.
        let limit = if largest > stiffness.max_correction * stiffness.max_correction {
            stiffness.max_correction / largest.sqrt()
        } else {
            1.0
        };
        for (node, correction) in self.nodes.into_iter().zip(corrections) {
            nodes[node as usize] += (correction * limit).extend(0.0);
        }
        strain < INVERTED_VOLUME - 1.0
    }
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

/// Один шаг всех тел. Каждое тело считает один поток, поэтому результат не зависит от `threads`.
pub fn step_soft_bodies(
    bodies: &mut [SoftBody],
    dt: f32,
    gravity: Vec3,
    threads: NonZeroUsize,
) -> Result<(), SoftBodyError> {
    step_on_workers(bodies, dt, gravity, threads).map(|_| ())
}

/// Возвращает число занятых потоков.
pub(super) fn step_on_workers(
    bodies: &mut [SoftBody],
    dt: f32,
    gravity: Vec3,
    threads: NonZeroUsize,
) -> Result<usize, SoftBodyError> {
    if !dt.is_finite() || dt <= 0.0 {
        return Err(SoftBodyError::InvalidTimeStep);
    }
    if !gravity.is_finite() {
        return Err(SoftBodyError::NonFiniteInput);
    }
    let workers = threads.get().min(bodies.len());
    if workers <= 1 {
        for body in bodies {
            body.step(dt, gravity);
        }
        return Ok(workers);
    }
    let queue = Mutex::new(bodies.iter_mut());
    let work = || {
        loop {
            let body = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some(body) = body else { break };
            body.step(dt, gravity);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..workers {
            scope.spawn(work);
        }
        work();
    });
    Ok(workers)
}
