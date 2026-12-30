//! Predict support needs against a single snapshot, before submitting a step.
//! Handles belong to the physics worker, including across scene replacements.
use super::{
    QueryCollider, QuerySnapshot, TerrainBodyDemand, TerrainMotion, collider_bounds, collision_mask,
};
use crate::{
    BodyChange, BodyDesc, BodyHandle, BodyKind, ExactPose, GeometryError, PhysicsCommand, Shape,
};
use glam::Vec3;
use std::collections::BTreeMap;

struct Target {
    pose: ExactPose,
    velocity: Vec3,
    mass: f32,
    shape: Shape,
    offset: Vec3,
    kind: BodyKind,
    layer: u32,
    enabled: bool,
    held: Option<crate::WorldBounds>,
}

impl Target {
    fn inserted(desc: &BodyDesc) -> Self {
        Self {
            pose: desc.pose,
            velocity: Vec3::ZERO,
            mass: desc.mass,
            shape: desc.collider.shape.clone(),
            offset: desc.collider.offset,
            kind: desc.kind,
            layer: desc.layer,
            enabled: desc.collider.enabled,
            held: None,
        }
    }
    fn existing(c: &QueryCollider) -> Self {
        Self {
            pose: c.pose.offset(-c.offset),
            velocity: c.body_velocity,
            mass: c.mass,
            shape: c.shape.clone(),
            offset: c.offset,
            kind: c.body_kind,
            layer: c.layer,
            enabled: c.enabled,
            held: c.held_bounds,
        }
    }
    fn apply(&mut self, command: PhysicsCommand) -> Result<(), GeometryError> {
        match command {
            PhysicsCommand::Teleport { pose, .. }
            | PhysicsCommand::KinematicTarget { pose, .. } => {
                self.pose = pose;
                self.held = None;
            }
            PhysicsCommand::SetVelocity { velocity, .. } => {
                if self.velocity != velocity {
                    self.held = None;
                    self.velocity = velocity;
                }
            }
            PhysicsCommand::AddImpulse { impulse, .. } if self.mass > 0. => {
                let next = self.velocity + impulse / self.mass;
                if self.velocity != next {
                    self.held = None;
                    self.velocity = next;
                }
            }
            PhysicsCommand::SetColliderEnabled { enabled, .. } => {
                self.enabled = enabled;
                if !enabled {
                    self.held = None;
                }
            }
            PhysicsCommand::SetCollider { shape, offset, .. } => {
                self.held = None;
                self.shape = shape.to_shape()?;
                self.offset = offset;
            }
            PhysicsCommand::SetBodyProperties { kind, mass, .. } => {
                if self.kind != kind {
                    self.held = None;
                }
                self.kind = kind;
                self.mass = mass;
            }
            PhysicsCommand::SetLayer { layer, .. } => self.layer = layer,
            _ => {}
        }
        Ok(())
    }
}

