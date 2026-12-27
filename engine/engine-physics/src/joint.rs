//! Соединения тел: описание, решение скоростей в общем цикле солвера и коррекция поз.
//!
//! Знак всех величин — «владелец относительно второго тела»: импульс `+P` получает владелец,
//! `-P` — второе тело или мир.

use std::collections::BTreeMap;

use glam::{Mat3, Quat, Vec3};

use crate::solver::SolverBody;
use crate::world::{Body, BodyHandle, PhysicsWorldError, SOLVER_ITERATIONS};
use crate::{ExactPose, ExactPosition, Pose};

/// Наибольший сдвиг центра масс коррекцией соединений за подшаг, м.
const MAX_LINEAR_CORRECTION: f32 = 0.2;
/// Наибольший поворот тела коррекцией соединений за подшаг, рад.
const MAX_ANGULAR_CORRECTION: f32 = 0.2;
/// Ошибка соединения, которую коррекция поз не трогает: иначе покоящиеся тела дрожат.
const LINEAR_TOLERANCE: f32 = 1.0e-4;
const ANGULAR_TOLERANCE: f32 = 1.0e-4;

/// Хендл соединения. Соединения решаются по возрастанию хендла.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct JointHandle(pub u64);

/// Мотор шарнира: стремится к угловой скорости `speed` (рад/с) моментом не больше `max_torque`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HingeMotor {
    pub speed: f32,
    pub max_torque: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind {
    /// Сохраняет взаимное положение и поворот тел.
    Fixed,
    /// Совмещает якоря, вращение свободно.
    BallSocket,
    /// Совмещает якоря и оставляет вращение вокруг оси. Угол владельца относительно второго тела
    /// отсчитывается от `relative_rotation`, пределы заданы в радианах.
    Hinge {
        limits: Option<[f32; 2]>,
        motor: Option<HingeMotor>,
    },
    /// Держит расстояние между якорями в пределах `min..=max`; равные пределы дают жёсткий стержень.
    Distance { min: f32, max: f32 },
    /// Пружина с демпфером между якорями: Н/м и Н·с/м.
    Spring {
        rest_length: f32,
        stiffness: f32,
        damping: f32,
    },
}

/// Соединение владельца `body` со вторым телом или с миром.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointDesc {
    pub body: BodyHandle,
    /// `None` — второй якорь закреплён в мире.
    pub connected: Option<BodyHandle>,
    pub kind: JointKind,
    /// Якорь в локальных координатах владельца, без масштаба.
    pub anchor: Vec3,
    /// Якорь в локальных координатах второго тела, а если его нет — смещение от `world_origin`
    /// в осях мира.
    pub connected_anchor: Vec3,
    /// Опора якоря, закреплённого в мире; со вторым телом не используется.
    pub world_origin: ExactPosition,
    /// Ось шарнира в локальных координатах владельца; нормируется при вставке.
    pub axis: Vec3,
    /// Поворот владельца относительно второго тела (или мира), который соединение считает нулевым.
    pub relative_rotation: Quat,
    /// Разрешает контакты между соединёнными телами.
    pub collide_connected: bool,
    /// Сила реакции в ньютонах, выше которой соединение рвётся.
    pub break_force: Option<f32>,
    /// Момент реакции в Н·м, выше которого соединение рвётся.
    pub break_torque: Option<f32>,
}

impl JointDesc {
    /// Соединение по текущим позам: второй якорь совпадает с якорем владельца, взаимный поворот
    /// становится нулевым.
    pub fn from_poses(
        kind: JointKind,
        body: (BodyHandle, impl Into<ExactPose>),
        connected: Option<(BodyHandle, ExactPose)>,
        anchor: Vec3,
        axis: Vec3,
    ) -> Self {
        let (body, pose) = (body.0, body.1.into());
        let world_origin = pose.point(anchor);
        let (connected, frame) = connected.unzip();
        let frame = frame.unwrap_or(ExactPose {
            position: world_origin,
            rotation: Quat::IDENTITY,
        });
        Self {
            body,
            connected,
            kind,
            anchor,
            connected_anchor: frame.rotation.inverse() * world_origin.local(frame.position),
            world_origin,
            axis,
            relative_rotation: (frame.rotation.inverse() * pose.rotation).normalize(),
            collide_connected: false,
            break_force: None,
            break_torque: None,
        }
    }

