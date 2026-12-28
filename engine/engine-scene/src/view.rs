//! Подготовка кадра сцены для вида камеры: координаты отсчитываются от точки рядом с глазом.
//!
//! [`crate::World::build_frame`] один раз за кадр собирает мировые данные вместе с точными
//! размещениями [`WorldPoint`]. Каждый вид получает из них свою копию через
//! [`SceneFrame::into_view`]: мир и состояние симуляции при этом не меняются.

use crate::camera::Camera;
use crate::world::{LocalLightState, SceneFrame};
use engine_core::position::{ViewOrigin, WorldPoint};
use glam::{Mat4, Vec3};

/// Камера с точной мировой позицией и направлением из базиса объекта.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldCamera {
    pub position: WorldPoint,
    /// Единичное направление взгляда.
    pub forward: Vec3,
    /// Прежняя камера в мировых координатах `f32`.
    pub absolute: Camera,
}

impl WorldCamera {
    /// Камера вида без направления, посчитанного через разность больших координат. Поля
    /// `position` и `target` шаблона `lens` заменяются.
    pub fn new(position: WorldPoint, forward: Vec3, lens: Camera) -> Self {
        let absolute = position.to_meters().map(|meters| meters as f32);
        Self {
            position,
            forward,
            absolute: placed(lens, Vec3::from_array(absolute), forward),
        }
    }

    /// Точка отсчёта вида этой камеры: центр её сектора либо прежний абсолютный режим, если
    /// позиция не представима.
    pub fn origin(self) -> ViewOrigin {
        self.position
            .exact()
            .map_or(ViewOrigin::Absolute, ViewOrigin::around)
    }

    /// Камера в координатах вида `origin`; `None`, если точная позиция не представима.
    pub fn in_view(self, origin: ViewOrigin) -> Option<Camera> {
        if origin == ViewOrigin::Absolute {
            return Some(self.absolute);
        }
        let position = Vec3::from_array(self.position.in_view(origin)?);
        Some(placed(self.absolute, position, self.forward))
    }

    /// Точка отсчёта и камера собственного вида.
    pub fn view(self) -> (ViewOrigin, Camera) {
        let origin = self.origin();
        let camera = self.in_view(origin).expect("origin of the camera itself");
        (origin, camera)
    }
}

/// Цель удалена вместе с позицией, чтобы округление суммы не поворачивало взгляд.
fn placed(lens: Camera, position: Vec3, forward: Vec3) -> Camera {
    Camera {
        position,
        target: position + forward * position.length().max(1.0),
        ..lens
    }
}

/// Глаз вида вместе с точкой отсчёта его координат. `Vec3` без точки отсчёта — прежний глаз
/// в мировых координатах `f32`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewEye {
    pub origin: ViewOrigin,
    pub position: Vec3,
}

impl From<Vec3> for ViewEye {
    fn from(position: Vec3) -> Self {
        Self {
            origin: ViewOrigin::Absolute,
            position,
        }
    }
}

/// Матрица с той же линейной частью и позицией внутри вида `origin`. `None` — позицию нельзя
/// представить точно; в абсолютном режиме матрица не меняется.
pub fn matrix_in_view(matrix: Mat4, position: WorldPoint, origin: ViewOrigin) -> Option<Mat4> {
    if origin == ViewOrigin::Absolute {
        return Some(matrix);
    }
    let position = Vec3::from_array(position.in_view(origin)?);
    Some(Mat4 {
        w_axis: position.extend(1.0),
        ..matrix
    })
}

impl SceneFrame {
    /// Переводит кадр [`crate::World::build_frame`] в координаты вида `origin`. Пространственные
    /// компоненты объектов без точной позиции в точный вид не входят; направленный свет,
    /// окружение и настройки камеры остаются. Абсолютный вид получает прежние данные `f32`.
    #[must_use]
    pub fn into_view(mut self, origin: ViewOrigin) -> Self {
        debug_assert_eq!(
            self.origin,
            ViewOrigin::Absolute,
            "кадр уже переведён в вид"
        );
        if origin == ViewOrigin::Absolute {
            return self;
        }
        self.origin = origin;
        if let Some(camera) = self.world_camera.in_view(origin) {
            self.camera = camera;
        }
        let place = |model: &mut Mat4, position: WorldPoint| {
            matrix_in_view(*model, position, origin).is_some_and(|moved| {
                *model = moved;
                true
            })
        };
        self.meshes
            .retain_mut(|mesh| place(&mut mesh.model, mesh.position));
        self.particle_emitters
            .retain_mut(|emitter| place(&mut emitter.model, emitter.position));
        self.fog_volumes
            .retain_mut(|volume| place(&mut volume.model, volume.position));
        self.decals
            .retain_mut(|decal| place(&mut decal.model, decal.position));
        self.reflection_probes.retain_mut(|probe| {
            probe.position.in_view(origin).is_some_and(|center| {
                probe.center = Vec3::from_array(center);
                true
            })
        });
        self.terrains.retain_mut(|terrain| {
            terrain.position.in_view(origin).is_some_and(|local| {
                terrain.origin = local;
                true
            })
        });
        let positions = std::mem::take(&mut self.local_light_positions);
        let lights = std::mem::take(&mut self.local_lights);
        for (mut light, position) in lights.into_iter().zip(positions) {
            let Some(local) = position.in_view(origin) else {
                continue;
            };
            match &mut light {
                LocalLightState::Point { position, .. }
                | LocalLightState::Spot { position, .. } => *position = local,
            }
            self.local_lights.push(light);
            self.local_light_positions.push(position);
        }
        self
    }
}

#[cfg(test)]
mod tests;
