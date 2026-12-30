//! Мировые позиции и границы физики: сектор и смещение `f64`, без округления между шагами.

use std::ops::{Add, AddAssign, Sub, SubAssign};

use engine_scene::WorldPosition;
use glam::{DVec3, Quat, Vec3};

use crate::{Aabb, GeometryError, Pose};

const SECTOR: f64 = 1024.0;

/// Накопленная мировая позиция тела. Сектора совпадают с [`WorldPosition`], смещение хранится в
/// `f64`, поэтому малые шаги не теряются на любом удалении. Позиция вне мира остаётся вычислимой,
/// но [`Self::to_world`] возвращает для неё `None`.
///
/// ```
/// use engine_physics::ExactPosition;
/// use glam::{DVec3, Vec3};
///
/// let far = ExactPosition::from_meters(DVec3::new(1.0e7, 0.0, -1.0e7));
/// let near = far + Vec3::new(0.01, 0.0, 0.0);
/// assert!((near.relative_to(far).x - 0.01).abs() < 1.0e-6);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExactPosition {
    sector: [i64; 3],
    offset: DVec3,
}

impl ExactPosition {
    pub const ZERO: Self = Self {
        sector: [0; 3],
        offset: DVec3::ZERO,
    };

    // Для сетевого дайджеста сохраняем точное смещение даже в далёком секторе.
    pub(crate) fn append_bytes(self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(&self.digest_bytes());
    }

    pub(crate) fn digest_bytes(self) -> [u8; 48] {
        let mut bytes = [0; 48];
        let words = self
            .sector
            .map(i64::to_le_bytes)
            .into_iter()
            .chain(self.offset.to_array().map(|v| (v + 0.).to_le_bytes()));
        for (dst, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            dst.copy_from_slice(&word);
        }
        bytes
    }

    pub fn from_meters(meters: DVec3) -> Self {
        Self::ZERO.translated(meters)
    }

    pub fn is_finite(self) -> bool {
        self.offset.is_finite()
    }

    /// Метры `f64`. Для разности близких точек служит [`Self::relative_to`].
    pub fn to_meters(self) -> DVec3 {
        self.relative_to(Self::ZERO)
    }

    /// Привычные метры `f32`; далеко от начала мира округляются.
    pub fn to_vec3(self) -> Vec3 {
        self.to_meters().as_vec3()
    }

    /// Представление сцены; `None`, если точка вне мира или не конечна.
    pub fn to_world(self) -> Option<WorldPosition> {
        let mut sector = [0; 3];
        for (sector, value) in sector.iter_mut().zip(self.sector) {
            *sector = i32::try_from(value).ok()?;
        }
        WorldPosition::from_parts(sector, [0.0; 3])?.translated(self.offset.to_array())
    }

    #[must_use]
    pub fn translated(self, delta: DVec3) -> Self {
        let offset = self.offset + delta;
        let whole = (offset / SECTOR + 0.5).floor();
        Self {
            sector: std::array::from_fn(|axis| {
                self.sector[axis].saturating_add(whole[axis] as i64)
            }),
            offset: offset - whole * SECTOR,
        }
    }

    /// Вектор `self − origin` в метрах.
    pub fn relative_to(self, origin: Self) -> DVec3 {
        let sectors: [f64; 3] = std::array::from_fn(|axis| {
            self.sector[axis].saturating_sub(origin.sector[axis]) as f64
        });
        DVec3::from_array(sectors) * SECTOR + (self.offset - origin.offset)
    }

    /// Координаты `f32` относительно близкой опоры.
    pub fn local(self, origin: Self) -> Vec3 {
        self.relative_to(origin).as_vec3()
    }

    /// Точка на отрезке до `end`.
    #[must_use]
    pub fn lerp(self, end: Self, fraction: f32) -> Self {
        self.translated(end.relative_to(self) * f64::from(fraction))
    }
}

impl From<WorldPosition> for ExactPosition {
    fn from(value: WorldPosition) -> Self {
        let (sector, offset) = value.parts();
        Self {
            sector: sector.map(i64::from),
            offset: DVec3::from_array(offset.map(f64::from)),
        }
        .translated(DVec3::ZERO)
    }
}

impl From<Vec3> for ExactPosition {
    fn from(value: Vec3) -> Self {
        Self::from_meters(value.as_dvec3())
    }
}

impl Add<Vec3> for ExactPosition {
    type Output = Self;

    fn add(self, delta: Vec3) -> Self {
        self.translated(delta.as_dvec3())
    }
}

impl Sub<Vec3> for ExactPosition {
    type Output = Self;

    fn sub(self, delta: Vec3) -> Self {
        self.translated(-delta.as_dvec3())
    }
}

impl AddAssign<Vec3> for ExactPosition {
    fn add_assign(&mut self, delta: Vec3) {
        *self = *self + delta;
    }
}

impl SubAssign<Vec3> for ExactPosition {
    fn sub_assign(&mut self, delta: Vec3) {
        *self = *self - delta;
    }
}

/// Мировая поза тела. [`Pose`] остаётся позой `f32` относительно близкой опоры.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactPose {
    pub position: ExactPosition,
    pub rotation: Quat,
}

impl ExactPose {
    pub const IDENTITY: Self = Self {
        position: ExactPosition::ZERO,
        rotation: Quat::IDENTITY,
    };

