//! Motion matching: база признаков кадров клипов, поиск ближайшего кадра и инерциализация.
//!
//! База строится один раз по скелету: для каждого кадра клипа записываются позиции и скорости
//! выбранных костей в координатах модели и скорость клипа из настроек. Признаки нормализуются
//! по группам и умножаются на веса групп. Во время проигрывания признаки позы берутся из базы
//! в текущем кадре, а признак траектории — из цели скрипта, поэтому выбор зависит только от
//! базы и цели и совпадает на всех аниматорах с одинаковыми клипами и скелетом.
//!
//! Переход не смешивает две позы: разница между старой и новой позой (и её скорость) запоминается
//! как смещение и гаснет критически задемпфированной пружиной с полупериодом `blend_time`.

use crate::animator::AnimatorError;
use crate::clip::{Clip, wrap_time};
use crate::pose::Pose;
use crate::skeleton::Skeleton;
use glam::{Quat, Vec3};

/// Частота кадров базы, кадров в секунду клипа.
pub const MATCH_SAMPLE_RATE: f32 = 30.0;
/// Предел числа кадров базы одного движения.
pub const MAX_MATCH_FRAMES: usize = 65_536;
/// Шаг конечной разности для скоростей костей и позы перехода, секунды клипа.
const VELOCITY_STEP: f32 = 1.0 / 60.0;
/// Кадр того же клипа ближе этого окна (секунды) считается продолжением, а не переходом.
const SAME_CLIP_WINDOW: f32 = 0.2;

/// Клип базы motion matching.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchClip {
    /// Индекс в списке клипов аниматора.
    pub clip: usize,
    /// Скорость персонажа в координатах модели, м/с; клипы без root motion задают её явно.
    pub velocity: [f32; 3],
    /// Тег записи. Цель с непустым тегом ищет только среди записей с тем же тегом.
    pub tag: String,
    pub looping: bool,
}

/// Настройки поиска и перехода.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchSettings {
    /// Узлы скелета, позиции и скорости которых сравниваются.
    pub bones: Vec<usize>,
    /// Период поиска в секундах; смена тега цели запускает поиск сразу.
    pub search_interval: f32,
    /// Полупериод затухания смещения перехода в секундах; 0 — мгновенная смена.
    pub blend_time: f32,
    pub pose_weight: f32,
    pub velocity_weight: f32,
    pub trajectory_weight: f32,
}

impl Default for MatchSettings {
    fn default() -> Self {
        Self {
            bones: Vec::new(),
            search_interval: 0.1,
            blend_time: 0.1,
            pose_weight: 1.0,
            velocity_weight: 1.0,
            trajectory_weight: 1.0,
        }
    }
}

/// Признаки всех кадров движения motion matching.
#[derive(Debug, PartialEq)]
pub struct MatchDatabase {
    entries: Vec<MatchClip>,
    settings: MatchSettings,
    rest: Pose,
    /// Первый кадр записи в `features` и число её кадров.
    ranges: Vec<(usize, usize)>,
    /// Длительность клипа записи, секунды.
    durations: Vec<f32>,
    dims: usize,
    /// Нормализованные признаки: `dims` чисел на кадр.
    features: Vec<f32>,
    /// Множитель признака траектории (вес / разброс скоростей клипов).
    trajectory_scale: f32,
}

/// Результат поиска: запись базы, время в клипе и стоимость.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Candidate {
    entry: usize,
    time: f32,
    cost: f32,
}

