//! Последовательность опор и двухзвенная IK. Размеры в метрах по скелету Мики.
use super::{Corrections, Ik, PoseInput, angle, smooth};
use engine_scene::CharacterProfile;
use glam::{Quat, Vec3};
use std::f32::consts::PI;

type Ray<'a> = dyn FnMut(Vec3, Vec3) -> Option<(Vec3, Vec3)> + 'a;
const SIDES: [f32; 2] = [1.0, -1.0];

#[derive(Clone, Debug, Default)]
pub(super) struct Contacts {
    feet: [Foot; 2],
    drop: f32,
    hand: Option<Hand>,
}

#[derive(Clone, Copy, Debug)]
struct Anchor {
    point: Vec3,
    yaw: f32,
}

#[derive(Clone, Debug)]
struct Swing {
    from: Anchor,
    start_phase: f32,
    progress: f32,
    landing: Option<Anchor>,
}

#[derive(Clone, Debug, Default)]
struct Foot {
    anchor: Option<Anchor>,
    swing: Option<Swing>,
}

struct Step {
    scale: f32,
    rest: Vec3,
    yaw: f32,
    phase: f32,
    duty: f32,
    rate: f32,
    velocity: Vec3,
    lift: f32,
}

impl Contacts {
    pub(super) fn rebase(&mut self, delta: Vec3) {
        for foot in &mut self.feet {
            if let Some(anchor) = &mut foot.anchor {
                anchor.point += delta;
            }
            if let Some(swing) = &mut foot.swing {
                swing.from.point += delta;
                if let Some(landing) = &mut swing.landing {
                    landing.point += delta;
                }
            }
        }
        if let Some(hand) = &mut self.hand {
            hand.point += delta;
        }
    }

    pub(super) fn update(
        &mut self,
        input: PoseInput<'_>,
        phase: f32,
        rotation: Quat,
        hip: f32,
        ray: &mut Ray<'_>,
        out: &mut Corrections,
    ) -> f32 {
        let PoseInput {
            frame, origin, dt, ..
        } = input;
        if !frame.grounded {
            *self = Self::default();
            return 0.0;
        }
        // Опоры, скорость и лучи остаются в мире. Масштабируем только размеры
        // тела и пороги расстояний, сохраняя длительность шага и углы.
        let scale = input.profile.rig_height / CharacterProfile::DEFAULT_RIG_HEIGHT;
        // Без явных размеров сохраняем прежние пропорции относительно роста.
        let (hip_height, ankle_height, length) =
            input.profile.leg.map_or((0.804, 0.10, 0.726), |leg| {
                (
                    leg.hip_height / scale,
                    leg.ankle_height / scale,
                    leg.length / scale,
                )
            });
        let yaw = (frame.yaw_deg + input.profile.yaw_offset_deg).to_radians();
        let stride = rotation * Quat::from_rotation_y(hip);
        let velocity = frame.velocity.with_y(0.0);
        let speed = velocity.length();
        let walking = frame.rate > 0.0 && speed >= 0.1;
        let cycle_length = if walking {
            speed / frame.rate / scale
        } else {
            0.0
        };
        // Старые профили калиброваны по длине полного цикла Мики. На риге
        // с измеренными ногами даже бег вбок может быть короче её прогулочного шага.
        let run = if input.profile.leg.is_some() {
            smooth(frame.run_weight)
        } else {
            smooth((cycle_length - 2.1) / (3.3 - 2.1))
        };
        let lateral = (stride.conjugate() * velocity.normalize_or_zero()).x.abs();
        let width = 0.11 + 0.095 * lateral;
        let mut drop = 0.0f32;
        for (i, side) in SIDES.into_iter().enumerate() {
            let split = if walking {
                0.0
            } else {
                frame.crouch * (side * 0.15 - 0.036)
            };
            let step = Step {
                scale,
                rest: origin + stride * Vec3::new(width * side, 0.0, split) * scale,
                yaw: yaw + hip,
                phase: (phase + i as f32 * 0.5).fract(),
                // Ограничиваем длину опорной части цикла досягаемостью ноги.
                duty: (0.46 + 0.14 * frame.crouch).min(0.80 / cycle_length.max(0.80)),
                rate: if walking { frame.rate } else { 0.0 },
                velocity,
                lift: (0.055 + 0.13 * run - 0.024 * frame.crouch) * scale,
            };
            let can_step = self.feet[1 - i].swing.is_none();
            let Some(foot) = self.feet[i].place(step, can_step, dt, ray) else {
                continue;
            };
            // Досягаемость и просадку таза считаем в размерах эталонного рига.
            let ankle =
                rotation.conjugate() * (foot.point - origin) / scale + Vec3::Y * ankle_height;
            out.feet[i] = Ik {
                target: ankle * scale,
                yaw: angle(foot.yaw - yaw),
                weight: 1.0,
            };
            // Длина бедра и голени ограничивает высоту таза на уступах.
            let reach = (length.powi(2) - (ankle.x - side * 0.09).powi(2) - ankle.z.powi(2))
                .max(0.16)
                .sqrt();
            let pelvis =
                hip_height - 0.226 * frame.crouch - if walking { 0.033 + 0.047 * run } else { 0.0 };
            drop = drop.max(pelvis - ankle.y - reach);
        }
        self.drop = drop
            .min(0.20)
            .clamp(self.drop - 0.88 * dt, self.drop + 1.4 * dt);
        let offset = (-self.drop - 0.18 * frame.compression) * scale;
        for foot in &mut out.feet {
            if foot.weight > 0.0 {
                foot.target.y -= offset;
            }
        }
        let base = origin + Vec3::Y * offset;
        let shoulder = (1.31 - 0.31 * frame.crouch) * scale;
        let contact = nearest_hand(
            base,
            rotation,
            shoulder,
            scale,
            self.hand.map(|h| h.index),
            ray,
        );
        self.hand = match (self.hand, contact) {
            (Some(hand), Some(mut hit)) if hit.index == hand.index => {
                hit.weight = (hand.weight + dt * 6.0).min(1.0);
                Some(hit)
            }
            (Some(mut hand), _) => {
                hand.weight -= dt * 5.0;
                (hand.weight > 0.0).then_some(hand)
            }
            (None, hit) => hit.map(|mut h| {
                h.weight = (dt * 6.0).min(1.0);
                h
            }),
        };
        if let Some(hand) = self.hand {
            hand.apply(base, rotation, out);
        }
        offset
    }
}

