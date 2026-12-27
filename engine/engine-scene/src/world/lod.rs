//! Выбор уровней LOD: метрика с учётом масштаба объекта и угла обзора, гистерезис между кадрами.

use super::{ObjectHandle, World};
use crate::document::LodMode;
use crate::view::ViewEye;
use engine_core::position::ViewOrigin;
use glam::{Mat4, Vec3};
use std::collections::HashMap;

/// Угол обзора, для которого заданы пороги `lod_group`: значение по умолчанию камеры (45°).
pub const LOD_REFERENCE_FOV: f32 = std::f32::consts::FRAC_PI_4;

/// Ограничивающая сфера модели уровня 0 в её локальных координатах.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodSphere {
    pub center: Vec3,
    pub radius: f32,
}

impl LodSphere {
    /// Сфера, описанная вокруг bounding box модели.
    pub fn from_bounds(min: [f32; 3], max: [f32; 3]) -> Self {
        let (min, max) = (Vec3::from_array(min), Vec3::from_array(max));
        Self {
            center: (min + max) * 0.5,
            radius: min.distance(max) * 0.5,
        }
    }
}

/// Тангенс половины угла обзора; некорректный угол заменяется на [`LOD_REFERENCE_FOV`].
fn half_fov_tan(fov_narrow: f32) -> f32 {
    let valid = fov_narrow.is_finite() && fov_narrow > 0.0 && fov_narrow < std::f32::consts::PI;
    (0.5 * if valid { fov_narrow } else { LOD_REFERENCE_FOV }).tan()
}

impl World {
    /// Матрица объекта в координатах вида и его наибольший мировой масштаб.
    fn lod_placement(&self, handle: ObjectHandle, origin: ViewOrigin) -> Option<(Mat4, f32)> {
        let matrix = self.view_matrix(handle, origin)?;
        let scale = matrix
            .x_axis
            .truncate()
            .length()
            .max(matrix.y_axis.truncate().length())
            .max(matrix.z_axis.truncate().length());
        Some((matrix, scale))
    }

    /// Метрика LOD объекта: расстояние от `eye` до мировой позиции объекта, приведённое к объекту
    /// масштаба 1 и углу обзора [`LOD_REFERENCE_FOV`]. Метрика пропорциональна величине, обратной
    /// размеру объекта на экране: вдвое большой объект или вдвое меньший тангенс половины угла
    /// обзора дают вдвое меньшую метрику. Некорректный `fov_narrow` не учитывается.
    /// `None` и для объекта, который точный вид пропускает.
    pub fn lod_distance(
        &self,
        handle: ObjectHandle,
        eye: impl Into<ViewEye>,
        fov_narrow: f32,
    ) -> Option<f32> {
        let eye = eye.into();
        let (matrix, scale) = self.lod_placement(handle, eye.origin)?;
        let distance = eye.position.distance(matrix.w_axis.truncate());
        let distance = if scale > 0.0 && scale.is_finite() {
            distance / scale
        } else {
            f32::INFINITY
        };
        Some(distance * (half_fov_tan(fov_narrow) / half_fov_tan(LOD_REFERENCE_FOV)))
    }

    /// Экранный размер объекта: доля узкой стороны вида, которую занимает диаметр сферы
    /// `sphere`, `r / (d · tan(fov_narrow / 2))`. Радиус умножается на наибольший мировой масштаб.
    /// Камера внутри сферы даёт бесконечность. Некорректный `fov_narrow` не учитывается.
    pub fn lod_screen_size(
        &self,
        handle: ObjectHandle,
        sphere: LodSphere,
        eye: impl Into<ViewEye>,
        fov_narrow: f32,
    ) -> Option<f32> {
        let eye = eye.into();
        let (matrix, scale) = self.lod_placement(handle, eye.origin)?;
        let radius = sphere.radius * scale;
        let distance = eye
            .position
            .distance(matrix.transform_point3(sphere.center));
        Some(if distance <= radius {
            f32::INFINITY
        } else {
            radius / (distance * half_fov_tan(fov_narrow))
        })
    }

    /// Уровень LOD объекта для вида с учётом выбора прошлого кадра `previous`: 0 —
    /// `mesh_renderer`, `None` — объект отсечён или не жив. Объект без `lod_group` получает
    /// уровень 0. `sphere` — сфера модели уровня 0: пока она неизвестна, режим `screen_size`
    /// выбирает уровень 0; режим `distance` её не использует.
    pub fn select_lod(
        &self,
        handle: ObjectHandle,
        sphere: Option<LodSphere>,
        eye: impl Into<ViewEye>,
        fov_narrow: f32,
        previous: Option<Option<usize>>,
    ) -> Option<usize> {
        let eye = eye.into();
        let Some(group) = &self.object(handle)?.lod_group else {
            return Some(0);
        };
        let metric = match group.mode {
            LodMode::Distance => self.lod_distance(handle, eye, fov_narrow)?,
            LodMode::ScreenSize => match sphere {
                Some(sphere) => self.lod_screen_size(handle, sphere, eye, fov_narrow)?,
                None => return Some(0),
            },
        };
        group.select_level(metric, previous)
    }
}

/// Выбор уровней LOD одного вида (камеры) с гистерезисом: помнит уровень каждого объекта с
/// прошлого кадра. Объект, не выбиравшийся в кадре, забывается в [`LodSelector::finish_frame`].
#[derive(Debug, Default)]
pub struct LodSelector {
    previous: HashMap<ObjectHandle, Option<usize>>,
    current: HashMap<ObjectHandle, Option<usize>>,
}

impl LodSelector {
    /// Уровень объекта для вида по правилам [`World::select_lod`] с историей прошлого кадра.
    pub fn select(
        &mut self,
        world: &World,
        handle: ObjectHandle,
        sphere: Option<LodSphere>,
        eye: impl Into<ViewEye>,
        fov_narrow: f32,
    ) -> Option<usize> {
        if world.object(handle)?.lod_group.is_none() {
            return Some(0);
        }
        let level = world.select_lod(
            handle,
            sphere,
            eye,
            fov_narrow,
            self.previous.get(&handle).copied(),
        );
        self.current.insert(handle, level);
        level
    }

    /// Select a shared-vertex index stream only for objects without a manual group.
    pub fn select_embedded(
        &mut self,
        world: &World,
        handle: ObjectHandle,
        sphere: Option<LodSphere>,
        eye: impl Into<ViewEye>,
        fov: f32,
        thresholds: &[f32],
    ) -> u8 {
        if thresholds.is_empty() || world.object(handle).is_none_or(|o| o.lod_group.is_some()) {
            return 0;
        }
        let Some(size) = sphere.and_then(|s| world.lod_screen_size(handle, s, eye, fov)) else {
            return 0;
        };
        let previous = self.previous_level(handle).flatten().unwrap_or_default();
        let mut level = thresholds.partition_point(|&limit| size < limit);
        if previous > level
            && previous <= thresholds.len()
            && size < thresholds[previous - 1] * (1. + crate::document::LOD_HYSTERESIS)
        {
            level = previous;
        }
        self.current.insert(handle, Some(level));
        level as u8
    }

    /// Last drawn LOD, including whether the object was culled.
    pub fn previous_level(&self, handle: ObjectHandle) -> Option<Option<usize>> {
        self.previous.get(&handle).copied()
    }

    /// Завершает кадр: выборы кадра становятся историей для следующего.
    pub fn finish_frame(&mut self) {
        std::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
    }
}
