//! Сплайн: компонент объекта, проверка данных и математика кривой без GPU.
//!
//! Каждый сегмент приводится к кубической Bézier в локальных координатах, затем его контрольные
//! точки переводятся матрицей объекта в мир. Обратный порядок изменил бы форму Catmull-Rom при
//! неравномерном масштабе. Длина и расстояние считаются по мировой кривой, вычисления идут в `f64`.

use glam::{DVec3, Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Наибольшее число точек одного сплайна.
pub const MAX_SPLINE_POINTS: usize = 1024;

/// Подынтервалы сегмента, на каждом из которых длина считается пятиточечной квадратурой Гаусса.
const LENGTH_INTERVALS: usize = 8;
/// Узлы и веса квадратуры Гаусса — Лежандра на отрезке `[-1, 1]`.
const GAUSS: [(f64, f64); 5] = [
    (0.0, 0.568_888_888_888_888_9),
    (-0.538_469_310_105_683_1, 0.478_628_670_499_366_47),
    (0.538_469_310_105_683_1, 0.478_628_670_499_366_47),
    (-0.906_179_845_938_664, 0.236_926_885_056_189_08),
    (0.906_179_845_938_664, 0.236_926_885_056_189_08),
];
/// Производная короче этой доли размера сегмента считается нулевой.
const ZERO_DERIVATIVE: f64 = 1.0e-9;

/// Способ построения кривой по точкам.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplineKind {
    Linear,
    /// Centripetal Catmull-Rom (α = 0.5): проходит через точки без петель.
    #[default]
    CatmullRom,
    Bezier,
}

impl SplineKind {
    pub const ALL: [Self; 3] = [Self::Linear, Self::CatmullRom, Self::Bezier];

    /// Имя вида в файлах сцен и в скриптах.
    pub fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::CatmullRom => "catmull_rom",
            Self::Bezier => "bezier",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Точка сплайна в локальных координатах объекта. Ручки заданы смещением от точки и действуют
/// только для Bézier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplinePoint {
    pub position: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero")]
    pub in_tangent: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero")]
    pub out_tangent: [f32; 3],
}

impl SplinePoint {
    pub fn new(position: [f32; 3]) -> Self {
        Self {
            position,
            ..Self::default()
        }
    }

    /// Имя первого поля с NaN или бесконечностью.
    pub fn non_finite_field(&self) -> Option<&'static str> {
        [
            ("position", self.position),
            ("in_tangent", self.in_tangent),
            ("out_tangent", self.out_tangent),
        ]
        .into_iter()
        .find(|(_, value)| !value.iter().all(|number| number.is_finite()))
        .map(|(field, _)| field)
    }

    fn has_tangents(&self) -> bool {
        !is_zero(&self.in_tangent) || !is_zero(&self.out_tangent)
    }
}

fn is_zero(value: &[f32; 3]) -> bool {
    *value == [0.0; 3]
}

/// Кривая объекта. Пустой список точек допустим: скрипт может наполнять его по одной.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SplineComponent {
    pub kind: SplineKind,
    /// Соединяет последнюю точку с первой; при числе точек меньше двух не действует.
    pub closed: bool,
    pub points: Vec<SplinePoint>,
}

/// Причина, по которой данные сплайна недопустимы; `None` для верных.
pub fn spline_problem(spline: &SplineComponent) -> Option<String> {
    if spline.points.len() > MAX_SPLINE_POINTS {
        return Some(format!(
            "spline.points содержит {} точек, допустимо не больше {MAX_SPLINE_POINTS}",
            spline.points.len()
        ));
    }
    spline.points.iter().enumerate().find_map(|(index, point)| {
        point
            .non_finite_field()
            .map(|field| format!("spline.points[{index}].{field} должен содержать конечные числа"))
    })
}

/// Отказ запроса к кривой.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SplineError {
    /// `t` или расстояние — NaN или бесконечность.
    NonFiniteInput,
    /// Матрица объекта увела результат за пределы конечных чисел.
    NonFiniteResult,
}

impl fmt::Display for SplineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NonFiniteInput => "spline parameter must be finite",
            Self::NonFiniteResult => "spline has no finite world position",
        })
    }
}

impl std::error::Error for SplineError {}

