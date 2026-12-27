//! Локальные позиции сцен и префабов: привычные `f32` и точные координаты по секторам.
//!
//! [`ScenePosition`] — единственный источник позиции в [`crate::SceneTransform`],
//! [`crate::TransformOverride`] и [`crate::WorldObject`]. В файле она записывается полем
//! `position`, если три числа `f32` восстанавливают её без потерь, иначе полем `position_parts`.

use crate::document::SceneObject;
use crate::world::{
    LocalTransform, SceneWarning, calculate_exact_caches, calculate_world_matrices,
};
use engine_core::position::WorldPosition;
use glam::{DMat3, DVec3, EulerRot, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Позиция в системе родителя, для корня — в мире.
///
/// Представление единственное: значение, которое `f32` передаёт точно по всем осям, всегда
/// хранится как `f32`. Поэтому сравнение строгое, без допуска. Нечисловые и слишком далёкие для
/// [`WorldPosition`] значения `f32` хранятся без изменений, но точной позиции не имеют.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScenePosition(Repr);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Repr {
    Single([f32; 3]),
    Exact(WorldPosition),
}

impl Default for ScenePosition {
    fn default() -> Self {
        Self::ZERO
    }
}

impl From<[f32; 3]> for ScenePosition {
    fn from(value: [f32; 3]) -> Self {
        Self(Repr::Single(value))
    }
}

impl From<Vec3> for ScenePosition {
    fn from(value: Vec3) -> Self {
        value.to_array().into()
    }
}

impl From<WorldPosition> for ScenePosition {
    fn from(value: WorldPosition) -> Self {
        let single = project(value);
        if WorldPosition::from_meters(single.map(f64::from)) == Some(value) {
            Self(Repr::Single(single))
        } else {
            Self(Repr::Exact(value))
        }
    }
}

/// Строгое сравнение: точная позиция не равна своему округлению до `f32`.
impl PartialEq<[f32; 3]> for ScenePosition {
    fn eq(&self, other: &[f32; 3]) -> bool {
        *self == Self::from(*other)
    }
}

impl ScenePosition {
    pub const ZERO: Self = Self(Repr::Single([0.0; 3]));

    /// Привычное представление `f32`; точная позиция округляется.
    pub fn to_array(self) -> [f32; 3] {
        match self.0 {
            Repr::Single(value) => value,
            Repr::Exact(value) => project(value),
        }
    }

    /// Точная позиция; `None` для нечислового значения и значения вне диапазона
    /// [`WorldPosition`].
    pub fn exact(self) -> Option<WorldPosition> {
        match self.0 {
            Repr::Single(value) => WorldPosition::from_meters(value.map(f64::from)),
            Repr::Exact(value) => Some(value),
        }
    }

    /// Метры по осям. `f64` передаёт сантиметры на любом допустимом расстоянии.
    pub fn to_meters(self) -> [f64; 3] {
        match self.0 {
            Repr::Single(value) => value.map(f64::from),
            Repr::Exact(value) => value.to_meters(),
        }
    }

    /// `f32` не передаёт позицию без потерь, в файле ей нужно поле `position_parts`.
    pub fn needs_parts(self) -> bool {
        matches!(self.0, Repr::Exact(_))
    }

    pub fn is_finite(self) -> bool {
        self.to_array().iter().all(|value| value.is_finite())
    }

    /// Запись прежнего API: оси, у которых `next` побитово совпадает с текущим представлением
    /// `f32`, сохраняют точное значение, остальные заменяются.
    #[must_use]
    pub fn merged(self, next: [f32; 3]) -> Self {
        let Repr::Exact(current) = self.0 else {
            return next.into();
        };
        merge_axes(current, project(current), next).map_or_else(|| next.into(), Self::from)
    }

    /// Явно задаёт одну ось в метрах, остальные не меняет. `None`, если значение не
    /// представимо; исходная позиция при этом остаётся у вызывающего.
    pub fn with_axis_meters(self, axis: usize, meters: f64) -> Option<Self> {
        let part = axis_parts(meters)?;
        if let Some(current) = self.exact() {
            let (mut sector, mut offset) = current.parts();
            (sector[axis], offset[axis]) = part;
            return WorldPosition::from_parts(sector, offset).map(Self::from);
        }
        // Другая ось может оставаться вне диапазона точных координат, тогда вся позиция — f32.
        let mut value = self.to_array();
        value[axis] = meters as f32;
        let next = Self::from(value);
        (next.exact().is_some() || f64::from(value[axis]) == meters).then_some(next)
    }
}

/// Заменяет оси `current`, у которых `next` побитово отличается от показанного значения `shown`.
/// `None`, если новое значение оси не представимо в [`WorldPosition`].
pub(crate) fn merge_axes(
    current: WorldPosition,
    shown: [f32; 3],
    next: [f32; 3],
) -> Option<WorldPosition> {
    let (mut sector, mut offset) = current.parts();
    for axis in 0..3 {
        if next[axis].to_bits() != shown[axis].to_bits() {
            (sector[axis], offset[axis]) = axis_parts(f64::from(next[axis]))?;
        }
    }
    WorldPosition::from_parts(sector, offset)
}