// Не опускаем носок внутрь ступени или склона. Лучи ограничены локальной
// окрестностью стопы, чтобы не дотягиваться до другого этажа за краем.
fn support(point: Vec3, yaw: f32, scale: f32, ray: &mut Ray<'_>) -> Option<Anchor> {
    let forward = Quat::from_rotation_y(yaw) * Vec3::Z;
    let y = [-0.065, 0.0, 0.166]
        .into_iter()
        .filter_map(|d| {
            let (hit, n) = ray(
                point + (forward * d + Vec3::Y * 0.34) * scale,
                Vec3::NEG_Y * (0.76 * scale),
            )?;
            (n.y > 0.62 && hit.is_finite()).then_some(hit.y)
        })
        .reduce(f32::max)?;
    Some(Anchor {
        point: point.with_y(y),
        yaw,
    })
}

impl Foot {
    fn place(&mut self, step: Step, can_step: bool, dt: f32, ray: &mut Ray<'_>) -> Option<Anchor> {
        let Step {
            scale,
            rest,
            yaw,
            phase,
            duty,
            rate,
            velocity,
            lift,
        } = step;
        let walking = rate > 0.0;
        let lead = if walking { 0.5 * duty / rate } else { 0.0 };
        if self
            .anchor
            .is_none_or(|a| (a.point - rest).with_y(0.0).length() > 0.85 * scale)
        {
            self.swing = None;
            let advance = if walking && phase < duty {
                lead - phase / rate
            } else {
                0.0
            };
            self.anchor = support(rest + velocity * advance, yaw, scale, ray);
            if !walking || phase < duty {
                return self.anchor;
            }
        }
        let anchor = self.anchor?;
        let delta = (rest - anchor.point).with_y(0.0);
        let lift_off = if walking {
            // После старта с места стопа была под тазом, а не впереди него.
            // Начинаем первый перенос раньше, пока колено ещё согнуто.
            phase >= duty || delta.dot(velocity.normalize_or_zero()) > 0.4 * scale
        } else {
            can_step && (delta.length() > 0.035 * scale || angle(yaw - anchor.yaw).abs() > 0.12)
        };
        if self.swing.is_none() && lift_off {
            self.swing = Some(Swing {
                from: anchor,
                // При выходе из idle фаза уже может быть в середине маха.
                // Отсчитываем оставшийся путь от реального положения стопы.
                start_phase: phase,
                progress: 0.0,
                landing: None,
            });
        }
        let Some(swing) = &mut self.swing else {
            // Удерживаем XZ и направление в мире. Движущаяся или исчезнувшая
            // поверхность под опорой проверяется заново и при нулевой скорости.
            self.anchor = support(anchor.point.with_y(rest.y), anchor.yaw, scale, ray);
            return self.anchor;
        };
        let t = if !walking || swing.start_phase == 0.0 {
            (swing.progress + dt / 0.165).min(1.0)
        } else if phase < swing.start_phase {
            1.0
        } else {
            ((phase - swing.start_phase) / (1.0 - swing.start_phase)).max(swing.progress)
        };
        swing.progress = t;
        let remaining = if walking && t < 1.0 {
            (1.0 - phase) / rate
        } else {
            0.0
        };
        let end = swing
            .landing
            .or_else(|| support(rest + velocity * (lead + remaining), yaw, scale, ray));
        let Some(end) = end else {
            *self = Self::default();
            return None;
        };
        if t >= 0.8 {
            swing.landing = Some(end);
        }
        let start = swing.from;
        let u = smooth(t);
        let mut point = start.point.lerp(end.point, u);
        let facing = start.yaw + angle(end.yaw - start.yaw) * u;
        let height = if end.point.y > start.point.y {
            smooth(t * 2.8)
        } else {
            smooth((t - 0.65) / 0.35)
        };
        point.y =
            start.point.y + (end.point.y - start.point.y) * height + lift * (PI * t).sin().powi(2);
        if let Some(under) = support(point.with_y(rest.y), facing, scale, ray) {
            point.y = point.y.max(under.point.y);
        }
        self.anchor = Some(Anchor { point, yaw: facing });
        if t >= 1.0 {
            self.swing = None;
        }
        self.anchor
    }
}