    /// Система второго якоря: поза второго тела или опора в мире.
    fn frame(&self, connected: Option<&Body>) -> ExactPose {
        connected.map_or(
            ExactPose {
                position: self.world_origin,
                rotation: Quat::IDENTITY,
            },
            |body| body.pose,
        )
    }

    /// Проверяет числа и участников без обращения к миру.
    pub fn validate(&self) -> Result<(), PhysicsWorldError> {
        let finite = self.anchor.is_finite()
            && self.connected_anchor.is_finite()
            && self.world_origin.to_world().is_some()
            && self.axis.is_finite()
            && self.relative_rotation.is_finite()
            && self.relative_rotation.length_squared() > 1.0e-6;
        let limit_valid =
            |limit: Option<f32>| limit.is_none_or(|value| value.is_finite() && value > 0.0);
        let kind_valid = match self.kind {
            JointKind::Fixed | JointKind::BallSocket => true,
            JointKind::Hinge { limits, motor } => {
                self.axis.length_squared() > 1.0e-12
                    && self.axis.length_squared().is_finite()
                    && limits.is_none_or(|[min, max]| {
                        let range = -std::f32::consts::PI..=std::f32::consts::PI;
                        range.contains(&min) && range.contains(&max) && min <= max
                    })
                    && motor.is_none_or(|motor| {
                        motor.speed.is_finite()
                            && motor.max_torque.is_finite()
                            && motor.max_torque >= 0.0
                    })
            }
            JointKind::Distance { min, max } => {
                min.is_finite() && max.is_finite() && min >= 0.0 && min <= max
            }
            JointKind::Spring {
                rest_length,
                stiffness,
                damping,
            } => [rest_length, stiffness, damping]
                .into_iter()
                .all(|value| value.is_finite() && value >= 0.0),
        };
        if finite
            && kind_valid
            && limit_valid(self.break_force)
            && limit_valid(self.break_torque)
            && self.connected != Some(self.body)
        {
            Ok(())
        } else {
            Err(PhysicsWorldError::InvalidJoint)
        }
    }

    fn locks(&self, axis: Vec3) -> AngularLock {
        match self.kind {
            JointKind::Fixed => AngularLock::All,
            JointKind::Hinge { .. } => AngularLock::Perpendicular(axis),
            _ => AngularLock::Free,
        }
    }

    fn has_block(&self) -> bool {
        matches!(
            self.kind,
            JointKind::Fixed | JointKind::BallSocket | JointKind::Hinge { .. }
        )
    }
}

/// Накопленные импульсы подшага; переносятся в следующий как warm start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct JointImpulses {
    linear: Vec3,
    angular: Vec3,
    /// Мотор, стержень или пружина вдоль оси.
    drive: f32,
    lower: f32,
    upper: f32,
}