/// Канонические части одной оси.
fn axis_parts(meters: f64) -> Option<(i32, f32)> {
    let (sector, offset) = WorldPosition::from_meters([meters, 0.0, 0.0])?.parts();
    Some((sector[0], offset[0]))
}

fn project(value: WorldPosition) -> [f32; 3] {
    value.to_meters().map(|meters| meters as f32)
}

/// Канонические части точной позиции в файле.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PositionParts {
    sector: [i32; 3],
    offset: [f32; 3],
}

/// Позиция из двух взаимно исключающих полей; `None`, если не задано ни одно.
pub(crate) fn position_from_fields(
    position: Option<[f32; 3]>,
    parts: Option<PositionParts>,
) -> Result<Option<ScenePosition>, String> {
    match (position, parts) {
        (Some(_), Some(_)) => {
            Err("position и position_parts взаимно исключают друг друга".to_owned())
        }
        (Some(position), None) => Ok(Some(position.into())),
        (None, Some(parts)) => WorldPosition::from_parts(parts.sector, parts.offset)
            .map(|value| Some(value.into()))
            .ok_or_else(|| {
                format!(
                    "position_parts.offset должен содержать конечные числа в [-512, 512), получено {:?}",
                    parts.offset
                )
            }),
        (None, None) => Ok(None),
    }
}

/// Поля файла для позиции: заполнено ровно одно.
pub(crate) fn position_to_fields(
    position: ScenePosition,
) -> (Option<[f32; 3]>, Option<PositionParts>) {
    match position.0 {
        Repr::Single(value) => (Some(value), None),
        Repr::Exact(value) => {
            let (sector, offset) = value.parts();
            (None, Some(PositionParts { sector, offset }))
        }
    }
}

/// Расхождение точной мировой позиции с матрицей `f32`, о котором предупреждает
/// [`crate::SceneDocument::precision_warning`]. На выбор поля файла и округление не влияет.
pub const PRECISION_TOLERANCE_M: f64 = 1e-4;

/// Предупреждение о позициях, которые подсистемы `f32` передают с потерей. `objects` — раскрытый
/// и проверенный документ; возвращается не больше одного предупреждения на источник.
pub(crate) fn precision_warning(source: &str, objects: &[SceneObject]) -> Option<SceneWarning> {
    let warning = |object: &SceneObject, reason: &str| SceneWarning {
        source: source.to_owned(),
        object_id: object.id.clone(),
        message: format!(
            "{reason}. Физика, скрипты и сеть работают с координатами f32: столкновения и \
             перемещения из скриптов могут сместиться, а объекты сети — рассинхронизироваться"
        ),
    };
    let precise = objects
        .iter()
        .filter(|object| object.transform.position.needs_parts());
    let count = precise.clone().count();
    if let Some(object) = precise.clone().next() {
        return Some(warning(
            object,
            &format!("используются точные позиции position_parts, объектов: {count}"),
        ));
    }
    let indices = objects
        .iter()
        .enumerate()
        .map(|(index, object)| (object.id.as_str(), index))
        .collect::<HashMap<_, _>>();
    let parents = objects
        .iter()
        .map(|object| indices.get(object.parent.as_deref()?).copied())
        .collect::<Vec<_>>();
    let ids = objects
        .iter()
        .map(|object| object.id.as_str())
        .collect::<Vec<_>>();
    let transforms = objects
        .iter()
        .map(|object| LocalTransform::from(object.transform))
        .collect::<Vec<_>>();
    let (matrices, order) = calculate_world_matrices(&transforms, &parents, &ids, source).ok()?;
    let positions = objects.iter().map(|object| object.transform.position);
    let caches =
        calculate_exact_caches(transforms.iter().copied().zip(positions), &parents, &order);
    let diverged = |index: usize| match caches[index].position() {
        Some(exact) => exact
            .to_meters()
            .into_iter()
            .zip(matrices[index].w_axis.truncate().to_array())
            .any(|(exact, single)| (exact - f64::from(single)).abs() > PRECISION_TOLERANCE_M),
        None => true,
    };
    objects
        .iter()
        .enumerate()
        .find(|&(index, _)| diverged(index))
        .map(|(_, object)| {
            warning(
                object,
                "мировая позиция в f32 расходится с точной больше чем на 0,1 мм",
            )
        })
}

/// Точное положение и линейный базис объекта в мире. Смещение от позиции корня копится в `f64`,
/// поэтому к `f32` позиция округляется один раз при чтении, а не на каждом уровне иерархии.
/// С мировыми матрицами `f32` расчёт не связан.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExactFrame {
    anchor: Option<WorldPosition>,
    delta: DVec3,
    pub(crate) basis: DMat3,
}

impl ExactFrame {
    /// Положение объекта с локальной позицией `position` и базисом `basis` под `parent`.
    pub(crate) fn new(parent: Option<&Self>, position: ScenePosition, basis: DMat3) -> Self {
        match parent {
            Some(parent) => Self {
                anchor: parent.anchor,
                delta: parent.delta + parent.basis * DVec3::from_array(position.to_meters()),
                basis: parent.basis * basis,
            },
            None => Self {
                anchor: position.exact(),
                delta: DVec3::ZERO,
                basis,
            },
        }
    }

