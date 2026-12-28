//! Соединения сцены: сверка компонентов `joint` мира с соединениями физики.

use std::collections::{HashMap, HashSet};

use engine_scene::{JointComponent, JointType, ObjectHandle, World};
use glam::Vec3;

use super::{
    PhysicsSceneBinding, PhysicsSceneError, PhysicsSceneSync, PhysicsSceneSyncError,
    object_world_transform,
};
use crate::world::{BodyChange, BodyHandle, BodyKind, PhysicsEvent, PhysicsWorldError};
use crate::{ExactPose, ExactPosition, HingeMotor, JointDesc, JointHandle, JointKind};

/// Участник действующего соединения. Смена тела или его вида требует нового соединения.
type Participant = (BodyHandle, BodyKind);

/// Состояние соединения одного владельца. Переживает деактивацию участников, поэтому угол шарнира
/// и автоматический якорь отсчитываются от первого создания.
#[derive(Clone, Debug)]
pub(super) struct SceneJoint {
    component: JointComponent,
    /// Описание без привязки к телам: якоря, взаимный поворот и настройки. `None` — построить не
    /// удалось; повтор будет только после смены компонента.
    desc: Option<JointDesc>,
    active: Option<ActiveJoint>,
}

#[derive(Clone, Copy, Debug)]
struct ActiveJoint {
    handle: JointHandle,
    owner: Participant,
    connected: Option<Participant>,
}

impl PhysicsSceneSync {
    /// Приводит соединения физики к компонентам `joint` мира. Вызывается раз в кадр после всех
    /// изменений тел и [`Self::sync_world_commands`], поэтому позы и виды тел уже окончательные.
    ///
    /// Соединение действует, пока у обоих участников есть тело: деактивация снимает его, активация
    /// создаёт снова с прежними якорями и нулевым углом. `network_client` пропускает соединения
    /// объектов с `network_transform`: их позы на клиенте задаёт сервер.
    pub fn sync_joints(&mut self, world: &World, network_client: bool) -> Vec<BodyChange> {
        let owners: Vec<PhysicsSceneBinding> = self
            .bindings
            .iter()
            .filter(|binding| world.joint(binding.object).is_some())
            .copied()
            .collect();
        let suspended = std::mem::take(&mut self.suspension_changes);
        if owners.is_empty() && self.joints.is_empty() {
            return suspended;
        }

        let mut changes = Vec::new();
        let owned: HashSet<ObjectHandle> = owners.iter().map(|binding| binding.object).collect();
        self.joints.retain(|object, joint| {
            if !owned.contains(object) {
                deactivate(joint, &mut changes);
            }
            // Тела нет, но компонент остался: объект неактивен и соединение вернётся.
            world.joint(*object).is_some()
        });
        // Порядок удалений не влияет на симуляцию, но одинаковый ввод даёт одинаковый вывод.
        changes.sort_by_key(|change| match change {
            BodyChange::RemoveJoint { handle } => handle.0,
            _ => u64::MAX,
        });

        let targets: HashSet<ObjectHandle> = owners
            .iter()
            .filter_map(|binding| world.joint(binding.object)?.connected.as_deref())
            .filter_map(|id| world.handle(id))
            .collect();
        let bodies: HashMap<ObjectHandle, Participant> = self
            .bindings
            .iter()
            .filter(|binding| targets.contains(&binding.object))
            .map(|binding| (binding.object, (binding.body, binding.kind)))
            .collect();
        for owner in owners {
            let Some(component) = world.joint(owner.object) else {
                continue;
            };
            let connected = component
                .connected
                .as_deref()
                .map(|id| world.handle(id).and_then(|object| bodies.get(&object)))
                .map(Option::<&Participant>::copied);
            let replicated = network_client
                && (is_replicated(world, owner.object)
                    || component
                        .connected
                        .as_deref()
                        .and_then(|id| world.handle(id))
                        .is_some_and(|object| is_replicated(world, object)));
            self.sync_joint(
                world,
                (owner.object, (owner.body, owner.kind)),
                component,
                connected,
                replicated,
                &mut changes,
            );
        }
        // Удаление тела сняло бы соединения само; порядок важен только для одинакового вывода.
        changes.extend(suspended);
        changes
    }

    /// `connected`: `None` — мир, `Some(None)` — у второго объекта сейчас нет тела.
    fn sync_joint(
        &mut self,
        world: &World,
        (object, owner): (ObjectHandle, Participant),
        component: &JointComponent,
        connected: Option<Option<Participant>>,
        replicated: bool,
        changes: &mut Vec<BodyChange>,
    ) {
        let missing = connected == Some(None);
        let connected = connected.flatten();
        let known = self.joints.get_mut(&object);
        let reusable = known
            .as_ref()
            .is_some_and(|joint| same_frame(&joint.component, component));
        if let Some(joint) = known {
            let unchanged = joint.component == *component;
            if let Some(active) = joint.active {
                let same_bodies = active.owner == owner && active.connected == connected;
                if reusable && same_bodies && !missing && !replicated {
                    if !unchanged && let Some(desc) = &mut joint.desc {
                        apply_settings(desc, component);
                        joint.component = component.clone();
                        changes.push(BodyChange::UpdateJoint {
                            handle: active.handle,
                            desc: *desc,
                        });
                    }
                    return;
                }
                deactivate(joint, changes);
            }
            if missing || replicated || (unchanged && joint.desc.is_none()) {
                if !reusable {
                    self.joints.remove(&object);
                }
                return;
            }
            if reusable && let Some(desc) = &mut joint.desc {
                apply_settings(desc, component);
                joint.component = component.clone();
            }
        } else if missing || replicated {
            return;
        }

        let known = if reusable {
            self.joints.get(&object).and_then(|joint| joint.desc)
        } else {
            None
        };
        let desc = known.map_or_else(|| scene_joint_desc(world, object, component), Ok);
        let (desc, active) = match desc {
            Ok(mut desc) => {
                desc.body = owner.0;
                desc.connected = connected.map(|(body, _)| body);
                let handle = JointHandle(self.next_joint);
                self.next_joint += 1;
                changes.push(BodyChange::InsertJoint { handle, desc });
                let active = ActiveJoint {
                    handle,
                    owner,
                    connected,
                };
                (Some(desc), Some(active))
            }
            Err(error) => {
                self.warnings.push(PhysicsSceneSyncError::Scene(error));
                (None, None)
            }
        };
        self.joints.insert(
            object,
            SceneJoint {
                component: component.clone(),
                desc,
                active,
            },
        );
    }