#[derive(Clone, Copy, Debug)]
struct Hand {
    index: usize,
    point: Vec3,
    normal: Vec3,
    weight: f32,
}

fn nearest_hand(
    base: Vec3,
    rotation: Quat,
    shoulder: f32,
    scale: f32,
    previous: Option<usize>,
    ray: &mut Ray<'_>,
) -> Option<Hand> {
    let mut best = None;
    let mut distance = f32::INFINITY;
    for (index, side) in SIDES.into_iter().enumerate() {
        let arm = base + rotation * Vec3::new(side * 0.18 * scale, shoulder, 0.0);
        let bias = if previous == Some(index) {
            0.035 * scale
        } else {
            0.0
        };
        for dir in [
            Vec3::Z,
            Vec3::X * side,
            (Vec3::Z + Vec3::X * side).normalize(),
        ] {
            let direction = rotation * dir;
            for below in [0.175, 0.36] {
                let Some((point, normal)) =
                    ray(arm - Vec3::Y * (below * scale), direction * (0.57 * scale))
                else {
                    continue;
                };
                let reach = arm.distance(point) - bias;
                if normal.y.abs() < 0.25
                    && normal.dot(direction) < -0.38
                    && reach < 0.54 * scale
                    && reach < distance
                {
                    distance = reach;
                    best = Some(Hand {
                        index,
                        point: point + normal * (0.029 * scale),
                        normal,
                        weight: 0.0,
                    });
                }
            }
        }
    }
    best
}

impl Hand {
    fn apply(&self, base: Vec3, rotation: Quat, out: &mut Corrections) {
        let side = SIDES[self.index];
        let normal = rotation.conjugate() * self.normal;
        let wall = (-normal.x).atan2(-normal.z);
        let weight = smooth(self.weight);
        out.hands[self.index] = Ik {
            target: rotation.conjugate() * (self.point - base),
            yaw: wall + side * 2.78,
            weight,
        };
        // Полюс локтя и разворот раскрытой ладони независимы. Вектор
        // поворота ладони из исходной позы переносится в базис стены.
        let palm = Vec3::new(1.92479, -side * 1.04796, side * 2.78587);
        out.palms[self.index] = Quat::from_rotation_y(wall) * palm * (-0.7726142 * weight);
        out.brace = 0.45 * weight;
    }
}