impl MatchDatabase {
    /// Строит базу. `name` попадает в ошибки как имя движения.
    pub fn build(
        name: &str,
        clips: &[Clip],
        skeleton: &Skeleton,
        entries: Vec<MatchClip>,
        settings: MatchSettings,
    ) -> Result<Self, AnimatorError> {
        let invalid = |reason| AnimatorError::InvalidMotion {
            motion: name.to_owned(),
            reason,
        };
        if entries.is_empty() {
            return Err(invalid("в motion matching нужен хотя бы один клип"));
        }
        let nodes = skeleton.nodes().len();
        if settings.bones.iter().any(|&bone| bone >= nodes) {
            return Err(invalid("кость motion matching вне скелета"));
        }
        let finite_non_negative = |value: f32| value.is_finite() && value >= 0.0;
        if !(settings.search_interval.is_finite() && settings.search_interval > 0.0) {
            return Err(invalid("search_interval должен быть конечным и больше 0"));
        }
        if !finite_non_negative(settings.blend_time)
            || !finite_non_negative(settings.pose_weight)
            || !finite_non_negative(settings.velocity_weight)
            || !finite_non_negative(settings.trajectory_weight)
        {
            return Err(invalid(
                "blend_time и веса motion matching должны быть конечными и не меньше 0",
            ));
        }
        for entry in &entries {
            if entry.clip >= clips.len() {
                return Err(invalid("клип motion matching вне списка клипов"));
            }
            if !Vec3::from(entry.velocity).is_finite() {
                return Err(invalid("скорость клипа motion matching не конечна"));
            }
        }

        let bones = settings.bones.len();
        let dims = bones * 6 + 3;
        let mut ranges = Vec::with_capacity(entries.len());
        let mut durations = Vec::with_capacity(entries.len());
        let mut total = 0usize;
        for entry in &entries {
            let duration = clips[entry.clip].duration();
            let count = frame_count(duration, entry.looping);
            ranges.push((total, count));
            durations.push(duration);
            total += count;
            if total > MAX_MATCH_FRAMES {
                return Err(invalid("в базе motion matching слишком много кадров"));
            }
        }

        let rest = Pose::rest(skeleton);
        let mut features = Vec::with_capacity(total * dims);
        let mut pose = rest.clone();
        let mut previous = rest.clone();
        for (index, entry) in entries.iter().enumerate() {
            let clip = &clips[entry.clip];
            let (_, count) = ranges[index];
            for frame in 0..count {
                let time = frame_time(durations[index], count, entry.looping, frame);
                sample_clip(clip, &rest, time, entry.looping, &mut pose);
                sample_clip(
                    clip,
                    &rest,
                    previous_time(time, entry.looping),
                    entry.looping,
                    &mut previous,
                );
                let step = time - previous_time(time, entry.looping);
                let step = if step > 0.0 { step } else { VELOCITY_STEP };
                let world = pose.world_matrices(skeleton);
                let before = previous.world_matrices(skeleton);
                for &bone in &settings.bones {
                    features.extend_from_slice(&world[bone].w_axis.truncate().to_array());
                }
                for &bone in &settings.bones {
                    let velocity = (world[bone].w_axis - before[bone].w_axis).truncate() / step;
                    features.extend_from_slice(&velocity.to_array());
                }
                features.extend_from_slice(&entry.velocity);
            }
        }

        // Разброс группы — среднее стандартных отклонений её измерений.
        let group = |start: usize, len: usize, weight: f32, features: &mut [f32]| -> f32 {
            let scale = if len == 0 || total == 0 {
                weight
            } else {
                let mut deviation = 0.0f64;
                for dim in start..start + len {
                    let mean = (0..total)
                        .map(|frame| features[frame * dims + dim] as f64)
                        .sum::<f64>()
                        / total as f64;
                    let variance = (0..total)
                        .map(|frame| (features[frame * dims + dim] as f64 - mean).powi(2))
                        .sum::<f64>()
                        / total as f64;
                    deviation += variance.sqrt();
                }
                let deviation = (deviation / len as f64) as f32;
                if deviation > 1e-6 {
                    weight / deviation
                } else {
                    weight
                }
            };
            for frame in 0..total {
                for dim in start..start + len {
                    features[frame * dims + dim] *= scale;
                }
            }
            scale
        };
        group(0, bones * 3, settings.pose_weight, &mut features);
        group(
            bones * 3,
            bones * 3,
            settings.velocity_weight,
            &mut features,
        );
        let trajectory_scale = group(bones * 6, 3, settings.trajectory_weight, &mut features);

        Ok(Self {
            entries,
            settings,
            rest,
            ranges,
            durations,
            dims,
            features,
            trajectory_scale,
        })
    }

    pub fn entries(&self) -> &[MatchClip] {
        &self.entries
    }

