//! Процедурная поза одного персонажа поверх motion matching общего скелета.
//! Лучи и опоры стоп заданы в мире, цели IK и скорость — в координатах модели.

use std::f32::consts::{PI, TAU};

use engine_scene::{AnimationMatch, AnimationRequest, CharacterProfile, ObjectHandle};
use glam::{Quat, Vec3};

use crate::{Frame, MotionState};

mod contacts;
#[cfg(test)]
mod tests;

/// Нормированные параметры лица. Положительные значения опускают брови,
/// сводят их к переносице и поднимают уголки губ соответственно.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Face {
    /// Минимальное закрытие век поверх естественного моргания, 0..1.
    pub blink: f32,
    /// -1..1.
    pub brow: f32,
    /// -1..1.
    pub anger: f32,
    /// -1..1, отрицательные значения выражают грусть.
    pub smile: f32,
    /// Открытие рта, 0..1.
    pub jaw: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct PoseInput<'a> {
    pub profile: &'a CharacterProfile,
    pub model: ObjectHandle,
    pub frame: &'a Frame,
    /// Низ капсулы в мире до вертикальной коррекции модели.
    pub origin: Vec3,
    /// Мировое направление взгляда. Нулевой вектор означает взгляд прямо.
    pub look: Vec3,
    pub face: Face,
    /// Снимок motion matching модели после предыдущего advance.
    pub matched: Option<&'a AnimationMatch>,
    /// Секунды до следующего сэмпла анимации.
    pub dt: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Pose {
    active: Option<(ObjectHandle, CharacterProfile)>,
    goal: Option<(Vec3, &'static str)>,
    speed: f32,
    corrections: Corrections,
    contacts: contacts::Contacts,
    blink_in: f32,
    seed: u32,
    breath: f32,
    gaze: Vec3,
    hip_turn: f32,
    turn: f32,
    yaw: f32,
    velocity: Vec3,
    springs: [Spring; 3],
    secondary: Vec<Spring>,
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn angle(x: f32) -> f32 {
    (x + PI).rem_euclid(TAU) - PI
}

impl Pose {
    /// Переносит сохранённые опоры в систему лучей следующего кадра.
    /// Смещение — прежнее начало координат относительно нового, в метрах.
    pub fn rebase(&mut self, previous_origin: Vec3) {
        self.contacts.rebase(previous_origin);
    }

    /// Возвращает поправку Y к origin в метрах. Хост исключает собственное
    /// тело из лучей (начало, смещение) → (точка, нормаль) в координатах мира.
    /// Передайте запросы одному аниматору целиком и в том же порядке.
    pub fn update(
        &mut self,
        input: PoseInput<'_>,
        mut raycast: impl FnMut(Vec3, Vec3) -> Option<(Vec3, Vec3)>,
        requests: &mut Vec<AnimationRequest>,
    ) -> f32 {
        let PoseInput {
            frame,
            profile,
            model: object,
            dt,
            ..
        } = input;
        let yaw = (frame.yaw_deg + profile.yaw_offset_deg).to_radians();
        let rotation = Quat::from_rotation_y(yaw);
        let velocity = frame.model_velocity(profile.yaw_offset_deg);
        if !self
            .active
            .as_ref()
            .is_some_and(|(id, p)| *id == object && p == profile)
        {
            self.clear(requests);
            self.active = Some((object, profile.clone()));
            self.secondary
                .resize(profile.springs.len(), Spring::default());
            self.yaw = yaw;
            self.velocity = velocity;
            self.seed = (object.index() as u32).wrapping_mul(0x9e3779b9) ^ object.generation();
            let stagger = self.seed as f32 / u32::MAX as f32;
            self.blink_in = 1.5 + 3.0 * stagger;
            self.breath = TAU * stagger;
            requests.push(AnimationRequest::Play {
                object,
                motion: profile.motion.clone(),
                fade: 0.0,
                looping: None,
                then: None,
            });
        }

        let speed = velocity.with_y(0.0).length();
        let walking = frame.grounded && speed >= 0.1 && frame.rate > 0.0;
        let tag = if !frame.grounded {
            "air"
        } else if frame.crouch >= 0.5 {
            "crouch"
        } else {
            "stand"
        };
        // Восьминаправленные клипы уже учитывают диагональ. Поворот таза
        // накладывается только на скелет и не меняет вектор поиска.
        let goal = if frame.grounded && !walking {
            Vec3::ZERO
        } else {
            velocity
        };
        if self.goal != Some((goal, tag)) {
            requests.push(AnimationRequest::MatchGoal {
                object,
                velocity: goal.into(),
                tag: tag.into(),
            });
            self.goal = Some((goal, tag));
        }
        let rate = if walking {
            frame.rate
        } else if !frame.grounded {
            1.0
        } else {
            1.0 / (2.4 - 0.4 * frame.crouch)
        };
        if rate != self.speed {
            requests.push(AnimationRequest::SetMatchingSpeed {
                object,
                speed: rate,
            });
            self.speed = rate;
        }

        let turn = angle(yaw - self.yaw);
        let alpha = 1.0 - (-12.0 * dt).exp();
        let direction = goal.with_y(0.0).normalize_or_zero();
        let diagonal = if walking {
            2.0 * direction.x * direction.z
        } else {
            0.0
        };
        self.hip_turn += (0.34 * diagonal - self.hip_turn) * alpha;
        self.turn += ((turn / dt.max(0.001)).clamp(-6.0, 6.0) - self.turn) * alpha;
        self.breath = (self.breath + dt * TAU / 3.8).rem_euclid(TAU);
        let inhale = self.breath.sin() * (1.0 - smooth(speed)) * 0.013;
        let look = rotation.conjugate() * input.look.normalize_or_zero();
        let horizontal = look.with_y(0.0).length();
        let aim = Vec3::new(
            (-look.y).atan2(horizontal),
            if horizontal > 0.0001 {
                look.x.atan2(look.z)
            } else {
                0.0
            },
            0.0,
        );
        self.gaze = self
            .gaze
            .lerp(aim.clamp(Vec3::splat(-1.2), Vec3::splat(1.2)), alpha);
        let bend = match frame.state {
            MotionState::Rising => -0.07,
            MotionState::Falling => 0.08,
            MotionState::HeavyLanding => 0.30 * frame.compression,
            _ => 0.21 * frame.compression,
        };
        let mut next = Corrections {
            pelvis: Vec3::Y * self.hip_turn,
            spine: Vec3::new(
                inhale + bend + 0.14 * self.gaze.x,
                -0.86 * self.hip_turn + 0.17 * self.gaze.y,
                -0.015 * self.turn,
            ),
            head: Vec3::new(
                -inhale - 0.45 * bend + 0.48 * self.gaze.x,
                0.51 * self.gaze.y + 0.024 * self.turn,
                0.01 * self.turn,
            ),
            ..Default::default()
        };
        self.face(&mut next, input.face, dt);
        self.inertia(&mut next, velocity, turn, input, requests);
        self.velocity = velocity;
        self.yaw = yaw;

        let phase = if walking { cycle_phase(input) } else { 0.0 };
        let offset = self.contacts.update(
            input,
            phase,
            rotation,
            self.hip_turn,
            &mut raycast,
            &mut next,
        );
        next.emit(&self.corrections, object, profile, requests);
        self.corrections = next;
        offset
    }

    /// Снимает только свои каналы и веса, включая ранее активный профиль.
    pub fn clear(&mut self, requests: &mut Vec<AnimationRequest>) {
        if let Some((object, profile)) = self.active.take() {
            Corrections::default().emit(&self.corrections, object, &profile, requests);
            for (spring, config) in self.secondary.iter().zip(&profile.springs) {
                if spring.angle != Vec3::ZERO {
                    requests.push(AnimationRequest::BoneOffset {
                        object,
                        name: config.bone.clone(),
                        offset: [0.0; 3],
                    });
                }
            }
            requests.push(AnimationRequest::SetWeight {
                object,
                motion: profile.motion,
                weight: 0.0,
                fade: 0.0,
            });
            requests.push(AnimationRequest::SetMatchingSpeed { object, speed: 1.0 });
            requests.push(AnimationRequest::MatchGoal {
                object,
                velocity: [0.0; 3],
                tag: String::new(),
            });
            *self = Self::default();
        }
    }

    fn face(&mut self, out: &mut Corrections, face: Face, dt: f32) {
        // Быстрое закрытие и чуть более медленное открытие. Локальная
        // последовательность интервалов не зависит от порядка обхода сцены.
        self.blink_in -= dt;
        if self.blink_in < -0.18 {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            self.blink_in += 3.0 + 3.0 * self.seed as f32 / u32::MAX as f32;
        }
        let t = -self.blink_in;
        let blink = (smooth(t / 0.065) * smooth((0.18 - t) / 0.115))
            .max(face.blink)
            .min(1.0);
        out.blink = Vec3::X * (0.20 * blink);
        out.gaze = Vec3::new(
            0.04 * (self.gaze.x * 1.5).clamp(-1.0, 1.0),
            0.11 * self.gaze.y.clamp(-1.0, 1.0),
            0.0,
        ) * (1.0 - blink);
        out.brow = Vec3::new(
            0.08 * face.brow.clamp(-1.0, 1.0),
            0.0,
            0.16 * face.anger.clamp(-1.0, 1.0),
        );
        out.smile =
            Vec3::X * (-face.smile.clamp(-1.0, 1.0) * if face.smile > 0.0 { 0.10 } else { 0.07 });
        out.jaw = Vec3::X * (0.12 * face.jaw.clamp(0.0, 1.0));
    }

    fn inertia(
        &mut self,
        out: &mut Corrections,
        velocity: Vec3,
        turn: f32,
        input: PoseInput<'_>,
        requests: &mut Vec<AnimationRequest>,
    ) {
        let delta = velocity - self.velocity;
        let impulse = Vec3::new(
            0.65 * delta.z + 0.19 * delta.y,
            0.0,
            -0.65 * delta.x - 3.0 * turn,
        )
        .clamp_length_max(2.5);
        let [locks, ends, hem] = &mut self.springs;
        locks.speed += impulse;
        ends.speed += impulse;
        hem.speed += impulse * 0.5;
        // Подшаги ограничивают ошибку интегрирования, в том числе после паузы.
        let time = input.dt.min(0.25);
        let steps = (time * 120.0).ceil().max(1.0) as usize;
        for _ in 0..steps {
            let h = time / steps as f32;
            locks.tick(h, 19.0, Vec3::X * (velocity.z * 0.028), 0.31);
            ends.tick(h, 14.0, locks.angle * 0.83, 0.31);
            hem.tick(h, 15.0, Vec3::X * (velocity.z * 0.009), 0.09);
        }
        out.hair = [locks.angle, ends.angle].map(|v| v.with_y(-0.4 * v.z));
        out.hem = hem.angle;
        // У дополнительных костей уже могут быть ключи в клипах. Реагируем на
        // изменение скорости, без постоянного наклона во время ходьбы.
        for (spring, config) in self.secondary.iter_mut().zip(&input.profile.springs) {
            let before = spring.angle;
            spring.speed += impulse * config.gain;
            for _ in 0..steps {
                spring.tick(
                    time / steps as f32,
                    TAU * config.frequency_hz,
                    Vec3::ZERO,
                    config.limit_deg.to_radians(),
                );
            }
            if spring.angle.length_squared() < 1.0e-10 && spring.speed.length_squared() < 1.0e-8 {
                *spring = Spring::default();
            }
            if spring.angle != before {
                requests.push(AnimationRequest::BoneOffset {
                    object: input.model,
                    name: config.bone.clone(),
                    offset: spring.angle.into(),
                });
            }
        }
    }
}

// Снимок отстаёт на один advance. При смене тега, на месте и в воздухе
// время нециклической позы нельзя использовать как фазу переноса ноги.
fn cycle_phase(input: PoseInput<'_>) -> f32 {
    if let Some(m) = input.matched
        && m.motion == input.profile.motion
        && let Some((kind, dir)) = m.clip.split_once('_')
        && matches!(kind, "walk" | "run" | "crouch")
        && (kind == "crouch") == (input.frame.crouch >= 0.5)
        && matches!(dir, "f" | "fr" | "r" | "br" | "b" | "bl" | "l" | "fl")
    {
        return (m.time + input.dt * input.frame.rate).rem_euclid(1.0);
    }
    input.frame.phase
}

#[derive(Clone, Debug, Default)]
struct Spring {
    angle: Vec3,
    speed: Vec3,
}

impl Spring {
    fn tick(&mut self, dt: f32, k: f32, target: Vec3, limit: f32) {
        self.speed += ((target - self.angle) * k * k - 1.25 * k * self.speed) * dt;
        self.angle = (self.angle + self.speed * dt).clamp_length_max(limit);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Ik {
    target: Vec3,
    yaw: f32,
    weight: f32,
}

#[derive(Clone, Debug, Default)]
struct Corrections {
    pelvis: Vec3,
    spine: Vec3,
    head: Vec3,
    hair: [Vec3; 2],
    hem: Vec3,
    palms: [Vec3; 2],
    blink: Vec3,
    gaze: Vec3,
    brow: Vec3,
    smile: Vec3,
    jaw: Vec3,
    feet: [Ik; 2],
    hands: [Ik; 2],
    brace: f32,
}

impl Corrections {
    // Мост сохраняет коррекции между кадрами. В очередь попадают только
    // изменения, включая нули для снятия IK и возвращения к исходной позе.
    fn emit(
        &self,
        old: &Self,
        object: ObjectHandle,
        p: &CharacterProfile,
        requests: &mut Vec<AnimationRequest>,
    ) {
        let mut offset = |name: &str, v: Vec3, before: Vec3, local: bool| {
            if v != before && !name.is_empty() {
                let name = name.to_owned();
                let offset = v.into();
                requests.push(if local {
                    AnimationRequest::LocalBoneOffset {
                        object,
                        name,
                        offset,
                    }
                } else {
                    AnimationRequest::BoneOffset {
                        object,
                        name,
                        offset,
                    }
                });
            }
        };
        offset(&p.pelvis, self.pelvis, old.pelvis, false);
        offset(&p.spine, self.spine, old.spine, false);
        offset(&p.head, self.head, old.head, false);
        offset(&p.hem, self.hem, old.hem, false);
        offset(&p.jaw, self.jaw, old.jaw, true);
        for i in 0..2 {
            offset(&p.hair[i], self.hair[i], old.hair[i], false);
            offset(&p.palms[i], self.palms[i], old.palms[i], false);
            offset(&p.blink[i], self.blink, old.blink, true);
            offset(&p.gaze[i], self.gaze, old.gaze, true);
            offset(&p.smile[i], self.smile, old.smile, true);
            let mirror = Vec3::new(1.0, 1.0, if i == 0 { 1.0 } else { -1.0 });
            offset(&p.brow[i], self.brow * mirror, old.brow * mirror, true);
        }
        for i in 0..2 {
            for (name, new, prev) in [
                (&p.feet[i], self.feet[i], old.feet[i]),
                (&p.hands[i], self.hands[i], old.hands[i]),
            ] {
                if new != prev && !name.is_empty() {
                    requests.push(AnimationRequest::FootIk {
                        object,
                        name: name.clone(),
                        target: new.target.into(),
                        yaw: new.yaw,
                        weight: new.weight,
                    });
                }
            }
        }
        if !p.brace.is_empty() && self.brace != old.brace {
            requests.push(AnimationRequest::SetWeight {
                object,
                motion: p.brace.clone(),
                weight: self.brace,
                fade: 0.0,
            });
        }
    }
}