    /// Удаляет из мира компоненты порвавшихся соединений. Вызывается по событиям результата шага
    /// до их доставки скриптам. Событие старого соединения не трогает новое: сравниваются хендл и
    /// настройки, которые его создали.
    pub fn apply_joint_breaks(&mut self, world: &mut World, events: &[PhysicsEvent]) {
        for event in events {
            let PhysicsEvent::JointBreak { joint, .. } = event else {
                continue;
            };
            let Some(object) = self.joint_owner(*joint) else {
                continue;
            };
            let Some(state) = self.joints.remove(&object) else {
                continue;
            };
            if world
                .joint(object)
                .is_some_and(|current| same_frame(&state.component, current))
            {
                // Удаление соединения живого объекта всегда допустимо.
                let _ = world.set_joint(object, None);
            }
        }
    }

    /// Владелец действующего соединения.
    pub fn joint_owner(&self, joint: JointHandle) -> Option<ObjectHandle> {
        self.joints
            .iter()
            .find(|(_, state)| state.active.is_some_and(|active| active.handle == joint))
            .map(|(object, _)| *object)
    }
}

fn deactivate(joint: &mut SceneJoint, changes: &mut Vec<BodyChange>) {
    if let Some(active) = joint.active.take() {
        changes.push(BodyChange::RemoveJoint {
            handle: active.handle,
        });
    }
}

fn is_replicated(world: &World, object: ObjectHandle) -> bool {
    world.network_transform(object).is_some()
}

/// Компоненты описывают одно соединение с разными настройками: участники, вид, якоря и ось те же.
fn same_frame(first: &JointComponent, second: &JointComponent) -> bool {
    first.kind == second.kind
        && first.connected == second.connected
        && first.anchor == second.anchor
        && first.connected_anchor == second.connected_anchor
        && first.axis == second.axis
}

fn apply_settings(desc: &mut JointDesc, component: &JointComponent) {
    desc.kind = joint_kind(component);
    desc.collide_connected = component.collide_connected;
    desc.break_force = component.break_force;
    desc.break_torque = component.break_torque;
}

/// Вид соединения с углами в радианах. Расстояния заданы в метрах мира и не масштабируются.
pub fn joint_kind(component: &JointComponent) -> JointKind {
    match component.kind {
        JointType::Fixed => JointKind::Fixed,
        JointType::BallSocket => JointKind::BallSocket,
        JointType::Hinge => JointKind::Hinge {
            limits: component
                .limits_deg
                .map(|limits| limits.map(f32::to_radians)),
            motor: (component.motor_max_torque > 0.0).then(|| HingeMotor {
                speed: component.motor_speed_deg.to_radians(),
                max_torque: component.motor_max_torque,
            }),
        },
        JointType::Distance => JointKind::Distance {
            min: component.min_distance,
            max: component.max_distance,
        },
        JointType::Spring => JointKind::Spring {
            rest_length: component.rest_length,
            stiffness: component.stiffness,
            damping: component.damping,
        },
    }
}

/// Описание соединения по текущим позам объектов. Хендлы тел заполняет вызывающая сторона.
fn scene_joint_desc(
    world: &World,
    object: ObjectHandle,
    component: &JointComponent,
) -> Result<JointDesc, PhysicsSceneError> {
    let owner = object_world_transform(world, object)?;
    let target = component
        .connected
        .as_deref()
        .and_then(|id| world.handle(id))
        .map(|target| object_world_transform(world, target))
        .transpose()?;
    let placeholder = |pose: ExactPose| (BodyHandle(0), pose);
    // Якорь масштабируется так же, как смещение коллайдера.
    let mut desc = JointDesc::from_poses(
        joint_kind(component),
        placeholder(owner.pose),
        target.map(|target| placeholder(target.pose)),
        Vec3::from_array(component.anchor) * owner.scale,
        Vec3::from_array(component.axis),
    );
    if let Some(anchor) = component.connected_anchor {
        // Якорь без второго тела задан в мировых метрах.
        desc.world_origin = ExactPosition::ZERO;
        desc.connected_anchor =
            Vec3::from_array(anchor) * target.map_or(Vec3::ONE, |target| target.scale);
    }
    apply_settings(&mut desc, component);
    if !desc.anchor.is_finite() || !desc.connected_anchor.is_finite() {
        return Err(PhysicsWorldError::InvalidJoint.into());
    }
    Ok(desc)
}

#[cfg(test)]
mod tests;