#[cfg(test)]
impl JointImpulses {
    pub(crate) fn bits(self) -> [u32; 9] {
        [
            self.linear.x,
            self.linear.y,
            self.linear.z,
            self.angular.x,
            self.angular.y,
            self.angular.z,
            self.drive,
            self.lower,
            self.upper,
        ]
        .map(f32::to_bits)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Joint {
    pub(crate) desc: JointDesc,
    pub(crate) impulses: JointImpulses,
}

impl Joint {
    pub(crate) fn new(mut desc: JointDesc) -> Self {
        desc.axis = desc.axis.normalize_or(Vec3::Y);
        desc.relative_rotation = desc.relative_rotation.normalize();
        Self {
            desc,
            impulses: JointImpulses::default(),
        }
    }

    /// Мотор шарнира с ненулевой скоростью: остров с ним не засыпает.
    pub(crate) fn is_driven(&self) -> bool {
        matches!(
            self.desc.kind,
            JointKind::Hinge { motor: Some(motor), .. }
                if motor.speed != 0.0 && motor.max_torque > 0.0
        )
    }

    /// Второй участник относительно `handle`; `None`, если тело не участвует или второе — мир.
    pub(crate) fn partner(&self, handle: BodyHandle) -> Option<BodyHandle> {
        if self.desc.body == handle {
            self.desc.connected
        } else if self.desc.connected == Some(handle) {
            Some(self.desc.body)
        } else {
            None
        }
    }

    pub(crate) fn involves(&self, handle: BodyHandle) -> bool {
        self.desc.body == handle || self.desc.connected == Some(handle)
    }

    /// Сила и момент реакции за подшаг.
    fn reaction(&self, dt: f32) -> (f32, f32) {
        let impulses = &self.impulses;
        let axial = impulses.drive + impulses.lower - impulses.upper;
        match self.desc.kind {
            JointKind::Distance { .. } | JointKind::Spring { .. } => (axial.abs() / dt, 0.0),
            JointKind::Hinge { .. } => (
                impulses.linear.length() / dt,
                impulses.angular.length().hypot(axial) / dt,
            ),
            JointKind::Fixed | JointKind::BallSocket => (
                impulses.linear.length() / dt,
                impulses.angular.length() / dt,
            ),
        }
    }

    /// Реакция, если она превысила предел разрыва.
    pub(crate) fn breaking_reaction(&self, dt: f32) -> Option<(f32, f32)> {
        let (force, torque) = self.reaction(dt);
        let exceeds = |limit: Option<f32>, value: f32| limit.is_some_and(|limit| value > limit);
        (exceeds(self.desc.break_force, force) || exceeds(self.desc.break_torque, torque))
            .then_some((force, torque))
    }
}

#[derive(Clone, Copy)]
enum AngularLock {
    Free,
    All,
    Perpendicular(Vec3),
}

/// Массовые свойства участника в точке якоря.
#[derive(Clone, Copy)]
struct Arm {
    inverse_mass: f32,
    inverse_inertia: Mat3,
    radius: Vec3,
}

impl Arm {
    const WORLD: Self = Self {
        inverse_mass: 0.0,
        inverse_inertia: Mat3::ZERO,
        radius: Vec3::ZERO,
    };

    fn linear_response(&self, impulse: Vec3) -> Vec3 {
        impulse * self.inverse_mass
            + (self.inverse_inertia * self.radius.cross(impulse)).cross(self.radius)
    }

    fn angular_from_linear(&self, impulse: Vec3) -> Vec3 {
        self.inverse_inertia * self.radius.cross(impulse)
    }
}

/// Совместное решение трёх линейных и до трёх угловых строк через дополнение Шура. Угловые строки
/// без эффективной массы (`lock_rotation` у обоих тел) выпадают: их обратная матрица нулевая.
#[derive(Clone, Copy)]
struct Block {
    angular: Mat3,
    angular_from_linear: Mat3,
    angular_inverse: Mat3,
    linear_inverse: Mat3,
}

impl Block {
    fn new(first: Arm, second: Arm, lock: AngularLock) -> Self {
        let linear =
            from_columns(|axis| first.linear_response(axis) + second.linear_response(axis));
        let angular_from_linear =
            from_columns(|axis| first.angular_from_linear(axis) + second.angular_from_linear(axis));
        let angular = first.inverse_inertia + second.inverse_inertia;
        let angular_inverse = match lock {
            AngularLock::Free => Mat3::ZERO,
            AngularLock::All => finite_inverse(angular),
            AngularLock::Perpendicular(axis) => plane_inverse(angular, axis),
        };
        let schur =
            linear - angular_from_linear.transpose() * angular_inverse * angular_from_linear;
        Self {
            angular,
            angular_from_linear,
            angular_inverse,
            linear_inverse: finite_inverse(schur),
        }
    }

    /// Импульсы, которые обнуляют линейную и заблокированную часть угловой ошибки.
    fn solve(&self, linear: Vec3, angular: Vec3) -> (Vec3, Vec3) {
        let coupled = self.angular_from_linear.transpose() * (self.angular_inverse * angular);
        let linear_impulse = self.linear_inverse * (coupled - linear);
        let angular_impulse =
            -(self.angular_inverse * (angular + self.angular_from_linear * linear_impulse));
        (linear_impulse, angular_impulse)
    }

    /// Единичный момент вдоль `axis` вместе с реакцией блока, чтобы строка оси не нарушала якорь.
    fn axial(&self, axis: Vec3) -> Axial {
        let spin = self.angular * axis;
        let (linear, angular) = self.solve(self.angular_from_linear.transpose() * axis, spin);
        let rate = axis.dot(spin + self.angular * angular + self.angular_from_linear * linear);
        // Разность близких величин может дать шум вместо нуля: такая строка неразрешима.
        let solvable =
            rate.is_finite() && rate > f32::MIN_POSITIVE && rate > 1.0e-6 * axis.dot(spin);
        Axial {
            axis,
            linear,
            angular,
            mass: if solvable { rate.recip() } else { 0.0 },
        }
    }
}

/// Строка вдоль оси: мотор и пределы угла (момент) либо стержень, пределы и пружина (сила).
#[derive(Clone, Copy)]
struct Axial {
    axis: Vec3,
    /// Реакция блока на единичный момент оси.
    linear: Vec3,
    angular: Vec3,
    /// Эффективная масса строки; ноль — строка неразрешима и пропускается.
    mass: f32,
}

impl Axial {
    fn linear(first: Arm, second: Arm, axis: Vec3) -> Self {
        let rate = axis.dot(first.linear_response(axis) + second.linear_response(axis));
        let solvable = rate.is_finite() && rate > f32::MIN_POSITIVE;
        Self {
            axis,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            mass: if solvable { rate.recip() } else { 0.0 },
        }
    }
}

fn from_columns(column: impl Fn(Vec3) -> Vec3) -> Mat3 {
    Mat3::from_cols(column(Vec3::X), column(Vec3::Y), column(Vec3::Z))
}

fn finite_inverse(matrix: Mat3) -> Mat3 {
    matrix
        .try_inverse()
        .filter(|inverse| inverse.is_finite())
        .unwrap_or(Mat3::ZERO)
}

/// Обратная матрица сужения `matrix` на плоскость, перпендикулярную `axis`.
fn plane_inverse(matrix: Mat3, axis: Vec3) -> Mat3 {
    let (first, second) = axis.any_orthonormal_pair();
    let (image_first, image_second) = (matrix * first, matrix * second);
    let a = first.dot(image_first);
    let b = first.dot(image_second);
    let c = second.dot(image_second);
    let determinant = a * c - b * b;
    if !determinant.is_finite() || determinant <= f32::MIN_POSITIVE {
        return Mat3::ZERO;
    }
    let inverse = from_columns(|value| {
        let (x, y) = (first.dot(value), second.dot(value));
        (first * (c * x - b * y) + second * (a * y - b * x)) / determinant
    });
    if inverse.is_finite() {
        inverse
    } else {
        Mat3::ZERO
    }
}

/// Поворот владельца относительно опорного; при нулевой ошибке они совпадают в заблокированных осях.
fn angular_error(rotation: Quat, reference: Quat, lock: AngularLock) -> Vec3 {
    match lock {
        AngularLock::Free => Vec3::ZERO,
        AngularLock::All => rotation_vector(rotation * reference.inverse()),
        AngularLock::Perpendicular(axis) => {
            let reference_axis = reference * (rotation.inverse() * axis);
            let cross = reference_axis.cross(axis);
            let sine = cross.length();
            let cosine = reference_axis.dot(axis);
            if sine > 1.0e-6 {
                cross * (sine.atan2(cosine) / sine)
            } else if cosine < 0.0 {
                axis.any_orthonormal_vector() * std::f32::consts::PI
            } else {
                Vec3::ZERO
            }
        }
    }
}

/// Кратчайший поворот как ось, умноженная на угол.
fn rotation_vector(rotation: Quat) -> Vec3 {
    let sign = if rotation.w < 0.0 { -1.0 } else { 1.0 };
    let imaginary = Vec3::new(rotation.x, rotation.y, rotation.z) * sign;
    let sine = imaginary.length();
    if sine > 1.0e-9 {
        imaginary * (2.0 * sine.atan2(rotation.w * sign) / sine)
    } else {
        imaginary * 2.0
    }
}

/// Угол владельца вокруг `axis` относительно опорного поворота. При пределах, близких к ±180°,
/// выбирается представление, ближайшее к их середине.
fn hinge_angle(rotation: Quat, reference: Quat, axis: Vec3, [min, max]: [f32; 2]) -> f32 {
    let delta = rotation * reference.inverse();
    let sine = Vec3::new(delta.x, delta.y, delta.z).dot(axis);
    let angle = 2.0 * sine.atan2(delta.w);
    let turn = std::f32::consts::TAU;
    angle - ((angle - 0.5 * (min + max)) / turn).round() * turn
}

/// Направление от второго якоря к якорю владельца и расстояние между ними.
fn separation(first: ExactPosition, second: ExactPosition) -> (Vec3, f32) {
    let delta = first.local(second);
    let length = delta.length();
    if length > 1.0e-6 {
        (delta / length, length)
    } else {
        // Совпавшие якоря не задают направления; фиксированная ось сохраняет детерминизм.
        (Vec3::Y, length)
    }
}

#[derive(Clone, Copy)]
struct Drive {
    speed: f32,
    /// Мягкость пружины; ноль — жёсткая строка.
    softness: f32,
    bias: f32,
    mass: f32,
    max_impulse: f32,
}

/// Соединение, подготовленное к решению скоростей острова.
pub(crate) struct JointConstraint {
    pub(crate) handle: JointHandle,
    pub(crate) impulses: JointImpulses,
    first: usize,
    second: usize,
    /// Плечи якорей от центров масс участников.
    first_radius: Vec3,
    second_radius: Vec3,
    block: Option<Block>,
    axial: Option<Axial>,
    axial_is_linear: bool,
    drive: Option<Drive>,
    /// Наибольшие скорости к нижнему и верхнему пределу: зазор, делённый на шаг.
    lower_speed: Option<f32>,
    upper_speed: Option<f32>,
}

impl JointConstraint {
    pub(crate) fn new(
        handle: JointHandle,
        joint: &Joint,
        (first, first_body): (usize, &Body),
        (second, second_body): (usize, Option<&Body>),
        dt: f32,
    ) -> Self {
        let desc = &joint.desc;
        let first_point = first_body.pose.point(desc.anchor);
        let frame = desc.frame(second_body);
        let second_point = frame.point(desc.connected_anchor);
        let first_arm = Arm {
            inverse_mass: first_body.solver_inverse_mass(),
            inverse_inertia: first_body.solver_inverse_inertia_world(),
            radius: first_point.local(first_body.center_of_mass_world()),
        };
        let second_arm = second_body.map_or(Arm::WORLD, |body| Arm {
            inverse_mass: body.solver_inverse_mass(),
            inverse_inertia: body.solver_inverse_inertia_world(),
            radius: second_point.local(body.center_of_mass_world()),
        });
        let hinge_axis = first_body.pose.rotation * desc.axis;
        let block = desc
            .has_block()
            .then(|| Block::new(first_arm, second_arm, desc.locks(hinge_axis)));
        let mut constraint = Self {
            handle,
            impulses: joint.impulses,
            first,
            second,
            first_radius: first_arm.radius,
            second_radius: second_arm.radius,
            block,
            axial: None,
            axial_is_linear: false,
            drive: None,
            lower_speed: None,
            upper_speed: None,
        };
        // Допустимая скорость к пределу: за шаг строка подходит к нему вплотную, но не дальше.
        let speed = |gap: f32| gap.max(0.0) / dt;
        match desc.kind {
            JointKind::Hinge { limits, motor } if limits.is_some() || motor.is_some() => {
                let axial = block.expect("hinge has a block").axial(hinge_axis);
                constraint.axial = Some(axial);
                constraint.drive = motor.map(|motor| Drive {
                    speed: motor.speed,
                    softness: 0.0,
                    bias: 0.0,
                    mass: axial.mass,
                    max_impulse: motor.max_torque * dt,
                });
                if let Some([min, max]) = limits {
                    let reference = frame.rotation * desc.relative_rotation;
                    let rotation = first_body.pose.rotation;
                    let angle = hinge_angle(rotation, reference, hinge_axis, [min, max]);
                    constraint.lower_speed = Some(speed(angle - min));
                    constraint.upper_speed = Some(speed(max - angle));
                }
            }
            JointKind::Distance { min, max } => {
                let (axis, length) = separation(first_point, second_point);
                let axial = Axial::linear(first_arm, second_arm, axis);
                constraint.axial = Some(axial);
                constraint.axial_is_linear = true;
                if min == max {
                    constraint.drive = Some(Drive {
                        speed: 0.0,
                        softness: 0.0,
                        bias: 0.0,
                        mass: axial.mass,
                        max_impulse: f32::INFINITY,
                    });
                } else {
                    // Длина не бывает отрицательной. При совпадении якорей нижний
                    // предел 0 мешал бы свободному движению вдоль запасной оси.
                    constraint.lower_speed = (min > 0.0).then(|| speed(length - min));
                    constraint.upper_speed = Some(speed(max - length));
                }
            }
            JointKind::Spring {
                rest_length,
                stiffness,
                damping,
            } => {
                let (axis, length) = separation(first_point, second_point);
                let axial = Axial::linear(first_arm, second_arm, axis);
                constraint.axial = Some(axial);
                constraint.axial_is_linear = true;
                // Неявная схема: пружина устойчива при любой жёсткости и шаге.
                let softness = (dt * (damping + dt * stiffness)).recip();
                let mass = (axial.mass.recip() + softness).recip();
                if softness.is_finite() && mass.is_finite() {
                    constraint.drive = Some(Drive {
                        speed: 0.0,
                        softness,
                        bias: (length - rest_length) * dt * stiffness * softness,
                        mass,
                        max_impulse: f32::INFINITY,
                    });
                }
            }
            _ => {}
        }
        // Смена настроек могла выключить строку: её прежний импульс нельзя ни применить, ни
        // считать реакцией.
        let solvable = constraint.axial.is_some_and(|axial| axial.mass > 0.0);
        if !solvable || constraint.drive.is_none() {
            constraint.impulses.drive = 0.0;
        }
        if !solvable || constraint.lower_speed.is_none() {
            constraint.impulses.lower = 0.0;
        }
        if !solvable || constraint.upper_speed.is_none() {
            constraint.impulses.upper = 0.0;
        }
        constraint
    }

    pub(crate) fn warm_start(&mut self, bodies: &mut [SolverBody]) {
        self.apply(bodies, self.impulses.linear, self.impulses.angular);
        if let Some(axial) = self.axial.filter(|axial| axial.mass > 0.0) {
            // Реакция блока на строку оси уже лежит в его накопленных импульсах.
            let impulse = self.impulses.drive + self.impulses.lower - self.impulses.upper;
            if self.axial_is_linear {
                self.apply(bodies, axial.axis * impulse, Vec3::ZERO);
            } else {
                self.apply(bodies, Vec3::ZERO, axial.axis * impulse);
            }
        }
    }

    pub(crate) fn solve(&mut self, bodies: &mut [SolverBody]) {
        if let Some(block) = self.block {
            let (linear, angular) = block.solve(
                self.relative_velocity(bodies),
                self.relative_angular_velocity(bodies),
            );
            self.impulses.linear += linear;
            self.impulses.angular += angular;
            self.apply(bodies, linear, angular);
        }
        let Some(axial) = self.axial.filter(|axial| axial.mass > 0.0) else {
            return;
        };
        if let Some(drive) = self.drive {
            let error = self.axial_speed(bodies, axial.axis) - drive.speed
                + drive.bias
                + drive.softness * self.impulses.drive;
            let old = self.impulses.drive;
            self.impulses.drive =
                (old - drive.mass * error).clamp(-drive.max_impulse, drive.max_impulse);
            self.apply_axial(bodies, axial, self.impulses.drive - old);
        }
        if let Some(lower_speed) = self.lower_speed {
            let speed = self.axial_speed(bodies, axial.axis);
            let old = self.impulses.lower;
            self.impulses.lower = (old - axial.mass * (speed + lower_speed)).max(0.0);
            self.apply_axial(bodies, axial, self.impulses.lower - old);
        }
        if let Some(upper_speed) = self.upper_speed {
            let speed = self.axial_speed(bodies, axial.axis);
            let old = self.impulses.upper;
            self.impulses.upper = (old + axial.mass * (speed - upper_speed)).max(0.0);
            self.apply_axial(bodies, axial, old - self.impulses.upper);
        }
    }

    fn relative_velocity(&self, bodies: &[SolverBody]) -> Vec3 {
        bodies[self.first].velocity_at(self.first_radius)
            - bodies[self.second].velocity_at(self.second_radius)
    }

    fn relative_angular_velocity(&self, bodies: &[SolverBody]) -> Vec3 {
        bodies[self.first].angular_velocity - bodies[self.second].angular_velocity
    }

    fn axial_speed(&self, bodies: &[SolverBody], axis: Vec3) -> f32 {
        if self.axial_is_linear {
            self.relative_velocity(bodies).dot(axis)
        } else {
            self.relative_angular_velocity(bodies).dot(axis)
        }
    }

    fn apply_axial(&mut self, bodies: &mut [SolverBody], axial: Axial, impulse: f32) {
        if self.axial_is_linear {
            self.apply(bodies, axial.axis * impulse, Vec3::ZERO);
            return;
        }
        let (linear, angular) = (axial.linear * impulse, axial.angular * impulse);
        self.impulses.linear += linear;
        self.impulses.angular += angular;
        self.apply(bodies, linear, axial.axis * impulse + angular);
    }

    fn apply(&self, bodies: &mut [SolverBody], linear: Vec3, angular: Vec3) {
        bodies[self.first].apply_impulse(self.first_radius, linear);
        bodies[self.first].apply_angular_impulse(angular);
        bodies[self.second].apply_impulse(self.second_radius, -linear);
        bodies[self.second].apply_angular_impulse(-angular);
    }
}

/// Поза участника во время коррекции.
#[derive(Clone, Copy)]
struct CorrectionBody {
    center: ExactPosition,
    rotation: Quat,
    center_local: Vec3,
    inverse_mass: f32,
    inverse_inertia_local: Mat3,
}

impl CorrectionBody {
    fn world(origin: ExactPosition) -> Self {
        Self {
            center: origin,
            rotation: Quat::IDENTITY,
            center_local: Vec3::ZERO,
            inverse_mass: 0.0,
            inverse_inertia_local: Mat3::ZERO,
        }
    }

    fn from_body(body: &Body) -> Self {
        Self {
            center: body.center_of_mass_world(),
            rotation: body.pose.rotation,
            center_local: body.center_of_mass_local,
            inverse_mass: body.solver_inverse_mass(),
            inverse_inertia_local: if body.held {
                Mat3::ZERO
            } else {
                body.inverse_inertia_local
            },
        }
    }

    fn point(&self, local: Vec3) -> ExactPosition {
        self.center + self.rotation * (local - self.center_local)
    }

    fn arm(&self, point: ExactPosition) -> Arm {
        let rotation = Mat3::from_quat(self.rotation);
        Arm {
            inverse_mass: self.inverse_mass,
            inverse_inertia: rotation * self.inverse_inertia_local * rotation.transpose(),
            radius: point.local(self.center),
        }
    }

    fn apply(&mut self, arm: Arm, linear: Vec3, angular: Vec3) {
        self.center += linear * arm.inverse_mass;
        let turn = arm.inverse_inertia * (arm.radius.cross(linear) + angular);
        self.rotation = (Quat::from_scaled_axis(turn) * self.rotation).normalize();
    }
}

/// Позы, к которым коррекция хочет привести dynamic-тела после интегрирования. Сдвиг центра масс и
/// поворот ограничены; применяет их мир после проверки препятствий.
pub(crate) fn position_targets(
    bodies: &BTreeMap<BodyHandle, Body>,
    joints: &BTreeMap<JointHandle, Joint>,
) -> Vec<(BodyHandle, ExactPose)> {
    let awake = |handle: BodyHandle| {
        bodies
            .get(&handle)
            .is_some_and(|body| body.is_movable() && !body.sleeping)
    };
    let active: Vec<&JointDesc> = joints
        .values()
        .map(|joint| &joint.desc)
        .filter(|desc| {
            !matches!(desc.kind, JointKind::Spring { .. })
                && (awake(desc.body) || desc.connected.is_some_and(awake))
        })
        .collect();
    let mut states: BTreeMap<BodyHandle, CorrectionBody> = BTreeMap::new();
    for desc in &active {
        for handle in std::iter::once(desc.body).chain(desc.connected) {
            if let Some(body) = bodies.get(&handle) {
                states
                    .entry(handle)
                    .or_insert_with(|| CorrectionBody::from_body(body));
            }
        }
    }
    for _ in 0..SOLVER_ITERATIONS {
        let mut corrected = false;
        for desc in &active {
            corrected |= correct_joint(desc, &mut states);
        }
        if !corrected {
            break;
        }
    }

    let mut targets = Vec::new();
    for (handle, state) in states {
        let body = &bodies[&handle];
        if !body.is_movable() {
            continue;
        }
        let start = CorrectionBody::from_body(body);
        let shift = state.center.local(start.center);
        let turn = rotation_vector(state.rotation * start.rotation.inverse());
        if (shift == Vec3::ZERO && state.rotation == start.rotation)
            || !shift.is_finite()
            || !turn.is_finite()
        {
            continue;
        }
        let center = start.center + shift.clamp_length_max(MAX_LINEAR_CORRECTION);
        let turn = Quat::from_scaled_axis(turn.clamp_length_max(max_turn(body)));
        let rotation = (turn * start.rotation).normalize();
        targets.push((
            handle,
            ExactPose {
                position: center - rotation * start.center_local,
                rotation,
            },
        ));
    }
    targets
}

/// Поворот не проверяется броском, поэтому дуга дальней точки коллайдера ограничена долей его
/// наименьшего полуразмера: за подшаг она не перескакивает тонкое препятствие.
fn max_turn(body: &Body) -> f32 {
    let Ok(local) = body.collider.shape.aabb(Pose::IDENTITY) else {
        return MAX_ANGULAR_CORRECTION;
    };
    let offset = body.collider.offset - body.center_of_mass_local;
    let radius = (local.min + offset)
        .abs()
        .max((local.max + offset).abs())
        .length();
    let half = 0.5 * (local.max - local.min).min_element();
    if radius > f32::MIN_POSITIVE {
        MAX_ANGULAR_CORRECTION.min(0.5 * half / radius)
    } else {
        MAX_ANGULAR_CORRECTION
    }
}

/// Одна нелинейная итерация коррекции; `false`, если ошибка в пределах допуска.
fn correct_joint(desc: &JointDesc, states: &mut BTreeMap<BodyHandle, CorrectionBody>) -> bool {
    let Some(mut first) = states.get(&desc.body).copied() else {
        return false;
    };
    let mut second = desc
        .connected
        .and_then(|handle| states.get(&handle).copied())
        .unwrap_or_else(|| CorrectionBody::world(desc.world_origin));
    let mut corrected = false;
    if desc.has_block() {
        let first_point = first.point(desc.anchor);
        let second_point = second.point(desc.connected_anchor);
        let lock = desc.locks(first.rotation * desc.axis);
        let linear = first_point.local(second_point);
        let reference = second.rotation * desc.relative_rotation;
        let angular = angular_error(first.rotation, reference, lock);
        if linear.length() > LINEAR_TOLERANCE || angular.length() > ANGULAR_TOLERANCE {
            corrected = true;
            let first_arm = first.arm(first_point);
            let second_arm = second.arm(second_point);
            let (linear, angular) = Block::new(first_arm, second_arm, lock).solve(
                linear.clamp_length_max(MAX_LINEAR_CORRECTION),
                angular.clamp_length_max(MAX_ANGULAR_CORRECTION),
            );
            first.apply(first_arm, linear, angular);
            second.apply(second_arm, -linear, -angular);
        }
    }
    match desc.kind {
        JointKind::Hinge {
            limits: Some([min, max]),
            ..
        } => {
            let axis = first.rotation * desc.axis;
            let reference = second.rotation * desc.relative_rotation;
            let angle = hinge_angle(first.rotation, reference, axis, [min, max]);
            let error = angle - angle.clamp(min, max);
            if error.abs() > ANGULAR_TOLERANCE {
                corrected = true;
                let first_arm = first.arm(first.point(desc.anchor));
                let second_arm = second.arm(second.point(desc.connected_anchor));
                let axial = Block::new(first_arm, second_arm, desc.locks(axis)).axial(axis);
                let impulse =
                    -error.clamp(-MAX_ANGULAR_CORRECTION, MAX_ANGULAR_CORRECTION) * axial.mass;
                let linear = axial.linear * impulse;
                let angular = (axial.axis + axial.angular) * impulse;
                first.apply(first_arm, linear, angular);
                second.apply(second_arm, -linear, -angular);
            }
        }
        JointKind::Distance { min, max } => {
            let first_point = first.point(desc.anchor);
            let second_point = second.point(desc.connected_anchor);
            let (axis, length) = separation(first_point, second_point);
            let error = length - length.clamp(min, max);
            if error.abs() > LINEAR_TOLERANCE {
                corrected = true;
                let first_arm = first.arm(first_point);
                let second_arm = second.arm(second_point);
                let error = error.clamp(-MAX_LINEAR_CORRECTION, MAX_LINEAR_CORRECTION);
                let impulse = axis * (-error * Axial::linear(first_arm, second_arm, axis).mass);
                first.apply(first_arm, impulse, Vec3::ZERO);
                second.apply(second_arm, -impulse, Vec3::ZERO);
            }
        }
        _ => {}
    }
    if corrected {
        states.insert(desc.body, first);
        if let Some(handle) = desc.connected {
            states.insert(handle, second);
        }
    }
    corrected
}

#[cfg(test)]
mod tests;
