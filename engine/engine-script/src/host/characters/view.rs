use super::*;
use crate::actions::PlayerInput;
use crate::transaction::query_ray;
use engine_locomotion::pose::PoseInput;
use engine_physics::{
    BodyHandle, ExactPose, ExactPosition, QueryFilter, QueryOverrides, QuerySnapshot, Shape,
};
use engine_scene::{PlayerCameraMode, PlayerControllerComponent};
use glam::Quat;

pub(super) struct View {
    yaw: f32,
    pitch: f32,
    arm: Option<f32>,
}

impl View {
    pub(super) fn new(yaw: f32, pitch: f32) -> Self {
        Self {
            yaw,
            pitch,
            arm: None,
        }
    }

    pub(super) fn input(
        &mut self,
        input: PlayerInput,
        player: &PlayerControllerComponent,
        cursor: &mut ScriptCursor,
        fresh: bool,
        dt: f32,
    ) -> Vec3 {
        if fresh && (input.capture_cursor_pressed || input.release_cursor_pressed) {
            cursor.locked = input.capture_cursor_pressed;
            cursor.visible = !cursor.locked;
        }
        let [dx, dy] = input.look_delta(dt, player.sensitivity, 180.0, fresh && cursor.locked);
        self.yaw = (self.yaw - dx).rem_euclid(360.0);
        let (min, max) = PlayerControllerComponent::PITCH_LIMITS.into_inner();
        self.pitch = (self.pitch - dy).clamp(min, max);
        let [x, forward] = input.movement;
        Quat::from_rotation_y(self.yaw.to_radians()) * Vec3::new(x, 0.0, -forward)
    }

    pub(super) fn facing(&self, mode: PlayerCameraMode, direction: Vec3, facing: f32) -> f32 {
        if mode == PlayerCameraMode::ThirdPerson && direction == Vec3::ZERO {
            facing
        } else {
            self.yaw
        }
    }

    pub(super) fn reset_yaw(&mut self, yaw: f32) {
        self.yaw = yaw;
    }

    fn forward(&self) -> Vec3 {
        Quat::from_rotation_y(self.yaw.to_radians())
            * Quat::from_rotation_x(self.pitch.to_radians())
            * Vec3::NEG_Z
    }

    fn camera(
        &mut self,
        player: &PlayerControllerComponent,
        frame: &Frame,
        placement: &Placement,
        queries: &Queries,
        dt: f32,
    ) -> (Vec3, Vec3) {
        let rotation = Quat::from_rotation_y(self.yaw.to_radians());
        let mut offset = match player.mode {
            PlayerCameraMode::FirstPerson => {
                self.arm = None;
                let mut v = Vec3::from_array(player.first_person_offset);
                v.z -= 0.279 * (-self.pitch.to_radians().sin()).max(0.0);
                v
            }
            PlayerCameraMode::ThirdPerson => Vec3::from_array(player.third_person_offset),
        };
        offset.y -= placement.lowering + 0.18 * frame.compression;
        let mut eye = placement.feet + rotation * offset + Vec3::Y * (0.52 * placement.lift);
        if player.mode == PlayerCameraMode::ThirdPerson {
            let back = -self.forward();
            let arm = back * player.third_person_distance;
            let safe = queries
                .sphere_cast(eye, player.camera_radius, arm)
                .map_or(player.third_person_distance, |distance| {
                    (distance - 0.055).max(0.0)
                });
            // В коллизию отводим сразу. При освобождении возвращаем полную длину
            // штанги, включая вертикальную составляющую на крутых углах.
            let previous = self.arm.unwrap_or(safe);
            let length =
                safe.min(safe + (previous - safe) * (-player.camera_return_speed * dt).exp());
            self.arm = Some(length);
            eye += back * length;
        }
        (eye, Vec3::new(self.pitch, self.yaw - frame.yaw_deg, 0.0))
    }
}

struct Queries<'a> {
    origin: ExactPosition,
    snapshot: &'a QuerySnapshot,
    ignore: BodyHandle,
    enabled: &'a [(BodyHandle, bool)],
}

impl Queries<'_> {
    fn filter(&self) -> QueryFilter {
        QueryFilter {
            ignore: Some(self.ignore),
            ..Default::default()
        }
    }

    fn ray(&self, origin: Vec3, displacement: Vec3) -> Option<(Vec3, Vec3)> {
        let ray = query_ray(self.origin + origin, displacement, displacement.length()).ok()?;
        let hit = self
            .snapshot
            .raycast_with_enabled_overrides(ray, self.filter(), &[], self.enabled)
            .ok()??;
        Some((hit.point.local(self.origin), hit.normal))
    }

    fn sphere_cast(&self, origin: Vec3, radius: f32, displacement: Vec3) -> Option<f32> {
        let shape = Shape::sphere(radius).ok()?;
        let start = ExactPose::new(self.origin + origin, Quat::IDENTITY).ok()?;
        let hit = self
            .snapshot
            .shape_cast_with_overrides(
                &shape,
                start,
                displacement,
                0.0,
                self.filter(),
                QueryOverrides {
                    enabled: self.enabled,
                    ..Default::default()
                },
            )
            .ok()??;
        Some(hit.distance)
    }
}