    pub fn settings(&self) -> &MatchSettings {
        &self.settings
    }

    /// Число кадров базы.
    pub fn frame_count(&self) -> usize {
        self.features.len() / self.dims
    }

    /// Кадр записи, ближайший к `time`.
    fn frame_at(&self, entry: usize, time: f32) -> usize {
        let (start, count) = self.ranges[entry];
        let duration = self.durations[entry];
        let looping = self.entries[entry].looping;
        if count <= 1 || duration <= 0.0 {
            return start;
        }
        let segments = if looping { count } else { count - 1 };
        let position = (wrap_time(time, duration, looping) / duration * segments as f32).round();
        let local = if looping {
            position as usize % count
        } else {
            (position as usize).min(count - 1)
        };
        start + local
    }

    /// Заполняет запрос: признаки позы из кадра `entry`/`time` (или нули) и цель траектории.
    fn query(&self, current: Option<(usize, f32)>, goal: Vec3, out: &mut Vec<f32>) {
        out.clear();
        let pose_dims = self.dims - 3;
        match current {
            Some((entry, time)) => {
                let frame = self.frame_at(entry, time);
                out.extend_from_slice(&self.features[frame * self.dims..][..pose_dims]);
            }
            None => out.resize(pose_dims, 0.0),
        }
        out.extend_from_slice(&(goal * self.trajectory_scale).to_array());
    }

    /// Стоимость кадра; без позы сравнивается только траектория.
    fn cost(&self, frame: usize, query: &[f32], with_pose: bool) -> f32 {
        let features = &self.features[frame * self.dims..][..self.dims];
        let start = if with_pose { 0 } else { self.dims - 3 };
        features[start..]
            .iter()
            .zip(&query[start..])
            .map(|(a, b)| (a - b) * (a - b))
            .sum()
    }

    /// Лучший кадр подходящих записей; при равной стоимости побеждает меньший индекс.
    fn search(&self, query: &[f32], tag: &str, with_pose: bool) -> Option<Candidate> {
        let mut best: Option<Candidate> = None;
        for (entry, clip) in self.entries.iter().enumerate() {
            if !tag_matches(&clip.tag, tag) {
                continue;
            }
            let (start, count) = self.ranges[entry];
            for local in 0..count {
                let cost = self.cost(start + local, query, with_pose);
                if best.is_none_or(|best| cost < best.cost) {
                    best = Some(Candidate {
                        entry,
                        time: frame_time(self.durations[entry], count, clip.looping, local),
                        cost,
                    });
                }
            }
        }
        best
    }
}

/// Цель поиска от скрипта: желаемая скорость в координатах модели и тег.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MatchGoal {
    pub(crate) velocity: Vec3,
    pub(crate) tag: String,
    /// Растёт при смене тега: проигрывания запускают поиск сразу.
    pub(crate) serial: u64,
}

/// Смещение узла после перехода и скорость его изменения.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Offset {
    translation: Vec3,
    translation_velocity: Vec3,
    /// Вектор поворота (ось × угол), применяется слева к повороту клипа.
    rotation: Vec3,
    rotation_velocity: Vec3,
}

/// Состояние проигрывания движения motion matching.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MatchState {
    pub(crate) entry: usize,
    pub(crate) time: f32,
    since_search: f32,
    serial: u64,
    offsets: Vec<Offset>,
    query: Vec<f32>,
}

impl MatchState {
    /// Первый выбор без признаков позы: только траектория и тег цели.
    pub(crate) fn start(database: &MatchDatabase, goal: &MatchGoal) -> Self {
        let mut query = Vec::new();
        database.query(None, goal.velocity, &mut query);
        let candidate = database
            .search(&query, &goal.tag, false)
            .unwrap_or(Candidate {
                entry: 0,
                time: 0.0,
                cost: 0.0,
            });
        Self {
            entry: candidate.entry,
            time: candidate.time,
            since_search: 0.0,
            serial: goal.serial,
            offsets: vec![Offset::default(); database.rest.transforms.len()],
            query,
        }
    }

