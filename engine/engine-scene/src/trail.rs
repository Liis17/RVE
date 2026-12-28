//! Состояние следа во время игры: точки, участки, срок жизни и команды скриптов.
//!
//! Точки лежат в мировых координатах отдельно от настроек [`TrailRendererComponent`]. Их время
//! отсчитывает `World::advance_trails`, поэтому пауза останавливает след.

use crate::ribbon::TrailRendererComponent;
use engine_core::position::WorldPoint;
use glam::{DVec3, Mat4, Vec3};
use std::collections::VecDeque;

/// Точка следа. Для `points` обе кромки совпадают с точкой контакта, для `blade` это концы клинка.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrailPoint {
    pub edges: [WorldPoint; 2],
    /// Единичная нормаль поверхности; нулевая для `blade`.
    pub normal: Vec3,
    /// Время рождения по часам следов мира.
    pub born: f64,
    /// Путь от начала участка в метрах; для `blade` — по более быстрой кромке.
    pub distance: f64,
    /// Точки разных участков лентой не соединяются.
    pub section: u32,
}

/// Команда скрипта следу.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrailCommand {
    /// Точка контакта и нормаль поверхности в мировых координатах.
    AddPoint {
        position: WorldPoint,
        normal: Vec3,
    },
    Break,
    Clear,
}

impl TrailCommand {
    /// Точка контакта с проверкой: числа конечны, у нормали есть направление.
    pub fn add_point(position: Vec3, normal: Vec3) -> Result<Self, &'static str> {
        if !position.is_finite() {
            return Err("trail point position must be finite");
        }
        Self::add_world_point(WorldPoint::from_meters(position.to_array()), normal)
    }

    pub fn add_world_point(position: WorldPoint, normal: Vec3) -> Result<Self, &'static str> {
        if !position.to_meters().into_iter().all(f64::is_finite) {
            return Err("trail point position must be finite");
        }
        let normal = normal
            .as_dvec3()
            .try_normalize()
            .ok_or("trail point normal must be finite and non-zero")?;
        Ok(Self::AddPoint {
            position,
            normal: normal.as_vec3(),
        })
    }
}

/// Точки следа объекта от старых к новым.
#[derive(Clone, Debug, Default)]
pub struct TrailState {
    points: VecDeque<TrailPoint>,
    section: u32,
    /// Последний участок принимает новые точки.
    open: bool,
    /// Последняя точка ещё не отошла от зафиксированной на `min_distance` и следует за источником.
    provisional: bool,
}

impl TrailState {
    pub fn points(&self) -> &VecDeque<TrailPoint> {
        &self.points
    }

    /// Заканчивает участок: следующая точка начнёт новый.
    pub(crate) fn break_section(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.provisional = false;
        // Участку из одной точки рисовать нечего.
        if self.section_len(2) < 2 {
            self.points.pop_back();
        }
    }

    /// Точек в последнем участке, но не больше `limit`.
    fn section_len(&self, limit: usize) -> usize {
        self.points
            .iter()
            .rev()
            .take(limit)
            .take_while(|point| point.section == self.section)
            .count()
    }

    /// Принимает положение источника. Числа уже проверены на конечность.
    pub(crate) fn push(
        &mut self,
        settings: &TrailRendererComponent,
        edges: [WorldPoint; 2],
        normal: Vec3,
        now: f64,
    ) {
        if self.open
            && self.points.back().is_some_and(|last| {
                travelled(last.edges, edges) > f64::from(settings.break_distance)
            })
        {
            self.break_section();
        }
        let mut point = TrailPoint {
            edges,
            normal,
            born: now,
            distance: 0.0,
            section: self.section,
        };
        if !self.open || self.points.is_empty() {
            self.section = self.section.wrapping_add(1);
            point.section = self.section;
            self.open = true;
            self.provisional = false;
        } else {
            if self.provisional && !self.leaves_rest(settings, edges) {
                self.points.pop_back();
            }
            if let Some(fixed) = self.points.back() {
                let step = travelled(fixed.edges, edges);
                point.distance = fixed.distance + step;
                self.provisional = step < f64::from(settings.min_distance);
            }
        }
        self.points.push_back(point);
        while self.points.len() > settings.max_points as usize {
            self.points.pop_front();
        }
    }

    /// Источник уходит с места, где стоял дольше непрозрачной части срока. Тогда временная точка
    /// остаётся опорной: от старой взмах начинался бы уже погасшим.
    fn leaves_rest(&self, settings: &TrailRendererComponent, edges: [WorldPoint; 2]) -> bool {
        let count = self.points.len();
        let (fixed, last) = (&self.points[count - 2], &self.points[count - 1]);
        travelled(fixed.edges, edges) >= f64::from(settings.min_distance)
            && last.born - fixed.born > f64::from(settings.lifetime - settings.fade_time)
    }

    /// Удаляет истёкшие точки. Точка держится, пока не истекла следующая в участке: конец ленты
    /// тает, а не прыгает к следующей точке.
    pub(crate) fn expire(&mut self, lifetime: f32, now: f64) {
        let expired = |point: &TrailPoint| now - point.born >= f64::from(lifetime);
        while let Some(first) = self.points.front() {
            let finished = match self.points.get(1) {
                Some(next) if next.section == first.section => expired(next),
                _ => expired(first),
            };
            if !finished {
                break;
            }
            self.points.pop_front();
        }
        if self.points.is_empty() {
            self.open = false;
            self.provisional = false;
        }
    }
}

/// Концы клинка в мире; `None`, если матрица увела их за пределы конечных чисел. Смещение от
/// точной позиции `position` считается отдельно от больших координат.
pub(crate) fn blade_edges(
    settings: &TrailRendererComponent,
    matrix: Mat4,
    position: WorldPoint,
) -> Option<[WorldPoint; 2]> {
    let edges = [settings.blade_start, settings.blade_end].map(|point| {
        let local = matrix.transform_vector3(Vec3::from_array(point));
        position.translated(local.to_array().map(f64::from))
    });
    edges
        .iter()
        .all(|edge| edge.to_meters().iter().all(|meters| meters.is_finite()))
        .then_some(edges)
}

/// Непрозрачность точки возраста `age`: 1, затем спад до 0 за последние `fade_time` секунд.
pub fn trail_alpha(settings: &TrailRendererComponent, age: f64) -> f32 {
    if settings.fade_time <= 0.0 {
        return 1.0;
    }
    let left = f64::from(settings.lifetime) - age;
    (left / f64::from(settings.fade_time)).clamp(0.0, 1.0) as f32
}

fn travelled(from: [WorldPoint; 2], to: [WorldPoint; 2]) -> f64 {
    let meters = |point: WorldPoint| DVec3::from_array(point.to_meters());
    let step = |edge: usize| meters(from[edge]).distance(meters(to[edge]));
    step(0).max(step(1))
}

#[cfg(test)]
mod tests;