/// Точка кривой в мире.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineSample {
    pub position: Vec3,
    /// Единичное направление кривой; нулевой вектор, если направления нет.
    pub tangent: Vec3,
    /// Параметр `0..1` после ограничения или заворачивания.
    pub t: f32,
    /// Расстояние от первой точки в метрах.
    pub distance: f32,
}

/// Выборка без округления мировой позиции до f32.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineSample64 {
    pub position: DVec3,
    pub tangent: Vec3,
    pub t: f32,
    pub distance: f32,
}

impl SplineSample64 {
    fn projected(self) -> Result<SplineSample, SplineError> {
        Ok(SplineSample {
            position: finite_vector(self.position)?,
            tangent: self.tangent,
            t: self.t,
            distance: self.distance,
        })
    }
}

/// Сечение кривой: точка в мире и расстояние от начала в метрах.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineSection {
    pub position: Vec3,
    pub distance: f64,
}

/// Контрольные точки кубической Bézier одного сегмента.
pub type SplineSegment = [DVec3; 4];

impl SplineComponent {
    pub fn is_closed(&self) -> bool {
        self.closed && self.points.len() >= 2
    }

    pub fn segment_count(&self) -> usize {
        if self.is_closed() {
            self.points.len()
        } else {
            self.points.len().saturating_sub(1)
        }
    }

    /// Контрольные точки сегмента `index < segment_count()` в мировых координатах.
    pub fn segment(&self, index: usize, matrix: Mat4) -> SplineSegment {
        self.segment64(index, matrix.as_dmat4())
    }

    fn segment64(&self, index: usize, matrix: glam::DMat4) -> SplineSegment {
        self.local_segment(index)
            .map(|point| matrix.transform_point3(point))
    }

    fn local_segment(&self, index: usize) -> SplineSegment {
        let count = self.points.len();
        let next = (index + 1) % count;
        let position = |index: usize| dvec3(self.points[index].position);
        let (start, end) = (position(index), position(next));
        match self.kind {
            SplineKind::Linear => {
                let third = (end - start) / 3.0;
                [start, start + third, end - third, end]
            }
            SplineKind::Bezier => [
                start,
                start + dvec3(self.points[index].out_tangent),
                end + dvec3(self.points[next].in_tangent),
                end,
            ],
            SplineKind::CatmullRom => {
                let closed = self.is_closed();
                let before = (closed || index > 0).then(|| position((index + count - 1) % count));
                let after = (closed || next + 1 < count).then(|| position((next + 1) % count));
                catmull_rom_segment(before, start, end, after)
            }
        }
    }

    /// Длина кривой в мировых метрах; `None` для сплайна без точек.
    pub fn length(&self, matrix: Mat4) -> Result<Option<f32>, SplineError> {
        if self.points.is_empty() {
            return Ok(None);
        }
        let total = (0..self.segment_count())
            .map(|index| segment_length(&self.segment(index, matrix)))
            .sum::<f64>();
        finite(total).map(Some)
    }

    /// Точка по параметру: `0..1` делится поровну между сегментами. Открытая кривая ограничивает
    /// `t`, замкнутая заворачивает. `None` для сплайна без точек.
    pub fn sample(&self, matrix: Mat4, t: f32) -> Result<Option<SplineSample>, SplineError> {
        self.sample64(matrix.as_dmat4(), t)?
            .map(SplineSample64::projected)
            .transpose()
    }

    pub fn sample64(
        &self,
        matrix: glam::DMat4,
        t: f32,
    ) -> Result<Option<SplineSample64>, SplineError> {
        if !t.is_finite() {
            return Err(SplineError::NonFiniteInput);
        }
        let count = self.segment_count();
        if count == 0 {
            return self.single_point(matrix);
        }
        let t = if self.is_closed() {
            f64::from(t).rem_euclid(1.0)
        } else {
            f64::from(t).clamp(0.0, 1.0)
        };
        let scaled = t * count as f64;
        let index = (scaled as usize).min(count - 1);
        let u = scaled - index as f64;
        let before = (0..index)
            .map(|index| segment_length(&self.segment64(index, matrix)))
            .sum::<f64>();
        let distance = before + partial_length(&self.segment64(index, matrix), u);
        self.sample_at(matrix, index, u, distance).map(Some)
    }