    /// Продвигает время на `dt × speed`, гасит смещения и при необходимости переходит.
    pub(crate) fn advance(
        &mut self,
        database: &MatchDatabase,
        clips: &[Clip],
        goal: &MatchGoal,
        dt: f32,
        speed: f32,
    ) {
        let halflife = database.settings.blend_time;
        for offset in &mut self.offsets {
            decay(
                &mut offset.translation,
                &mut offset.translation_velocity,
                halflife,
                dt,
            );
            decay(
                &mut offset.rotation,
                &mut offset.rotation_velocity,
                halflife,
                dt,
            );
        }
        let entry = &database.entries[self.entry];
        let duration = database.durations[self.entry];
        let unwrapped = self.time + dt * speed;
        let at_end = !entry.looping && unwrapped >= duration;
        self.time = wrap_time(unwrapped, duration, entry.looping);
        self.since_search += dt;
        if self.since_search < database.settings.search_interval
            && self.serial == goal.serial
            && !at_end
        {
            return;
        }
        self.since_search = 0.0;
        self.serial = goal.serial;
        let mut query = std::mem::take(&mut self.query);
        database.query(Some((self.entry, self.time)), goal.velocity, &mut query);
        let current_cost = if tag_matches(&entry.tag, &goal.tag) {
            database.cost(database.frame_at(self.entry, self.time), &query, true)
        } else {
            f32::INFINITY
        };
        let best = database.search(&query, &goal.tag, true);
        self.query = query;
        let Some(best) = best else {
            return;
        };
        if best.entry == self.entry
            && clip_distance(best.time, self.time, duration, entry.looping) < SAME_CLIP_WINDOW
        {
            return;
        }
        if best.cost < current_cost {
            self.transition(database, clips, best.entry, best.time, speed);
        }
    }

    /// Переход на запись `entry` во время `time`: смещение сохраняет позу и её скорость.
    fn transition(
        &mut self,
        database: &MatchDatabase,
        clips: &[Clip],
        entry: usize,
        time: f32,
        speed: f32,
    ) {
        if database.settings.blend_time <= 0.0 {
            self.entry = entry;
            self.time = time;
            return;
        }
        let rest = &database.rest;
        let old = &database.entries[self.entry];
        let new = &database.entries[entry];
        let mut source = rest.clone();
        let mut source_before = rest.clone();
        let mut target = rest.clone();
        let mut target_before = rest.clone();
        let old_duration = database.durations[self.entry];
        let new_duration = database.durations[entry];
        let old_clip = &clips[old.clip];
        let new_clip = &clips[new.clip];
        sample_clip(old_clip, rest, self.time, old.looping, &mut source);
        sample_clip(
            old_clip,
            rest,
            self.time - VELOCITY_STEP,
            old.looping,
            &mut source_before,
        );
        sample_clip(new_clip, rest, time, new.looping, &mut target);
        sample_clip(
            new_clip,
            rest,
            time - VELOCITY_STEP,
            new.looping,
            &mut target_before,
        );
        let old_step = rate_step(self.time, old_duration, old.looping) / speed.max(1e-6);
        let new_step = rate_step(time, new_duration, new.looping) / speed.max(1e-6);
        for (node, offset) in self.offsets.iter_mut().enumerate() {
            let source_now = source.transforms[node];
            let source_was = source_before.transforms[node];
            let target_now = target.transforms[node];
            let target_was = target_before.transforms[node];
            // Поза источника включает ещё не погасшее смещение.
            let source_translation = source_now.translation + offset.translation;
            let source_rotation = Quat::from_scaled_axis(offset.rotation) * source_now.rotation;
            let source_velocity =
                velocity(source_was.translation, source_now.translation, old_step)
                    + offset.translation_velocity;
            let source_angular = angular(source_was.rotation, source_now.rotation, old_step)
                + offset.rotation_velocity;
            let target_velocity =
                velocity(target_was.translation, target_now.translation, new_step);
            let target_angular = angular(target_was.rotation, target_now.rotation, new_step);
            *offset = Offset {
                translation: source_translation - target_now.translation,
                translation_velocity: source_velocity - target_velocity,
                rotation: scaled_axis(source_rotation * target_now.rotation.inverse()),
                rotation_velocity: source_angular - target_angular,
            };
        }
        self.entry = entry;
        self.time = time;
    }

