//! Общая локомоция персонажей.
//! Один вызов `tick` на подшаг симуляции. Движение и push выполняет только
//! реализация [Motor] в транзакции хоста. Визуальная поза не нужна для расчёта шагов.

use engine_scene::{CharacterControllerComponent, DirectionalGait, LocomotionSettings};
use glam::{Quat, Vec3};

pub mod pose;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Intent {
    /// Мировое направление. Длина XZ до единицы задаёт аналоговую скорость.
    pub direction: Vec3,
    /// Желаемый поворот тела вокруг +Y, нулю соответствует -Z.
    pub yaw_deg: f32,
    pub jump: bool,
    pub run: bool,
    pub crouch: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovePlan {
    /// Постоянная капсула для World. При приседе меняется только высота цилиндра.
    pub capsule: CharacterControllerComponent,
    /// До движения сдвинуть центр по Y на эту величину, умноженную на |scale.y|.
    pub center_delta: f32,
    /// Только в копии для текущего движения отключить step_height и snap_distance.
    pub airborne: bool,
    pub displacement: Vec3,
}

impl MovePlan {
    /// Временные параметры для sweep. Исходные значения всегда остаются в capsule.
    pub fn movement_capsule(self) -> CharacterControllerComponent {
        if self.airborne {
            CharacterControllerComponent {
                step_height: 0.0,
                snap_distance: 0.0,
                ..self.capsule
            }
        } else {
            self.capsule
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionResult {
    /// Результат физики без сдвига центра от изменения высоты капсулы.
    pub translation: Vec3,
    pub grounded: bool,
    pub hit_ceiling: bool,
}

pub trait Motor {
    type Error;
    /// Проверить полную высоту цилиндра стоя (до масштаба), сохраняя позицию стоп.
    fn can_stand(&self, standing_height: f32) -> Result<bool, Self::Error>;
    fn move_character(&mut self, plan: MovePlan) -> Result<MotionResult, Self::Error>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MotionState {
    Grounded,
    Windup,
    Rising,
    Falling,
    LightLanding,
    HeavyLanding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Forward,
    ForwardRight,
    Right,
    BackRight,
    Back,
    BackLeft,
    Left,
    ForwardLeft,
}

/// Вперёд и назад симметричны. Аналоговый стик не должен менять скорость
/// скачком при переходе между двумя направлениями клипов.
fn gait(s: &LocomotionSettings, local: Vec3) -> DirectionalGait {
    let straight = DirectionalGait {
        walk: [s.walk_speed, s.walk_step_length],
        run: [s.run_speed, s.run_step_length],
        crouch: [s.crouch_speed, s.crouch_step_length],
    };
    if s.diagonal.is_none() && s.sideways.is_none() {
        return straight;
    }
    let diagonal = s.diagonal.unwrap_or(straight);
    let angle = local.x.abs().atan2(local.z.abs()) / std::f32::consts::FRAC_PI_4;
    let (from, to, t) = if angle <= 1.0 {
        (straight, diagonal, angle)
    } else {
        (diagonal, s.sideways.unwrap_or(straight), angle - 1.0)
    };
    let blend = |a: [f32; 2], b: [f32; 2]| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
    DirectionalGait {
        walk: blend(from.walk, to.walk),
        run: blend(from.run, to.run),
        crouch: blend(from.crouch, to.crouch),
    }
}

impl Direction {
    fn from_local(v: Vec3) -> Option<Self> {
        if v.with_y(0.0).length_squared() < 0.01 {
            return None;
        }
        let octant = (v.x.atan2(-v.z) / std::f32::consts::FRAC_PI_4).round() as i32;
        Some(
            [
                Self::Forward,
                Self::ForwardRight,
                Self::Right,
                Self::BackRight,
                Self::Back,
                Self::BackLeft,
                Self::Left,
                Self::ForwardLeft,
            ][octant.rem_euclid(8) as usize],
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventKind {
    LeftStep,
    RightStep,
    Jump,
    LightLanding,
    HeavyLanding,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocomotionEvent {
    pub kind: EventKind,
    /// Радиус слышимости в метрах при единичном пороге без препятствий.
    pub noise: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub state: MotionState,
    pub grounded: bool,
    pub yaw_deg: f32,
    pub crouch: f32,
    pub compression: f32,
    /// Фактическая скорость в мире.
    pub velocity: Vec3,
    /// Фактическое движение в осях тела (+X вправо, -Z вперёд).
    pub local_displacement: Vec3,
    pub local_velocity: Vec3,
    pub direction: Option<Direction>,
    /// Фаза полного цикла левой и правой ноги в [0, 1), скорость в циклах/с.
    pub phase: f32,
    pub rate: f32,
    /// Доля бега по фактической скорости с учётом направления и приседа, 0..1.
    pub run_weight: f32,
    pub events: Vec<LocomotionEvent>,
}

impl Frame {
    /// Единственное преобразование из осей тела в оси модели для motion matching.
    pub fn model_velocity(&self, yaw_offset_deg: f32) -> Vec3 {
        let velocity = if self.grounded {
            self.local_velocity.with_y(0.0)
        } else {
            self.local_velocity
        };
        Quat::from_rotation_y(-yaw_offset_deg.to_radians()) * velocity
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Locomotion {
    standing: CharacterControllerComponent,
    capsule: CharacterControllerComponent,
    yaw_deg: f32,
    grounded: bool,
    crouch: f32,
    horizontal: Vec3,
    vertical: f32,
    windup: Option<f32>,
    jump_held: bool,
    landing: f32,
    heavy: bool,
    phase: f32,
}

impl Locomotion {
    pub fn new(standing: CharacterControllerComponent, yaw_deg: f32, grounded: bool) -> Self {
        Self {
            standing,
            capsule: standing,
            yaw_deg,
            grounded,
            crouch: 0.0,
            horizontal: Vec3::ZERO,
            vertical: 0.0,
            windup: None,
            jump_held: false,
            landing: 0.0,
            heavy: false,
            phase: 0.0,
        }
    }

    /// Сбрасывает накопленную скорость, прыжок и контакт при потере управления.
    /// Высота присяда сохраняется до следующей проверки свободного места над головой.
    pub fn suspend(&mut self, yaw_deg: f32) {
        *self = Self {
            capsule: self.capsule,
            crouch: self.crouch,
            ..Self::new(self.standing, yaw_deg, false)
        };
    }

    /// Отменяет подготовку к прыжку до толчка, не меняя скорость в полёте.
    pub fn cancel_windup(&mut self) {
        if self.windup.take().is_some() {
            self.jump_held = false;
        }
    }

    pub fn yaw_deg(&self) -> f32 {
        self.yaw_deg
    }
    pub fn grounded(&self) -> bool {
        self.grounded
    }
    pub fn capsule(&self) -> CharacterControllerComponent {
        self.capsule
    }

    /// Положительный dt в секундах, команды и настройки проверены вызывающей стороной.
    /// При ошибке транзакции состояние остаётся прежним.
    pub fn tick<M: Motor>(
        &mut self,
        settings: &LocomotionSettings,
        intent: Intent,
        dt: f32,
        motor: &mut M,
    ) -> Result<Frame, M::Error> {
        debug_assert!(dt.is_finite() && dt > 0.0);
        let mut next = *self;
        let can_rise =
            !intent.crouch && self.crouch > 0.0 && motor.can_stand(self.standing.height)?;
        next.crouch = if intent.crouch {
            (self.crouch + dt / settings.crouch_time).min(1.0)
        } else if can_rise {
            (self.crouch - dt / settings.crouch_time).max(0.0)
        } else {
            self.crouch
        };
        next.capsule.height =
            self.standing.height * (1.0 - next.crouch * (1.0 - settings.crouch_height_ratio));
        let turn = (intent.yaw_deg - self.yaw_deg + 180.0).rem_euclid(360.0) - 180.0;
        let limit = settings.turn_speed_deg * dt;
        next.yaw_deg = (self.yaw_deg + turn.clamp(-limit, limit)).rem_euclid(360.0);

        let mut events = Vec::new();
        let horizontal = next.travel(settings, intent, dt);
        let vertical = next.fall(settings, intent.jump, dt, &mut events);
        let plan = MovePlan {
            capsule: next.capsule,
            center_delta: (next.capsule.height - self.capsule.height) * 0.5,
            airborne: !next.grounded,
            displacement: horizontal.with_y(vertical),
        };
        let result = motor.move_character(plan)?;
        next.contact(settings, result, self.vertical, dt, &mut events);
        let velocity = result.translation / dt;
        let local = Quat::from_rotation_y(-next.yaw_deg.to_radians()) * result.translation;
        let (rate, run_weight) = if self.grounded && next.grounded && !plan.airborne {
            next.steps(
                gait(settings, local),
                result.translation.with_y(0.0).length(),
                dt,
                &mut events,
            )
        } else {
            (0.0, 0.0)
        };
        let (state, compression) = next.pose_state(settings);
        *self = next;
        Ok(Frame {
            state,
            grounded: next.grounded,
            yaw_deg: next.yaw_deg,
            crouch: next.crouch,
            compression,
            velocity,
            local_displacement: local,
            local_velocity: local / dt,
            direction: Direction::from_local(local / dt),
            phase: next.phase,
            rate,
            run_weight,
            events,
        })
    }

    fn travel(&mut self, s: &LocomotionSettings, intent: Intent, dt: f32) -> Vec3 {
        let local = Quat::from_rotation_y(-self.yaw_deg.to_radians()) * intent.direction;
        let g = gait(s, local);
        let speed = if self.crouch > 0.0 || intent.crouch {
            g.crouch[0]
        } else if intent.run {
            g.run[0]
        } else {
            g.walk[0]
        };
        let target = intent.direction.with_y(0.0).clamp_length_max(1.0) * speed;
        let delta = target - self.horizontal;
        let accel = if delta.dot(self.horizontal) < 0.0 {
            s.braking
        } else {
            s.acceleration
        };
        // Интеграл разгона до цели и остатка подшага с постоянной скоростью.
        let change = delta.clamp_length_max(accel * dt);
        self.horizontal += change;
        self.horizontal * dt - change * (0.5 * (delta.length() / accel).min(dt))
    }

    fn fall(
        &mut self,
        s: &LocomotionSettings,
        jump: bool,
        dt: f32,
        events: &mut Vec<LocomotionEvent>,
    ) -> f32 {
        if jump && !self.jump_held && self.grounded && self.windup.is_none() {
            self.windup = Some(s.jump_windup);
        }
        self.jump_held = jump;
        let mut air_dt = dt;
        // Заявка принята на опоре. Даже при сходе с края до толчка запускаем её ровно раз.
        if let Some(remaining) = self.windup {
            if remaining <= dt {
                self.windup = None;
                self.grounded = false;
                self.vertical = s.jump_speed;
                air_dt = dt - remaining;
                events.push(LocomotionEvent {
                    kind: EventKind::Jump,
                    noise: 5.0,
                });
            } else {
                self.windup = Some(remaining - dt);
            }
        }
        if self.grounded && (self.standing.step_height > 0.0 || self.standing.snap_distance > 0.0) {
            return 0.0;
        }
        let before = self.vertical;
        self.vertical = (before - s.gravity * air_dt).max(-s.terminal_speed);
        (before + self.vertical) * 0.5 * air_dt
    }

    fn contact(
        &mut self,
        s: &LocomotionSettings,
        result: MotionResult,
        previous_vertical: f32,
        dt: f32,
        events: &mut Vec<LocomotionEvent>,
    ) {
        if result.hit_ceiling && self.vertical > 0.0 {
            self.vertical = 0.0;
        }
        let supported = result.grounded && self.vertical <= 0.0;
        self.landing = (self.landing - dt).max(0.0);
        if supported {
            // На первом контакте после spawn гравитация начислена за полный кадр,
            // хотя опора могла быть прямо под ногами. Ограничиваем скорость
            // фактическим падением из покоя (v² = 2gh).
            let mut impact = -self.vertical;
            if !self.grounded && previous_vertical == 0.0 {
                impact = impact.min((2.0 * s.gravity * (-result.translation.y).max(0.0)).sqrt());
            }
            if !self.grounded && impact > 0.8 {
                self.heavy = impact >= s.heavy_landing_speed;
                self.landing = 0.24;
                events.push(LocomotionEvent {
                    kind: if self.heavy {
                        EventKind::HeavyLanding
                    } else {
                        EventKind::LightLanding
                    },
                    noise: impact * 1.6,
                });
            }
            self.vertical = 0.0;
        } else {
            self.landing = 0.0;
        }
        self.grounded = supported;
    }

    fn pose_state(&self, s: &LocomotionSettings) -> (MotionState, f32) {
        if let Some(remaining) = self.windup {
            (
                MotionState::Windup,
                0.35 * (1.0 - remaining / s.jump_windup),
            )
        } else if !self.grounded {
            (
                if self.vertical > 0.0 {
                    MotionState::Rising
                } else {
                    MotionState::Falling
                },
                0.0,
            )
        } else if self.landing > 0.0 {
            let wave = (std::f32::consts::PI * self.landing / 0.24).sin().powi(2);
            if self.heavy {
                (MotionState::HeavyLanding, 0.8 * wave)
            } else {
                (MotionState::LightLanding, 0.43 * wave)
            }
        } else {
            (MotionState::Grounded, 0.0)
        }
    }

    fn steps(
        &mut self,
        gait: DirectionalGait,
        distance: f32,
        dt: f32,
        events: &mut Vec<LocomotionEvent>,
    ) -> (f32, f32) {
        let speed = distance / dt;
        if speed < 0.1 {
            return (0.0, 0.0);
        }
        let [walk_speed, walk_length] = gait.walk;
        let [run_speed, run_length] = gait.run;
        let run =
            ((speed - walk_speed) / (run_speed - walk_speed).max(f32::EPSILON)).clamp(0.0, 1.0);
        let length = walk_length + (run_length - walk_length) * run;
        let length = length + (gait.crouch[1] - length) * self.crouch;
        let cycles = distance / (2.0 * length);
        let end = self.phase + cycles;
        let half = if self.phase < 0.5 { 0.5 } else { 1.0 };
        if end >= half {
            let noise = (4.0 + 6.0 * run) * (1.0 - 0.75 * self.crouch);
            events.push(LocomotionEvent {
                kind: if half == 0.5 {
                    EventKind::RightStep
                } else {
                    EventKind::LeftStep
                },
                noise,
            });
        }
        self.phase = end.fract();
        (cycles / dt, run * (1.0 - self.crouch))
    }
}

#[cfg(test)]
mod tests;
