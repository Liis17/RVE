//! CPU-датчики на одну сцену. Наблюдения не управляют NPC и не требуют кадра рендера.

use std::collections::{HashMap, VecDeque};

use engine_locomotion::{EventKind, LocomotionEvent};
use engine_physics::{BodyHandle, BodyKind, ExactPosition, QueryFilter};
use engine_scene::{ObjectHandle, VisionComponent, World, WorldObject, WorldPoint};
use glam::{DVec3, Vec3};

use crate::physics::PhysicsScriptState;
use crate::transaction::query_ray;

const MAX_WATCHES: usize = 4096;
const MAX_NOISES: usize = 256;
const MAX_EVENTS: usize = 8192;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Observation {
    pub visible: bool,
    pub distance: f32,
    /// Доля освещения в точке цели. Вычисляется только внутри сектора обзора.
    pub light: f32,
    pub effective_range: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoiseKind {
    Footstep,
    Jump,
    Landing,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Noise {
    pub source: Option<ObjectHandle>,
    pub position: DVec3,
    /// Дальность при пороге 1 без препятствий, в метрах.
    pub radius: f32,
    pub kind: NoiseKind,
}

impl Noise {
    pub(crate) fn locomotion(
        source: ObjectHandle,
        position: DVec3,
        event: LocomotionEvent,
    ) -> Self {
        Self {
            source: Some(source),
            position,
            radius: event.noise,
            kind: match event.kind {
                EventKind::LeftStep | EventKind::RightStep => NoiseKind::Footstep,
                EventKind::Jump => NoiseKind::Jump,
                EventKind::LightLanding | EventKind::HeavyLanding => NoiseKind::Landing,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PerceptionEvent {
    Appeared {
        observer: ObjectHandle,
        target: ObjectHandle,
    },
    Lost {
        observer: ObjectHandle,
        target: ObjectHandle,
    },
    Heard {
        listener: ObjectHandle,
        noise: Noise,
        strength: f32,
    },
}

#[derive(Default)]
struct Watch {
    remaining: f32,
    sample: Option<Observation>,
}

#[derive(Default)]
struct Listener {
    remaining: f32,
    next: usize,
}

#[derive(Default)]
pub(crate) struct Perception {
    watches: HashMap<(ObjectHandle, ObjectHandle), Watch>,
    listeners: HashMap<ObjectHandle, Listener>,
    noises: VecDeque<Noise>,
    // До этой границы шумы уже были предложены существовавшим тогда слушателям.
    published: usize,
    events: Vec<PerceptionEvent>,
}

impl Perception {
    /// Повторная подписка (например, из on_update) не сбрасывает таймер.
    pub(crate) fn watch(&mut self, observer: ObjectHandle, target: ObjectHandle) -> bool {
        let key = (observer, target);
        if observer == target
            || (self.watches.len() >= MAX_WATCHES && !self.watches.contains_key(&key))
        {
            return false;
        }
        self.watches.entry(key).or_default();
        true
    }

    pub(crate) fn unwatch(&mut self, observer: ObjectHandle, target: ObjectHandle) {
        self.watches.remove(&(observer, target));
    }

    pub(crate) fn observation(
        &self,
        observer: ObjectHandle,
        target: ObjectHandle,
    ) -> Option<Observation> {
        self.watches.get(&(observer, target))?.sample
    }

    /// Лимит проверяется до приёма, чтобы не выбрасывать ещё не прочитанные звуки.
    pub(crate) fn emit(&mut self, noise: Noise) -> bool {
        if self.noises.len() >= MAX_NOISES
            || !noise.position.is_finite()
            || !noise.radius.is_finite()
            || noise.radius <= 0.0
        {
            return false;
        }
        self.noises.push_back(noise);
        true
    }

    pub(crate) fn take_events(&mut self) -> Vec<PerceptionEvent> {
        std::mem::take(&mut self.events)
    }

    /// Вызывать один раз за шаг симуляции после движения. motion даёт фактическую
    /// мировую скорость и долю приседа цели. Смена сцены заменяет Perception на default().
    pub(crate) fn tick(
        &mut self,
        world: &World,
        physics: &PhysicsScriptState,
        dt: f32,
        mut motion: impl FnMut(ObjectHandle) -> (Vec3, f32),
    ) {
        let mut rays = Rays {
            physics,
            enabled: physics.enabled_overrides(),
            excluded: Vec::new(),
        };
        let mut lights = None;
        let mut illumination = HashMap::new();
        self.watches.retain(|&(observer, target), watch| {
            let Some(vision) = world.object(observer).and_then(|o| o.vision) else {
                return false;
            };
            let active = world.active_in_hierarchy(observer) == Some(true)
                && world.active_in_hierarchy(target) == Some(true);
            watch.remaining -= dt;
            if (active && watch.remaining > 0.0) || self.events.len() == MAX_EVENTS {
                return true;
            }
            let seen = watch.sample.is_some_and(|s| s.visible);
            let sample = if active {
                watch.remaining = vision.interval;
                let matrix = world.world_matrix(observer).unwrap();
                let eye = world_position(world, observer)
                    + matrix.transform_vector3(vision.eye_offset.into());
                let forward = matrix.transform_vector3(Vec3::NEG_Z).normalize_or_zero();
                let point = world_position(world, target);
                let offset = point.local(eye);
                let mut sample = Observation {
                    distance: offset.length(),
                    ..Observation::default()
                };
                if sample.distance <= vision.range
                    && (sample.distance == 0.0
                        || forward.dot(offset.normalize_or_zero())
                            >= (vision.angle_deg.to_radians() * 0.5).cos())
                    && (!vision.occlusion || !rays.blocked(eye, point, observer, Some(target)))
                {
                    sample.light = *illumination.entry(target).or_insert_with(|| {
                        let sources = lights.get_or_insert_with(|| active_lights(world));
                        light_at(world, sources, &mut rays, target, point)
                    });
                    let (mut velocity, crouch) = motion(target);
                    // У динамических предметов нет кадра локомоции.
                    if let Some(binding) = physics.optional_binding(target)
                        && binding.kind == BodyKind::Dynamic
                        && let Ok(snapshot) = physics.snapshot()
                        && let Some(state) = snapshot.body_state(binding.body)
                    {
                        velocity = state.body_velocity;
                    }
                    sample.effective_range =
                        detection_range(vision, sample.light, velocity, crouch);
                    sample.visible =
                        sample.effective_range > 0. && sample.distance <= sample.effective_range;
                }
                sample
            } else {
                watch.remaining = 0.0;
                Observation::default()
            };
            watch.sample = Some(sample);
            if seen != sample.visible {
                self.events.push(if sample.visible {
                    PerceptionEvent::Appeared { observer, target }
                } else {
                    PerceptionEvent::Lost { observer, target }
                });
            }
            world.is_alive(target)
        });
        self.hear(world, &mut rays, dt);
    }

    fn hear(&mut self, world: &World, rays: &mut Rays<'_>, dt: f32) {
        self.listeners.retain(|&handle, listener| {
            listener.remaining -= dt;
            world.active_in_hierarchy(handle) == Some(true)
                && world.object(handle).is_some_and(|o| o.hearing.is_some())
        });
        if self.noises.is_empty() {
            return;
        }
        let mut consumed = self.noises.len();
        for obj in world.objects() {
            let Some(hearing) = obj.hearing else {
                continue;
            };
            let listener = obj.handle;
            if world.active_in_hierarchy(listener) != Some(true) {
                continue;
            }
            let cursor = self.listeners.entry(listener).or_insert(Listener {
                next: self.published,
                remaining: 0.0,
            });
            if cursor.remaining <= 0.0 && cursor.next < self.noises.len() {
                let position = world_position(world, listener);
                for mut noise in self.noises.iter().skip(cursor.next).copied() {
                    // При переполнении продолжим с первого непрочитанного звука.
                    if self.events.len() == MAX_EVENTS {
                        break;
                    }
                    cursor.next += 1;
                    if noise.source == Some(listener) {
                        continue;
                    }
                    let source = ExactPosition::from_meters(noise.position);
                    let distance = source.local(position).length();
                    if distance > hearing.range || distance * hearing.threshold > noise.radius {
                        continue;
                    }
                    let mut strength = noise.radius / distance.max(0.001);
                    if rays.blocked(position, source, listener, noise.source) {
                        strength *= hearing.occluded_multiplier;
                    }
                    if strength >= hearing.threshold {
                        noise.source = noise.source.filter(|&s| world.is_alive(s));
                        self.events.push(PerceptionEvent::Heard {
                            listener,
                            noise,
                            strength,
                        });
                    }
                }
                if cursor.next == self.noises.len() {
                    cursor.remaining = hearing.interval;
                }
            }
            consumed = consumed.min(cursor.next);
        }
        self.noises.drain(..consumed);
        for cursor in self.listeners.values_mut() {
            cursor.next -= consumed;
        }
        self.published = self.noises.len();
    }
}

fn world_position(world: &World, object: ObjectHandle) -> ExactPosition {
    match world.world_point(object).unwrap() {
        WorldPoint::Exact(position) => position.into(),
        WorldPoint::Meters(meters) => Vec3::from(meters).into(),
    }
}

fn detection_range(vision: VisionComponent, light: f32, velocity: Vec3, crouch: f32) -> f32 {
    let pose = 1.0 - (1.0 - vision.crouch_multiplier) * crouch.clamp(0., 1.);
    let brightness = vision.shadow_multiplier + (1. - vision.shadow_multiplier) * light;
    // Движение повышает заметность в тени, но не расширяет геометрическую дальность.
    let movement = (velocity.length() * vision.speed_sensitivity).min(1.0);
    vision.range * pose * (brightness + (1. - brightness) * movement)
}

struct Rays<'a> {
    physics: &'a PhysicsScriptState,
    enabled: Vec<(BodyHandle, bool)>,
    excluded: Vec<BodyHandle>,
}

impl Rays<'_> {
    fn blocked(
        &mut self,
        from: ExactPosition,
        to: ExactPosition,
        receiver: ObjectHandle,
        source: Option<ObjectHandle>,
    ) -> bool {
        let delta = to.local(from);
        if delta.length_squared() <= 1e-10 {
            return false;
        }
        let Ok(snapshot) = self.physics.snapshot() else {
            return true;
        };
        let Ok(ray) = query_ray(from, delta, delta.length()) else {
            return true;
        };
        self.excluded.clear();
        for endpoint in [Some(receiver), source].into_iter().flatten() {
            self.excluded
                .extend(self.physics.bodies_for_object(endpoint));
        }
        !matches!(
            snapshot.raycast_with_enabled_overrides(
                ray,
                QueryFilter::default(),
                &self.excluded,
                &self.enabled
            ),
            Ok(None)
        )
    }
}

fn active_lights(world: &World) -> Vec<&WorldObject> {
    world
        .objects()
        .iter()
        .filter(|o| {
            o.light_enabled
                && (o.directional_light.is_some()
                    || o.point_light.is_some()
                    || o.spot_light.is_some())
                && world.active_in_hierarchy(o.handle) == Some(true)
        })
        .collect()
}

fn light_at(
    world: &World,
    lights: &[&WorldObject],
    rays: &mut Rays<'_>,
    target: ObjectHandle,
    point: ExactPosition,
) -> f32 {
    let mut light = 0.0;
    let brightness = |rgb: [f32; 3]| Vec3::from(rgb).max_element();
    for obj in lights {
        let matrix = world.world_matrix(obj.handle).unwrap();
        let forward = matrix.transform_vector3(Vec3::NEG_Z).normalize_or_zero();
        if let Some(sun) = obj.directional_light {
            light += brightness(sun.ambient);
            if !rays.blocked(
                point,
                point - forward * sun.shadow_distance,
                target,
                Some(obj.handle),
            ) {
                light += brightness(sun.color);
            }
        }
        let position = world_position(world, obj.handle);
        let offset = point.local(position);
        let distance = offset.length();
        let mut local = 0.0;
        if let Some(lamp) = obj.point_light
            && distance < lamp.range
        {
            local +=
                brightness(lamp.color) * lamp.intensity * (1.0 - distance / lamp.range).powi(2);
        }
        if let Some(spot) = obj.spot_light
            && distance < spot.range
        {
            let cos = forward.dot(offset.normalize_or_zero());
            let outer = spot.outer_angle_deg.to_radians().cos();
            let inner = spot.inner_angle_deg.to_radians().cos();
            let cone = ((cos - outer) / (inner - outer).max(f32::EPSILON)).clamp(0., 1.);
            local += brightness(spot.color)
                * spot.intensity
                * cone
                * (1.0 - distance / spot.range).powi(2);
        }
        if local > 0.0 && !rays.blocked(point, position, target, Some(obj.handle)) {
            light += local;
        }
        if light >= 1.0 {
            return 1.0;
        }
    }
    light.clamp(0., 1.)
}

#[cfg(test)]
mod tests;