impl QuerySnapshot {
    /// Active supports for the next step, including sleeping bodies, held
    /// sweeps, inserts and command targets. No scene object lookup or full
    /// scan of static terrain shapes is needed.
    pub fn terrain_demand_after<'a>(
        &self,
        changes: impl IntoIterator<Item = &'a BodyChange>,
        commands: &[PhysicsCommand],
    ) -> Result<Vec<TerrainMotion>, GeometryError> {
        self.terrain_demand_after_with_controllers(changes, commands, &[])
    }

    /// Include the controller's ground probe and step clearance at the
    /// final pose, even on ticks with no explicit move request.
    pub fn terrain_demand_after_with_controllers<'a>(
        &self,
        changes: impl IntoIterator<Item = &'a BodyChange>,
        commands: &[PhysicsCommand],
        bindings: &[crate::PhysicsSceneBinding],
    ) -> Result<Vec<TerrainMotion>, GeometryError> {
        Ok(self
            .terrain_demand_by_body(changes, commands, bindings)?
            .into_iter()
            .map(|d| d.motion)
            .collect())
    }

    /// Keep the current collider separate from the required sweep. Stable
    /// handle order prevents no-op commands from changing a bounded window.
    pub fn terrain_demand_by_body<'a>(
        &self,
        changes: impl IntoIterator<Item = &'a BodyChange>,
        commands: &[PhysicsCommand],
        bindings: &[crate::PhysicsSceneBinding],
    ) -> Result<Vec<TerrainBodyDemand>, GeometryError> {
        let mut targets = BTreeMap::<BodyHandle, Option<Target>>::new();
        for change in changes {
            match change {
                BodyChange::Insert { handle, desc } => {
                    targets.insert(*handle, Some(Target::inserted(desc)));
                }
                BodyChange::Remove { handle } => {
                    targets.insert(*handle, None);
                }
                _ => {}
            }
        }
        for &command in commands {
            let body = command.body();
            let target = targets.entry(body).or_insert_with(|| {
                self.body_index
                    .get(&body)
                    .map(|&i| Target::existing(&self.colliders[i]))
            });
            if let Some(target) = target {
                target.apply(command)?;
            }
        }
        let mut moving = Vec::with_capacity(self.dynamic_slots.len());
        for binding in bindings {
            let Some(controller) = binding.character_controller else {
                continue;
            };
            let target = targets.entry(binding.body).or_insert_with(|| {
                self.body_index
                    .get(&binding.body)
                    .map(|&i| Target::existing(&self.colliders[i]))
            });
            if let Some(t) = target.as_ref().filter(|t| t.enabled) {
                let bounds = controller
                    .terrain_reach(t.pose.position, Vec3::ZERO)
                    .map_err(|_| GeometryError::NonFiniteInput)?;
                moving.push(TerrainBodyDemand {
                    body: binding.body,
                    current: collider_bounds(&t.shape, t.pose.offset(t.offset))?,
                    motion: TerrainMotion {
                        bounds,
                        velocity: t.velocity,
                        mask: collision_mask(&self.collision_matrix, t.layer),
                        dynamic: false,
                        held: false,
                    },
                });
                *target = None;
            }
        }
        for &index in &self.dynamic_slots {
            let c = &self.colliders[index];
            if c.enabled && !targets.contains_key(&c.body) {
                moving.push(TerrainBodyDemand {
                    body: c.body,
                    current: c.bounds,
                    motion: TerrainMotion {
                        bounds: c.held_bounds.unwrap_or(c.bounds),
                        velocity: c.body_velocity,
                        mask: collision_mask(&self.collision_matrix, c.layer),
                        dynamic: c.body_kind == BodyKind::Dynamic,
                        held: c.held_bounds.is_some(),
                    },
                });
            }
        }
        for (body, target) in targets {
            let Some(target) = target else { continue };
            if target.enabled && target.kind != BodyKind::Static {
                let current = collider_bounds(&target.shape, target.pose.offset(target.offset))?;
                moving.push(TerrainBodyDemand {
                    body,
                    current,
                    motion: TerrainMotion {
                        bounds: target.held.unwrap_or(current),
                        velocity: target.velocity,
                        mask: collision_mask(&self.collision_matrix, target.layer),
                        dynamic: target.kind == BodyKind::Dynamic,
                        held: target.held.is_some(),
                    },
                });
            }
        }
        moving.sort_unstable_by_key(|d| d.body);
        Ok(moving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColliderDesc, PhysicsWorld, PrimitiveShape};

    #[test]
    fn terrain_motion_uses_spawned_shape_layer_offset_and_pending_removals() {
        let mut physics = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let mut masks = [u32::MAX; 32];
        masks[2] &= !(1 << 3);
        physics.set_collision_matrix(masks);
        let mut source = BodyDesc::new(
            BodyKind::Dynamic,
            ExactPose::IDENTITY,
            ColliderDesc::new(Shape::sphere(0.25).unwrap()),
        );
        let old = physics.insert_body(source.clone()).unwrap();
        let snapshot = physics.query_snapshot().unwrap();
        source.layer = 3;
        let body = BodyHandle(old.0 + 1);
        let changes = [
            BodyChange::Remove { handle: old },
            BodyChange::Insert {
                handle: body,
                desc: source,
            },
        ];
        let motions = snapshot
            .terrain_demand_after(
                &changes,
                &[
                    PhysicsCommand::SetCollider {
                        body,
                        shape: PrimitiveShape::Sphere { radius: 3. },
                        offset: Vec3::X * 10.,
                    },
                    PhysicsCommand::Teleport {
                        body,
                        pose: ExactPose::new(Vec3::X * 105., glam::Quat::IDENTITY).unwrap(),
                    },
                    PhysicsCommand::SetVelocity {
                        body,
                        velocity: Vec3::X * 42.,
                    },
                ],
            )
            .unwrap();
        assert_eq!(motions.len(), 1);
        let m = motions[0];
        assert_eq!(m.mask, !(1 << 2));
        assert!((m.bounds.min.x - 112.).abs() < 1e-6);
        assert!((m.bounds.max.x - 118.).abs() < 1e-6);
        assert_eq!(m.velocity.x, 42.);
        assert!(
            snapshot
                .terrain_demand_after(
                    &changes,
                    &[PhysicsCommand::SetColliderEnabled {
                        body,
                        enabled: false
                    }]
                )
                .unwrap()
                .is_empty()
        );
        assert_eq!(snapshot.terrain_demand().count(), 1);
    }
}