    /// Нормирует поворот. Отказывает, если точка вне мира или поворот вырожден.
    pub fn new(position: impl Into<ExactPosition>, rotation: Quat) -> Result<Self, GeometryError> {
        let position = position.into();
        let rotation = Pose::new(Vec3::ZERO, rotation)?.rotation;
        if position.to_world().is_none() {
            return Err(GeometryError::OutsideWorld);
        }
        Ok(Self { position, rotation })
    }

    /// Поза относительно близкой опоры.
    pub fn local(self, origin: ExactPosition) -> Pose {
        Pose {
            position: self.position.local(origin),
            rotation: self.rotation,
        }
    }

    /// Поза в метрах `f32` от начала мира; далеко округляется.
    pub fn to_pose(self) -> Pose {
        self.local(ExactPosition::ZERO)
    }

    /// Точка тела в мире.
    pub fn point(self, local: Vec3) -> ExactPosition {
        self.position + self.rotation * local
    }

    /// Поза, сдвинутая на `local` в собственных осях.
    #[must_use]
    pub fn offset(self, local: Vec3) -> Self {
        Self {
            position: self.point(local),
            ..self
        }
    }
}

impl From<Pose> for ExactPose {
    fn from(pose: Pose) -> Self {
        Self {
            position: pose.position.into(),
            rotation: pose.rotation,
        }
    }
}

/// AABB в мировых метрах `f64`, округлённый наружу: ложное пересечение отсеет точная проверка.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBounds {
    pub min: DVec3,
    pub max: DVec3,
}

impl WorldBounds {
    /// Границы `bounds`, заданные относительно `origin`.
    pub fn new(origin: ExactPosition, bounds: Aabb) -> Self {
        let origin = origin.to_meters();
        let down = |value: f64| value.next_down().next_down();
        let up = |value: f64| value.next_up().next_up();
        Self {
            min: (origin + bounds.min.as_dvec3()).map(down),
            max: (origin + bounds.max.as_dvec3()).map(up),
        }
    }

    /// Границы относительно близкой опоры.
    pub fn local(self, origin: ExactPosition) -> Result<Aabb, GeometryError> {
        let origin = origin.to_meters();
        Aabb::new((self.min - origin).as_vec3(), (self.max - origin).as_vec3())
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.min.cmple(other.max).all() && self.max.cmpge(other.min).all()
    }

    pub fn center(self) -> DVec3 {
        (self.min + self.max) * 0.5
    }

    /// Границы относительно объекта, перенесённые в мир вместе с его началом.
    #[must_use]
    pub fn translated(self, origin: ExactPosition) -> Self {
        let origin = origin.to_meters();
        Self {
            min: (self.min + origin).map(|value| value.next_down().next_down()),
            max: (self.max + origin).map(|value| value.next_up().next_up()),
        }
    }

    /// Расширяет границы на `amount` метров в каждую сторону.
    #[must_use]
    pub fn expanded(self, amount: f32) -> Self {
        let amount = DVec3::splat(f64::from(amount));
        Self {
            min: self.min - amount,
            max: self.max + amount,
        }
    }

    /// Границы, растянутые вдоль перемещения.
    #[must_use]
    pub fn swept(self, displacement: Vec3) -> Self {
        let displacement = displacement.as_dvec3();
        Self {
            min: self.min + displacement.min(DVec3::ZERO),
            max: self.max + displacement.max(DVec3::ZERO),
        }
    }
}

impl From<Aabb> for WorldBounds {
    fn from(bounds: Aabb) -> Self {
        Self {
            min: bounds.min.as_dvec3(),
            max: bounds.max.as_dvec3(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_steps_survive_sector_borders_and_far_coordinates() {
        for start in [-10_000_000.0, -512.0, 0.0, 511.999, 10_000_000.0] {
            let start = ExactPosition::from_meters(DVec3::splat(start));
            let mut position = start;
            for _ in 0..100_000 {
                position = position.translated(DVec3::splat(1.0e-6));
            }
            let moved = position.relative_to(start);
            assert!(moved.abs_diff_eq(DVec3::splat(0.1), 1.0e-9), "{moved}");
        }
    }

    #[test]
    fn world_edges_round_trip_without_absolute_meters() {
        let last = 512.0_f32.next_down();
        for (sector, offset) in [(i32::MAX, last), (i32::MIN, -512.0)] {
            let world = WorldPosition::from_parts([sector; 3], [offset; 3]).unwrap();
            let exact = ExactPosition::from(world);
            assert_eq!(exact.to_world(), Some(world));
            let outward = Vec3::splat(0.01_f32.copysign(offset));
            assert_eq!((exact + outward).to_world(), None);
            assert!((exact + outward - outward * 2.0).to_world().is_some());
        }
        assert_eq!((ExactPosition::ZERO + Vec3::NAN).to_world(), None);
        assert_eq!((ExactPosition::ZERO + Vec3::INFINITY).to_world(), None);
    }

    #[test]
    fn world_bounds_contain_the_local_box_at_the_world_edge() {
        let world = WorldPosition::from_parts([i32::MAX; 3], [500.3; 3]).unwrap();
        let bounds = WorldBounds::new(world.into(), Aabb::new(-Vec3::ONE, Vec3::ONE).unwrap());
        assert!(bounds.max.x - bounds.min.x >= 2.0);
        assert!(bounds.max.x - bounds.min.x < 2.01);
    }
}
