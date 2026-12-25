//! Соединение тел: компонент владельца, проверка чисел и участников.

use serde::{Deserialize, Serialize};

use crate::document::RigidBodyKind;

/// Вид соединения.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JointType {
    #[default]
    Fixed,
    BallSocket,
    Hinge,
    Distance,
    Spring,
}

impl JointType {
    pub const ALL: [Self; 5] = [
        Self::Fixed,
        Self::BallSocket,
        Self::Hinge,
        Self::Distance,
        Self::Spring,
    ];

    /// Имя вида в файлах сцен и в скриптах.
    pub fn name(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::BallSocket => "ball_socket",
            Self::Hinge => "hinge",
            Self::Distance => "distance",
            Self::Spring => "spring",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Соединение тела объекта со вторым телом или с точкой мира. Поля чужого вида проверяются, но не
/// действуют, поэтому смена `kind` не теряет настройки.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JointComponent {
    pub kind: JointType,
    /// Id второго объекта; `None` закрепляет соединение в мире.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected: Option<String>,
    /// Якорь в локальных координатах владельца; масштаб объекта учитывается.
    pub anchor: [f32; 3],
    /// Якорь в локальных координатах второго объекта или в мировых, если его нет. `None` — точка,
    /// в которой якорь владельца находится при создании соединения.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_anchor: Option<[f32; 3]>,
    /// Ось шарнира в локальных координатах владельца.
    pub axis: [f32; 3],
    /// Пределы угла шарнира в градусах от начального взаимного поворота.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits_deg: Option<[f32; 2]>,
    /// Целевая скорость мотора шарнира, градусы в секунду.
    pub motor_speed_deg: f32,
    /// Наибольший момент мотора, Н·м; `0` выключает мотор.
    pub motor_max_torque: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub rest_length: f32,
    /// Жёсткость пружины, Н/м.
    pub stiffness: f32,
    /// Демпфирование пружины, Н·с/м.
    pub damping: f32,
    /// Разрешает контакты между соединёнными телами.
    pub collide_connected: bool,
    /// Сила реакции в ньютонах, выше которой соединение рвётся.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_force: Option<f32>,
    /// Момент реакции в Н·м, выше которого соединение рвётся.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_torque: Option<f32>,
}

impl Default for JointComponent {
    fn default() -> Self {
        Self {
            kind: JointType::Fixed,
            connected: None,
            anchor: [0.0; 3],
            connected_anchor: None,
            axis: [0.0, 1.0, 0.0],
            limits_deg: None,
            motor_speed_deg: 0.0,
            motor_max_torque: 0.0,
            min_distance: 0.0,
            max_distance: 1.0,
            rest_length: 1.0,
            stiffness: 100.0,
            damping: 1.0,
            collide_connected: false,
            break_force: None,
            break_torque: None,
        }
    }
}

/// Причина, по которой числа соединения недопустимы; `None` для верных.
pub fn joint_problem(joint: &JointComponent) -> Option<&'static str> {
    let finite = joint
        .anchor
        .into_iter()
        .chain(joint.connected_anchor.into_iter().flatten())
        .chain(joint.axis)
        .chain(joint.limits_deg.into_iter().flatten())
        .chain([
            joint.motor_speed_deg,
            joint.motor_max_torque,
            joint.min_distance,
            joint.max_distance,
            joint.rest_length,
            joint.stiffness,
            joint.damping,
        ])
        .chain(joint.break_force)
        .chain(joint.break_torque)
        .all(f32::is_finite);
    if !finite {
        return Some("joint должен содержать конечные числа");
    }
    let axis_length = joint.axis.iter().map(|value| value * value).sum::<f32>();
    if !axis_length.is_finite() || axis_length <= 1.0e-12 {
        return Some("joint.axis должен быть ненулевым");
    }
    if let Some([min, max]) = joint.limits_deg
        && (min < -180.0 || max > 180.0 || min > max)
    {
        return Some("joint.limits_deg требует -180 <= min <= max <= 180");
    }
    if joint.min_distance < 0.0 || joint.min_distance > joint.max_distance {
        return Some("joint требует 0 <= min_distance <= max_distance");
    }
    if [
        joint.motor_max_torque,
        joint.rest_length,
        joint.stiffness,
        joint.damping,
    ]
    .into_iter()
    .any(|value| value < 0.0)
    {
        return Some("joint motor_max_torque, rest_length, stiffness и damping должны быть >= 0");
    }
    if [joint.break_force, joint.break_torque]
        .into_iter()
        .flatten()
        .any(|value| value <= 0.0)
    {
        return Some("joint break_force и break_torque должны быть > 0");
    }
    None
}

/// Участник соединения с точки зрения физики.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum JointBody {
    /// У объекта нет коллайдера, поэтому тела тоже нет.
    Missing,
    /// Капсулу персонажа двигает контроллер: соединение не может её тянуть.
    Character,
    Body(RigidBodyKind),
}

impl JointBody {
    pub(crate) fn new(collider: bool, character: bool, kind: Option<RigidBodyKind>) -> Self {
        if character {
            Self::Character
        } else if collider {
            Self::Body(kind.unwrap_or(RigidBodyKind::Static))
        } else {
            Self::Missing
        }
    }
}

/// Проверяет пару участников; `connected` — `None` для якоря мира.
pub(crate) fn joint_bodies_problem(
    owner: JointBody,
    connected: Option<JointBody>,
) -> Option<&'static str> {
    if owner == JointBody::Character || connected == Some(JointBody::Character) {
        return Some(CHARACTER_JOINT_PROBLEM);
    }
    if owner == JointBody::Missing {
        return Some("joint требует collider");
    }
    if connected == Some(JointBody::Missing) {
        return Some("joint.connected ссылается на объект без collider");
    }
    let dynamic = JointBody::Body(RigidBodyKind::Dynamic);
    (owner != dynamic && connected != Some(dynamic))
        .then_some("joint требует хотя бы одно dynamic тело")
}

pub(crate) const CHARACTER_JOINT_PROBLEM: &str =
    "character_controller не может участвовать в joint";

#[cfg(test)]
mod tests;
