//! Physics joints of scene objects.
use crate::abi::{
    RVE_JOINT_BALL_SOCKET, RVE_JOINT_DISTANCE, RVE_JOINT_FIXED, RVE_JOINT_HINGE, RVE_JOINT_NONE,
    RVE_JOINT_SPRING, RveJointBreakEvent, RveJointValue,
};
use crate::{Context, Object, PhysicsError};

/// Motor of a hinge joint. Appended in ABI v36.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HingeMotor {
    /// Target angular speed around the axis, in degrees per second.
    pub speed_deg: f32,
    /// Largest torque the motor applies, in newton metres. Must be greater than zero.
    pub max_torque: f32,
}

/// What a joint keeps between its two bodies. Appended in ABI v36.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind {
    /// Keeps the relative position and rotation.
    Fixed,
    /// Keeps the anchors together and leaves rotation free.
    BallSocket,
    /// Keeps the anchors together and leaves rotation around the axis.
    Hinge {
        /// Angle range in degrees within `-180..=180`, measured from the rotation at creation.
        limits_deg: Option<[f32; 2]>,
        motor: Option<HingeMotor>,
    },
    /// Keeps the distance between the anchors within `min..=max` metres.
    Distance { min: f32, max: f32 },
    /// Pulls the anchors to `rest_length` with a damped spring (N/m and N·s/m).
    Spring {
        rest_length: f32,
        stiffness: f32,
        damping: f32,
    },
}

/// Joint component of an object: at most one per object. Appended in ABI v36.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Joint {
    pub kind: JointKind,
    /// Second body; `None` anchors the joint to the world.
    pub connected: Option<Object>,
    /// Anchor in the owner's local space.
    pub anchor: [f32; 3],
    /// Anchor in the connected object's local space, or in world space without one. `None` uses
    /// the point where the owner's anchor is when the joint is created.
    pub connected_anchor: Option<[f32; 3]>,
    /// Hinge axis in the owner's local space.
    pub axis: [f32; 3],
    /// Allows contacts between the two bodies.
    pub collide_connected: bool,
    /// Reaction force in newtons that breaks the joint; `None` never breaks.
    pub break_force: Option<f32>,
    /// Reaction torque in newton metres that breaks the joint; `None` never breaks.
    pub break_torque: Option<f32>,
}

impl Joint {
    /// A joint of `kind` to `connected`, or to the world. The anchor is the owner's origin, the
    /// axis is Y, contacts between the bodies are off and the joint does not break.
    pub fn new(kind: JointKind, connected: Option<Object>) -> Self {
        Self {
            kind,
            connected,
            anchor: [0.0; 3],
            connected_anchor: None,
            axis: [0.0, 1.0, 0.0],
            collide_connected: false,
            break_force: None,
            break_torque: None,
        }
    }

    fn to_abi(self) -> RveJointValue {
        let mut value = RveJointValue {
            connected: self.connected.map_or(0, |object| object.handle),
            anchor: self.anchor,
            connected_anchor: self.connected_anchor.unwrap_or_default(),
            has_connected_anchor: self.connected_anchor.is_some(),
            axis: self.axis,
            collide_connected: self.collide_connected,
            break_force: self.break_force.unwrap_or(0.0),
            break_torque: self.break_torque.unwrap_or(0.0),
            ..RveJointValue::default()
        };
        match self.kind {
            JointKind::Fixed => value.kind = RVE_JOINT_FIXED,
            JointKind::BallSocket => value.kind = RVE_JOINT_BALL_SOCKET,
            JointKind::Hinge { limits_deg, motor } => {
                value.kind = RVE_JOINT_HINGE;
                value.limits_deg = limits_deg.unwrap_or_default();
                value.has_limits = limits_deg.is_some();
                if let Some(motor) = motor {
                    value.motor_speed_deg = motor.speed_deg;
                    value.motor_max_torque = motor.max_torque;
                }
            }
            JointKind::Distance { min, max } => {
                value.kind = RVE_JOINT_DISTANCE;
                value.min_distance = min;
                value.max_distance = max;
            }
            JointKind::Spring {
                rest_length,
                stiffness,
                damping,
            } => {
                value.kind = RVE_JOINT_SPRING;
                value.rest_length = rest_length;
                value.stiffness = stiffness;
                value.damping = damping;
            }
        }
        value
    }

    fn from_abi(value: RveJointValue) -> Result<Option<Self>, PhysicsError> {
        let kind = match value.kind {
            RVE_JOINT_NONE => return Ok(None),
            RVE_JOINT_FIXED => JointKind::Fixed,
            RVE_JOINT_BALL_SOCKET => JointKind::BallSocket,
            RVE_JOINT_HINGE => JointKind::Hinge {
                limits_deg: value.has_limits.then_some(value.limits_deg),
                motor: (value.motor_max_torque > 0.0).then_some(HingeMotor {
                    speed_deg: value.motor_speed_deg,
                    max_torque: value.motor_max_torque,
                }),
            },
            RVE_JOINT_DISTANCE => JointKind::Distance {
                min: value.min_distance,
                max: value.max_distance,
            },
            RVE_JOINT_SPRING => JointKind::Spring {
                rest_length: value.rest_length,
                stiffness: value.stiffness,
                damping: value.damping,
            },
            _ => return Err(PhysicsError::InvalidInput),
        };
        let limit = |value: f32| (value > 0.0).then_some(value);
        Ok(Some(Self {
            kind,
            connected: object(value.connected),
            anchor: value.anchor,
            connected_anchor: value.has_connected_anchor.then_some(value.connected_anchor),
            axis: value.axis,
            collide_connected: value.collide_connected,
            break_force: limit(value.break_force),
            break_torque: limit(value.break_torque),
        }))
    }
}