struct Placement {
    feet: Vec3,
    lowering: f32,
    lift: f32,
}

impl Characters {
    pub(super) fn pose(&mut self, host: &ScriptHost, world: &mut World, dt: f32) {
        let physics = host.physics.borrow();
        let Ok(snapshot) = physics.snapshot() else {
            return;
        };
        let enabled = physics.enabled_overrides();
        for &h in &self.handles {
            let Some(frame) = host.transaction.character_frame(h) else {
                continue;
            };
            let Some(binding) = physics.optional_binding(h) else {
                continue;
            };
            let Some(capsule) = binding.character_controller else {
                continue;
            };
            // Лучи и IK считаем от центра персонажа, сохраняя точное начало в мире.
            let Some(center) = world.exact_world_position(h) else {
                continue;
            };
            let origin = ExactPosition::from(center);
            let queries = Queries {
                origin,
                snapshot,
                ignore: binding.body,
                enabled: &enabled,
            };
            let body = self.bodies.get_mut(&h).unwrap();
            let object = world.object(h).unwrap();
            let player = object.player_controller.as_deref();
            let profile = player
                .map(|p| &p.profile)
                .unwrap_or_else(|| &object.npc_controller.as_ref().unwrap().profile);
            let root = object.transform;
            let mut placement = Placement {
                feet: -Vec3::Y * (capsule.height * 0.5 + capsule.radius),
                lowering: (body.standing.height - body.motor.capsule().height) * root.scale.y.abs(),
                lift: 0.0,
            };
            let view = self.players.get_mut(&h);
            let model = profile
                .model
                .as_deref()
                .and_then(|id| world.handle(id))
                .filter(|&m| {
                    world.active_in_hierarchy(m) == Some(true)
                        && world.object(m).is_some_and(|o| o.parent == Some(h))
                });
            let model_transform = if let Some(model) = model {
                let standing_center =
                    capsule.radius + body.standing.height * root.scale.y.abs() * 0.5;
                let eye_height = player.map_or_else(
                    || {
                        object
                            .vision
                            .map_or(2.0 * standing_center - capsule.radius * 0.5, |vision| {
                                standing_center + vision.eye_offset[1] * root.scale.y
                            })
                    },
                    |p| p.first_person_offset[1],
                );
                let eyes = placement.feet
                    + Vec3::Y * (eye_height - placement.lowering - 0.18 * frame.compression);
                let look = match body.control.look {
                    Some(Look::Point(p)) => Some(ExactPosition::from(p)),
                    Some(Look::Object(t)) => world.exact_world_position(t).map(ExactPosition::from),
                    None => None,
                }
                .map(|p| p.local(origin) - eyes)
                .unwrap_or_else(|| {
                    view.as_ref()
                        .filter(|_| {
                            self.controlled == Some(h)
                                && player.is_some_and(|p| p.mode == PlayerCameraMode::FirstPerson)
                        })
                        .map_or(Vec3::ZERO, |v| v.forward())
                });
                if let Some(previous) = body.pose_origin.replace(origin) {
                    body.pose.rebase(previous.local(origin));
                }
                placement.lift = body.pose.update(
                    PoseInput {
                        profile,
                        model,
                        frame,
                        origin: placement.feet,
                        look,
                        face: body.control.face,
                        matched: host.transaction.animation_match(model),
                        dt,
                    },
                    |o, d| queries.ray(o, d),
                    &mut self.animation,
                );
                let mut transform = *world.local_transform(model).unwrap();
                transform.position.y = (placement.feet.y + placement.lift) / root.scale.y;
                transform.rotation_deg.y = profile.yaw_offset_deg;
                Some((model, transform))
            } else {
                body.pose.clear(&mut self.animation);
                None
            };
            if let (Some(player), Some(view)) = (player, view)
                && let Some(camera) = world.handle(&player.camera)
                && camera == world.active_camera()
                && world.object(camera).is_some_and(|o| o.parent == Some(h))
                && world.active_in_hierarchy(camera) == Some(true)
            {
                let (eye, angles) = view.camera(player, frame, &placement, &queries, dt);
                let mut transform = *world.local_transform(camera).unwrap();
                transform.position = root.matrix().inverse().transform_vector3(eye);
                transform.rotation_deg = angles;
                let _ = world.set_local_transform(camera, transform);
            }
            if let Some((model, transform)) = model_transform {
                let _ = world.set_local_transform(model, transform);
            }
        }
        world.recalculate_world_matrices();
    }
}