    /// Мировая позиция; `None`, если она не вычислима или выходит за пределы мира.
    pub(crate) fn position(&self) -> Option<WorldPosition> {
        self.anchor?.translated(self.delta.to_array())
    }

    /// Точка мира без линейного базиса.
    pub(crate) fn at(position: WorldPosition) -> Self {
        Self {
            anchor: Some(position),
            delta: DVec3::ZERO,
            basis: DMat3::IDENTITY,
        }
    }

    /// Начало мировых координат: система объекта без родителя.
    pub(crate) fn origin() -> Self {
        Self::at(WorldPosition::from_parts([0; 3], [0.0; 3]).expect("начало координат"))
    }

    /// Вектор `self − origin` в метрах; `None`, если одна из позиций неизвестна.
    pub(crate) fn relative_to(&self, origin: &Self) -> Option<DVec3> {
        let anchors = DVec3::from_array(self.anchor?.relative_to(origin.anchor?));
        Some(anchors + (self.delta - origin.delta))
    }

    /// Локальная позиция точки `target` в системе `parent`, без родителя — в мире.
    pub(crate) fn local_position(&self, parent: Option<&Self>) -> Option<WorldPosition> {
        let Some(parent) = parent else {
            return self.position();
        };
        let local = parent.basis.inverse() * self.relative_to(parent)?;
        WorldPosition::from_meters(local.to_array())
    }
}

/// Кэш [`ExactFrame`] одного объекта мира. Базис нужен только детям и считается при первом
/// обращении из снимка поворота и масштаба, поэтому корни и листья обходятся без него.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExactCache {
    anchor: ScenePosition,
    delta: DVec3,
    rotation_deg: Vec3,
    scale: Vec3,
    parent_basis: DMat3,
    basis: DMat3,
    /// `basis` посчитан из снимка поворота, масштаба и базиса родителя.
    basis_ready: bool,
    /// Последнее обновление могло изменить базис: базисы детей устарели.
    basis_changed: bool,
}

impl ExactCache {
    /// Объект, который ещё не обновлялся: позиции нет.
    pub(crate) const UNKNOWN: Self = Self {
        anchor: ScenePosition(Repr::Single([f32::NAN; 3])),
        delta: DVec3::ZERO,
        rotation_deg: Vec3::ZERO,
        scale: Vec3::ONE,
        parent_basis: DMat3::IDENTITY,
        basis: DMat3::IDENTITY,
        basis_ready: false,
        basis_changed: true,
    };

    /// Мировая позиция; `None`, если она не вычислима или выходит за пределы мира.
    pub(crate) fn position(&self) -> Option<WorldPosition> {
        self.anchor.exact()?.translated(self.delta.to_array())
    }

    /// Забывает базис после смены родителя.
    pub(crate) fn forget_basis(&mut self) {
        self.basis_ready = false;
    }

    /// Обновляет объект `index`; его родитель уже обновлён.
    pub(crate) fn update(
        caches: &mut [Self],
        index: usize,
        parent: Option<usize>,
        position: ScenePosition,
        rotation_deg: Vec3,
        scale: Vec3,
    ) {
        let mut parent_changed = false;
        let (anchor, delta, parent_basis) = match parent {
            Some(parent) => {
                let parent = &mut caches[parent];
                if !parent.basis_ready {
                    parent.basis =
                        parent.parent_basis * local_basis(parent.rotation_deg, parent.scale);
                    parent.basis_ready = true;
                }
                parent_changed = parent.basis_changed;
                let local = DVec3::from_array(position.to_meters());
                (
                    parent.anchor,
                    parent.delta + parent.basis * local,
                    parent.basis,
                )
            }
            None => (position, DVec3::ZERO, DMat3::IDENTITY),
        };
        let cache = &mut caches[index];
        let kept = cache.basis_ready
            && !parent_changed
            && cache.rotation_deg == rotation_deg
            && cache.scale == scale;
        cache.anchor = anchor;
        cache.delta = delta;
        cache.basis_changed = !kept;
        if !kept {
            cache.parent_basis = parent_basis;
            cache.rotation_deg = rotation_deg;
            cache.scale = scale;
            cache.basis_ready = false;
        }
    }
}

/// Локальный базис `R · S` с порядком Эйлера YXZ, посчитанный в `f64` из углов и масштаба.
pub(crate) fn local_basis(rotation_deg: Vec3, scale: Vec3) -> DMat3 {
    let scale = DMat3::from_diagonal(scale.as_dvec3());
    if rotation_deg == Vec3::ZERO {
        return scale;
    }
    let radians = rotation_deg.as_dvec3() * (std::f64::consts::PI / 180.0);
    DMat3::from_euler(EulerRot::YXZ, radians.y, radians.x, radians.z) * scale
}

#[cfg(test)]
mod tests;