/// Break of a joint, delivered to both of its objects. Appended in ABI v36.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointBreak {
    /// The other object of the joint; `None` when it was anchored to the world.
    pub other: Option<Object>,
    /// Reaction force that broke the joint, in newtons.
    pub force: f32,
    /// Reaction torque that broke the joint, in newton metres.
    pub torque: f32,
}

impl JointBreak {
    pub(crate) fn from_abi(event: RveJointBreakEvent) -> Self {
        Self {
            other: object(event.other),
            force: event.force,
            torque: event.torque,
        }
    }
}

fn object(handle: u64) -> Option<Object> {
    (handle != 0).then_some(Object { handle })
}

impl Object {
    /// Reads the joint component, including writes earlier in this callback. `Ok(None)` means the
    /// object has no joint.
    pub fn joint(&self, ctx: &Context<'_>) -> Result<Option<Joint>, PhysicsError> {
        let callback = ctx
            .host
            .physics_get_joint
            .ok_or(PhysicsError::Unavailable)?;
        let mut value = RveJointValue::default();
        // SAFETY: callback and output storage remain valid during this script call.
        if !unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) } {
            return Err(PhysicsError::Rejected);
        }
        Joint::from_abi(value)
    }

    /// Reads the joint component. This name mirrors Lua's `get_joint` method.
    pub fn get_joint(&self, ctx: &Context<'_>) -> Result<Option<Joint>, PhysicsError> {
        self.joint(ctx)
    }

    /// Stages a joint for this object, replacing its current one. Either object may have been
    /// spawned in this callback: the joint is then created after the spawn.
    pub fn set_joint(&self, ctx: &mut Context<'_>, joint: Joint) -> Result<(), PhysicsError> {
        let callback = ctx
            .host
            .physics_set_joint
            .ok_or(PhysicsError::Unavailable)?;
        // The ABI encodes "never breaks" as zero, so an explicit zero must not pass silently.
        if [joint.break_force, joint.break_torque]
            .into_iter()
            .flatten()
            .any(|limit| limit.is_nan() || limit <= 0.0)
        {
            return Err(PhysicsError::InvalidInput);
        }
        let value = joint.to_abi();
        // SAFETY: callback and input storage remain valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle, &value) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }

    /// Stages removal of the joint. Removing a missing joint succeeds.
    pub fn remove_joint(&self, ctx: &mut Context<'_>) -> Result<(), PhysicsError> {
        let callback = ctx
            .host
            .physics_remove_joint
            .ok_or(PhysicsError::Unavailable)?;
        // SAFETY: callback remains valid during this script call.
        if unsafe { callback(ctx.host.call_ctx(), self.handle) } {
            Ok(())
        } else {
            Err(PhysicsError::Rejected)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joints_round_trip_through_the_abi() {
        let connected = Object { handle: 7 };
        let mut hinge = Joint::new(
            JointKind::Hinge {
                limits_deg: Some([-10.0, 20.0]),
                motor: Some(HingeMotor {
                    speed_deg: 45.0,
                    max_torque: 3.0,
                }),
            },
            Some(connected),
        );
        hinge.anchor = [1.0, 2.0, 3.0];
        hinge.connected_anchor = Some([4.0, 5.0, 6.0]);
        hinge.axis = [0.0, 0.0, 1.0];
        hinge.collide_connected = true;
        hinge.break_force = Some(8.0);
        hinge.break_torque = Some(9.0);
        for joint in [
            hinge,
            Joint::new(JointKind::Fixed, None),
            Joint::new(JointKind::BallSocket, Some(connected)),
            Joint::new(
                JointKind::Hinge {
                    limits_deg: None,
                    motor: None,
                },
                None,
            ),
            Joint::new(JointKind::Distance { min: 0.5, max: 2.0 }, None),
            Joint::new(
                JointKind::Spring {
                    rest_length: 1.0,
                    stiffness: 50.0,
                    damping: 2.0,
                },
                None,
            ),
        ] {
            assert_eq!(Joint::from_abi(joint.to_abi()), Ok(Some(joint)));
        }
        let none = RveJointValue {
            kind: RVE_JOINT_NONE,
            ..RveJointValue::default()
        };
        assert_eq!(Joint::from_abi(none), Ok(None));
        let unknown = RveJointValue {
            kind: 5,
            ..RveJointValue::default()
        };
        assert_eq!(Joint::from_abi(unknown), Err(PhysicsError::InvalidInput));
    }

    #[test]
    fn break_event_without_a_partner_reports_the_world() {
        let event = |other| {
            JointBreak::from_abi(RveJointBreakEvent {
                other,
                force: 2.0,
                torque: 3.0,
            })
        };
        assert_eq!(event(0).other, None);
        assert_eq!(event(9).other, Some(Object { handle: 9 }));
        assert_eq!((event(0).force, event(0).torque), (2.0, 3.0));
    }
}