    /// Точка на расстоянии от начала кривой в мировых метрах. Открытая кривая ограничивает
    /// расстояние, замкнутая заворачивает. `None` для сплайна без точек.
    pub fn sample_distance(
        &self,
        matrix: Mat4,
        distance: f32,
    ) -> Result<Option<SplineSample>, SplineError> {
        self.sample_distance64(matrix.as_dmat4(), distance)?
            .map(SplineSample64::projected)
            .transpose()
    }

    pub fn sample_distance64(
        &self,
        matrix: glam::DMat4,
        distance: f32,
    ) -> Result<Option<SplineSample64>, SplineError> {
        if !distance.is_finite() {
            return Err(SplineError::NonFiniteInput);
        }
        let count = self.segment_count();
        if count == 0 {
            return self.single_point(matrix);
        }
        let lengths = (0..count)
            .map(|index| segment_length(&self.segment64(index, matrix)))
            .collect::<Vec<_>>();
        let total = lengths.iter().sum::<f64>();
        finite(total)?;
        let target = if total <= 0.0 {
            0.0
        } else if self.is_closed() {
            f64::from(distance).rem_euclid(total)
        } else {
            f64::from(distance).clamp(0.0, total)
        };
        let mut before = 0.0;
        let mut index = 0;
        while index + 1 < count && before + lengths[index] < target {
            before += lengths[index];
            index += 1;
        }
        let u = parameter_at_length(&self.segment64(index, matrix), target - before);
        self.sample_at(matrix, index, u, target).map(Some)
    }