    /// Записывает позу текущего кадра со смещением перехода; `out` должна быть позой покоя.
    pub(crate) fn sample(&self, database: &MatchDatabase, clips: &[Clip], out: &mut Pose) {
        let entry = &database.entries[self.entry];
        clips[entry.clip].sample(self.time, entry.looping, out);
        for (transform, offset) in out.transforms.iter_mut().zip(&self.offsets) {
            transform.translation += offset.translation;
            if offset.rotation != Vec3::ZERO {
                transform.rotation =
                    (Quat::from_scaled_axis(offset.rotation) * transform.rotation).normalize();
            }
        }
    }
}

/// Пустой тег цели не ограничивает поиск.
fn tag_matches(entry: &str, goal: &str) -> bool {
    goal.is_empty() || entry == goal
}

/// Число кадров базы для клипа: цикл не повторяет конец, нецикличный клип включает его.
fn frame_count(duration: f32, looping: bool) -> usize {
    if !duration.is_finite() || duration <= 0.0 {
        return 1;
    }
    let segments = ((duration * MATCH_SAMPLE_RATE).round() as usize).max(1);
    if looping { segments } else { segments + 1 }
}

fn frame_time(duration: f32, count: usize, looping: bool, frame: usize) -> f32 {
    if count <= 1 || !duration.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    let segments = if looping { count } else { count - 1 };
    duration * frame as f32 / segments as f32
}

/// Время для конечной разности назад; в начале нецикличного клипа шаг идёт вперёд.
fn previous_time(time: f32, looping: bool) -> f32 {
    if looping || time >= VELOCITY_STEP {
        time - VELOCITY_STEP
    } else {
        time
    }
}

/// Реальный шаг между `time - VELOCITY_STEP` и `time` после зажима нецикличного клипа.
fn rate_step(time: f32, duration: f32, looping: bool) -> f32 {
    let before = wrap_time(time - VELOCITY_STEP, duration, looping);
    let now = wrap_time(time, duration, looping);
    if looping {
        VELOCITY_STEP
    } else if now > before {
        now - before
    } else {
        f32::INFINITY
    }
}

fn sample_clip(clip: &Clip, rest: &Pose, time: f32, looping: bool, out: &mut Pose) {
    out.transforms.clear();
    out.transforms.extend_from_slice(&rest.transforms);
    clip.sample(time, looping, out);
}

fn clip_distance(a: f32, b: f32, duration: f32, looping: bool) -> f32 {
    let distance = (a - b).abs();
    if looping && duration > 0.0 {
        distance.min(duration - distance)
    } else {
        distance
    }
}

fn velocity(before: Vec3, now: Vec3, step: f32) -> Vec3 {
    if step.is_finite() && step > 0.0 {
        (now - before) / step
    } else {
        Vec3::ZERO
    }
}

fn angular(before: Quat, now: Quat, step: f32) -> Vec3 {
    if step.is_finite() && step > 0.0 {
        scaled_axis(now * before.inverse()) / step
    } else {
        Vec3::ZERO
    }
}

/// Вектор поворота по кратчайшему пути.
fn scaled_axis(rotation: Quat) -> Vec3 {
    let rotation = if rotation.w < 0.0 {
        -rotation
    } else {
        rotation
    };
    rotation.normalize().to_scaled_axis()
}

/// Критически задемпфированная пружина к нулю с полупериодом `halflife`.
fn decay(x: &mut Vec3, v: &mut Vec3, halflife: f32, dt: f32) {
    if halflife <= 0.0 {
        *x = Vec3::ZERO;
        *v = Vec3::ZERO;
        return;
    }
    if dt <= 0.0 {
        return;
    }
    let y = 2.0 * std::f32::consts::LN_2 / halflife;
    let j = *v + *x * y;
    let e = (-y * dt).exp();
    *x = e * (*x + j * dt);
    *v = e * (*v - j * y * dt);
}

#[cfg(test)]
mod tests;