    /// Сечения кривой от начала до конца с шагом около `step` метров за один проход. Сечений не
    /// больше `max`: при нехватке шаг увеличивается. Замкнутая кривая заканчивается копией первой
    /// точки. Пустой список, если сегментов нет.
    pub fn tessellate(
        &self,
        matrix: Mat4,
        step: f32,
        max: usize,
    ) -> Result<Vec<SplineSection>, SplineError> {
        let count = self.segment_count();
        let segments = (0..count)
            .map(|index| {
                let segment = self.segment(index, matrix);
                (segment, segment_length(&segment))
            })
            .collect::<Vec<_>>();
        let total = segments.iter().map(|(_, length)| length).sum::<f64>();
        finite(total)?;
        let Some((first, _)) = segments.first() else {
            return Ok(Vec::new());
        };
        // Округление числа частей вверх добавляет не больше одной части на сегмент.
        let budget = max.saturating_sub(count + 1).max(1) as f64;
        let step = f64::from(step).max(total / budget);
        let mut sections = Vec::with_capacity((total / step) as usize + count + 1);
        sections.push(SplineSection {
            position: finite_vector(first[0])?,
            distance: 0.0,
        });
        let width = 1.0 / LENGTH_INTERVALS as f64;
        let mut before = 0.0;
        for (segment, length) in &segments {
            let parts = ((length / step).ceil() as usize).max(1);
            let (mut interval, mut passed) = (0, 0.0);
            let mut current = interval_length(segment, 0.0, width);
            for part in 1..parts {
                let target = length * part as f64 / parts as f64;
                while interval + 1 < LENGTH_INTERVALS && passed + current < target {
                    passed += current;
                    interval += 1;
                    let from = interval as f64 * width;
                    current = interval_length(segment, from, from + width);
                }
                let from = interval as f64 * width;
                let share = if current > 0.0 {
                    ((target - passed) / current).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let u = from + width * share;
                sections.push(SplineSection {
                    position: finite_vector(segment_point(segment, u))?,
                    distance: before + passed + interval_length(segment, from, u),
                });
            }
            before += length;
            sections.push(SplineSection {
                position: finite_vector(segment[3])?,
                distance: before,
            });
        }
        Ok(sections)
    }

    fn single_point(&self, matrix: glam::DMat4) -> Result<Option<SplineSample64>, SplineError> {
        self.points
            .first()
            .map(|point| {
                let position = matrix.transform_point3(dvec3(point.position));
                Ok(SplineSample64 {
                    position,
                    tangent: Vec3::ZERO,
                    t: 0.0,
                    distance: 0.0,
                })
            })
            .transpose()
    }

    fn sample_at(
        &self,
        matrix: glam::DMat4,
        index: usize,
        u: f64,
        distance: f64,
    ) -> Result<SplineSample64, SplineError> {
        let count = self.segment_count();
        let segment = self.segment64(index, matrix);
        let tangent = segment_tangent(&segment, u)
            .or_else(|| self.neighbor_tangent(matrix, index))
            .unwrap_or(DVec3::ZERO);
        Ok(SplineSample64 {
            position: segment_point(&segment, u),
            tangent: finite_vector(tangent)?,
            t: ((index as f64 + u) / count as f64) as f32,
            distance: finite(distance)?,
        })
    }

    /// Направление для сегмента, стянутого в точку: начало ближайшего следующего ненулевого
    /// сегмента или конец предыдущего.
    fn neighbor_tangent(&self, matrix: glam::DMat4, index: usize) -> Option<DVec3> {
        let count = self.segment_count();
        let closed = self.is_closed();
        (1..count).find_map(|offset| {
            let next = (closed || index + offset < count).then(|| (index + offset) % count);
            let previous = (closed || index >= offset).then(|| (index + count - offset) % count);
            next.and_then(|next| segment_tangent(&self.segment64(next, matrix), 0.0))
                .or_else(|| {
                    previous.and_then(|index| segment_tangent(&self.segment64(index, matrix), 1.0))
                })
        })
    }

    /// Меняет вид кривой. При первом переходе на Bézier пустые ручки заполняются по текущей форме,
    /// поэтому кривая не прыгает.
    pub fn convert_kind(&mut self, kind: SplineKind) {
        if kind == SplineKind::Bezier
            && self.kind != SplineKind::Bezier
            && !self.points.iter().any(SplinePoint::has_tangents)
        {
            let count = self.points.len();
            let segments = (0..self.segment_count())
                .map(|index| self.local_segment(index))
                .collect::<Vec<_>>();
            for (index, segment) in segments.into_iter().enumerate() {
                self.points[index].out_tangent = array(segment[1] - segment[0]);
                self.points[(index + 1) % count].in_tangent = array(segment[2] - segment[3]);
            }
        }
        self.kind = kind;
    }

    /// Вставляет точку внутрь сегмента и возвращает её индекс. Для Bézier соседние ручки
    /// укорачиваются так, что форма кривой не меняется.
    pub fn split_segment(&mut self, index: usize, u: f64) -> usize {
        let [a, b, c, d] = self.local_segment(index);
        let (ab, bc, cd) = (a.lerp(b, u), b.lerp(c, u), c.lerp(d, u));
        let (left, right) = (ab.lerp(bc, u), bc.lerp(cd, u));
        let middle = left.lerp(right, u);
        let mut point = SplinePoint::new(array(middle));
        if self.kind == SplineKind::Bezier {
            let next = (index + 1) % self.points.len();
            point.in_tangent = array(left - middle);
            point.out_tangent = array(right - middle);
            self.points[index].out_tangent = array(ab - a);
            self.points[next].in_tangent = array(cd - d);
        }
        self.points.insert(index + 1, point);
        index + 1
    }
}

/// Сегмент centripetal Catmull-Rom между `start` и `end`; `before` и `after` — соседние точки.
pub fn catmull_rom_segment(
    before: Option<DVec3>,
    start: DVec3,
    end: DVec3,
    after: Option<DVec3>,
) -> SplineSegment {
    [
        start,
        start + catmull_rom_handle(before, start, end),
        end + catmull_rom_handle(after, end, start),
        end,
    ]
}

/// Ручка Bézier у точки `point` в сторону `toward`. Без соседа с другой стороны, в том числе при
/// совпадении с ним, сосед достраивается отражением.
fn catmull_rom_handle(neighbor: Option<DVec3>, point: DVec3, toward: DVec3) -> DVec3 {
    let forward = toward - point;
    let backward = match neighbor {
        Some(neighbor) if neighbor != point => point - neighbor,
        _ => forward,
    };
    // При α = 0.5 узловые интервалы равны корням из длин хорд.
    let (forward_length, backward_length) = (forward.length(), backward.length());
    if forward_length == 0.0 {
        return DVec3::ZERO;
    }
    let (near, far) = (backward_length.sqrt(), forward_length.sqrt());
    (forward * backward_length + backward * forward_length) / (3.0 * near * (near + far))
}

/// Точка сегмента при `u` в `0..=1`.
pub fn segment_point(segment: &SplineSegment, u: f64) -> DVec3 {
    let [a, b, c, d] = *segment;
    let v = 1.0 - u;
    a * (v * v * v) + b * (3.0 * v * v * u) + c * (3.0 * v * u * u) + d * (u * u * u)
}

fn segment_derivative(segment: &SplineSegment, u: f64) -> DVec3 {
    let [a, b, c, d] = *segment;
    let v = 1.0 - u;
    ((b - a) * (v * v) + (c - b) * (2.0 * v * u) + (d - c) * (u * u)) * 3.0
}

/// Единичное направление сегмента. Там, где первая производная обращается в ноль, направление дают
/// старшие производные: в начале это путь к ближайшей отличной контрольной точке, в конце — путь
/// от неё. `None`, если сегмент стянут в точку.
fn segment_tangent(segment: &SplineSegment, u: f64) -> Option<DVec3> {
    let [a, b, c, d] = *segment;
    let size = [b, c, d]
        .into_iter()
        .map(|point| (point - a).length())
        .fold(0.0, f64::max);
    if size <= 0.0 || !size.is_finite() {
        return None;
    }
    let second = (c - b * 2.0 + a) * (1.0 - u) + (d - c * 2.0 + b) * u;
    let third = d - c * 3.0 + b * 3.0 - a;
    // Поиск по расстоянию может остановиться чуть раньше конца сегмента.
    let side = if u < 1.0 - 1.0e-4 { 1.0 } else { -1.0 };
    [segment_derivative(segment, u), second * side, third]
        .into_iter()
        .find(|direction| direction.length() > size * ZERO_DERIVATIVE)
        .map(DVec3::normalize)
}

/// Длина куска сегмента между `from` и `to` одной квадратурой.
fn interval_length(segment: &SplineSegment, from: f64, to: f64) -> f64 {
    let half = (to - from) * 0.5;
    let middle = (from + to) * 0.5;
    GAUSS
        .iter()
        .map(|(node, weight)| segment_derivative(segment, middle + half * node).length() * weight)
        .sum::<f64>()
        * half
}

fn segment_length(segment: &SplineSegment) -> f64 {
    partial_length(segment, 1.0)
}

/// Длина сегмента от начала до `u`.
fn partial_length(segment: &SplineSegment, u: f64) -> f64 {
    let step = 1.0 / LENGTH_INTERVALS as f64;
    (0..LENGTH_INTERVALS)
        .map(|index| index as f64 * step)
        .take_while(|&from| from < u)
        .map(|from| interval_length(segment, from, (from + step).min(u)))
        .sum()
}

/// Параметр сегмента, до которого его длина равна `target`.
fn parameter_at_length(segment: &SplineSegment, target: f64) -> f64 {
    let step = 1.0 / LENGTH_INTERVALS as f64;
    let mut before = 0.0;
    for index in 0..LENGTH_INTERVALS {
        let from = index as f64 * step;
        let length = interval_length(segment, from, from + step);
        if before + length < target {
            before += length;
            continue;
        }
        if length <= 0.0 {
            return from;
        }
        // Ньютон с откатом к делению пополам: рядом с нулевой скоростью шаг может выйти за границы.
        let wanted = target - before;
        let (mut low, mut high) = (from, from + step);
        let mut u = from + step * wanted / length;
        for _ in 0..48 {
            let error = interval_length(segment, from, u) - wanted;
            if error.abs() <= length * 1.0e-12 {
                break;
            }
            if error > 0.0 {
                high = u;
            } else {
                low = u;
            }
            let next = u - error / segment_derivative(segment, u).length();
            u = if next > low && next < high {
                next
            } else {
                (low + high) * 0.5
            };
        }
        return u;
    }
    1.0
}

fn dvec3(value: [f32; 3]) -> DVec3 {
    Vec3::from_array(value).as_dvec3()
}

fn array(value: DVec3) -> [f32; 3] {
    value.as_vec3().to_array()
}

fn finite(value: f64) -> Result<f32, SplineError> {
    let value = value as f32;
    value
        .is_finite()
        .then_some(value)
        .ok_or(SplineError::NonFiniteResult)
}

fn finite_vector(value: DVec3) -> Result<Vec3, SplineError> {
    let value = value.as_vec3();
    value
        .is_finite()
        .then_some(value)
        .ok_or(SplineError::NonFiniteResult)
}

#[cfg(test)]
mod tests;
