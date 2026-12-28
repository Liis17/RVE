//! Камера редактора: она не входит в документ сцены и хранит отдельные параметры проекции и полёта.

use engine_scene::camera::Camera;
use engine_scene::{ViewOrigin, WorldCamera, WorldPoint};
use glam::{DVec3, Mat4, Vec3};
use std::f32::consts::{FRAC_PI_2, PI};

const MIN_DISTANCE: f32 = 0.05;
/// Меньшая сфера занимает на экране единицы пикселей, и её легко не заметить.
const MIN_VISIBLE_RADIUS_PER_DISTANCE: f32 = 0.02;
const MAX_DISTANCE: f32 = 5000.0;
const MAX_PITCH: f32 = 1.54;
const ORBIT_RADIANS_PER_POINT: f32 = 0.006;
const ZOOM_PER_WHEEL_POINT: f32 = 0.0025;
pub const BASE_SPEED: f32 = 6.0;
pub const SPEED: std::ops::RangeInclusive<f32> = 0.1..=200.0;
pub const FOV: std::ops::RangeInclusive<f32> = 10.0..=150.0;

/// Стандартный вид Scene. Глаз камеры находится на стороне, которую назван вид:
/// `Front` смотрит вдоль -Z (движок: вперёд — -Z, глаз на +Z), `Right` — вдоль -X.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Front,
    Back,
    Right,
    Left,
    /// Экранный верх направлен в -Z, то есть от вида `Front`.
    Top,
    Bottom,
}

/// Камера, вращающаяся вокруг цели. Горизонт всегда остаётся горизонтальным. Цель и глаз хранятся
/// точно, а матрицы и лучи считаются в координатах вида, см. [`EditorCamera::view`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorCamera {
    pub target: WorldPoint,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub speed: f32,
    pub fov_degrees: f32,
}

impl Default for EditorCamera {
    fn default() -> Self {
        Self {
            target: WorldPoint::default(),
            yaw: 0.6,
            pitch: 0.4,
            distance: 8.0,
            speed: BASE_SPEED,
            fov_degrees: 60.0,
        }
    }
}

impl EditorCamera {
    /// Единичный вектор от цели к глазу.
    fn back(self) -> Vec3 {
        Vec3::new(
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
            self.pitch.cos() * self.yaw.cos(),
        )
    }

    /// Глаз в координатах собственного вида камеры.
    pub fn eye(self) -> Vec3 {
        self.camera().position
    }

    /// Точная мировая позиция глаза.
    pub fn eye_point(self) -> WorldPoint {
        self.moved(self.back() * self.distance)
    }

    fn moved(self, delta: Vec3) -> WorldPoint {
        self.target.translated(delta.as_dvec3().to_array())
    }

    pub fn right(self) -> Vec3 {
        Vec3::new(self.yaw.cos(), 0.0, -self.yaw.sin())
    }

    pub fn up(self) -> Vec3 {
        self.right().cross(-self.back())
    }

    pub fn world_camera(self) -> WorldCamera {
        let lens = Camera {
            position: Vec3::ZERO,
            target: Vec3::ZERO,
            up: Vec3::Y,
            fov_narrow: self.fov_degrees.to_radians(),
            near: (self.distance * 0.01).clamp(0.01, 1.0),
            far: (self.distance * 100.0).max(1000.0),
        };
        WorldCamera::new(self.eye_point(), -self.back(), lens)
    }

    /// Точка отсчёта вида около глаза и камера в его координатах.
    pub fn view(self) -> (ViewOrigin, Camera) {
        self.world_camera().view()
    }

    pub fn origin(self) -> ViewOrigin {
        self.view().0
    }

    /// Камера в координатах вида [`EditorCamera::origin`].
    pub fn camera(self) -> Camera {
        self.view().1
    }

    /// Смещение курсора вправо поворачивает сцену вправо, вниз — поднимает камеру.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * ORBIT_RADIANS_PER_POINT;
        self.pitch = (self.pitch + dy * ORBIT_RADIANS_PER_POINT).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Поворачивает взгляд на месте: глаз неподвижен, смещается цель.
    pub fn look(&mut self, dx: f32, dy: f32) {
        let eye = self.eye_point();
        self.orbit(dx, dy);
        self.look_from(eye);
    }

    /// Сцена следует за курсором: точка на глубине цели остаётся под ним.
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_height: f32) {
        let world_per_point = 2.0 * self.distance * (self.fov_degrees.to_radians() * 0.5).tan()
            / viewport_height.max(1.0);
        self.target = self.moved((self.up() * dy - self.right() * dx) * world_per_point);
    }

    pub fn zoom_by(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.distance = (self.distance / factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
        }
    }

    pub fn turn(&mut self, radians: f32) {
        self.yaw -= radians;
    }

    pub fn zoom(&mut self, wheel_points: f32) {
        self.distance = (self.distance * (-wheel_points * ZOOM_PER_WHEEL_POINT).exp())
            .clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// Перемещает камеру целиком в её осях: вперёд, вправо и вверх по миру.
    pub fn fly(&mut self, forward: f32, right: f32, up: f32) {
        self.target = self.moved(-self.back() * forward + self.right() * right + Vec3::Y * up);
    }

    /// Сфера почти не видна: камера внутри неё или сфера занимает лишь несколько пикселей.
    pub fn needs_framing(self, center: WorldPoint, radius: f32) -> bool {
        let distance = difference(self.eye_point(), center).length() as f32;
        distance <= radius || radius < distance * MIN_VISIBLE_RADIUS_PER_DISTANCE
    }

    /// Показывает сферу целиком, сохраняя направление взгляда.
    pub fn focus(&mut self, center: WorldPoint, radius: f32) {
        self.target = center;
        let half_fov = self.fov_degrees.to_radians() * 0.5;
        self.distance = (radius.max(0.05) / half_fov.sin() * 1.2).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// Ставит стандартный вид; цель и расстояние сохраняются.
    pub fn set_view(&mut self, view: View) {
        (self.yaw, self.pitch) = match view {
            View::Front => (0.0, 0.0),
            View::Back => (PI, 0.0),
            View::Right => (FRAC_PI_2, 0.0),
            View::Left => (-FRAC_PI_2, 0.0),
            View::Top => (0.0, MAX_PITCH),
            View::Bottom => (0.0, -MAX_PITCH),
        };
    }

    /// Смещает глаз вокруг цели на шаг: положительный `yaw` уводит глаз вправо (к +X при виде `Front`),
    /// положительный `pitch` поднимает его.
    pub fn rotate_by(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        self.pitch = (self.pitch + pitch).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Смотрит с противоположной стороны: глаз переносится через цель.
    pub fn opposite(&mut self) {
        self.yaw += PI;
        self.pitch = -self.pitch;
    }

    /// Ставит глаз в `position` и направляет взгляд по `forward`, расстояние сохраняется.
    /// Нулевой `forward` ничего не меняет.
    pub fn align_to(&mut self, position: WorldPoint, forward: Vec3) {
        let Some(forward) = forward.try_normalize() else {
            return;
        };
        let back = -forward;
        self.pitch = back.y.clamp(-1.0, 1.0).asin().clamp(-MAX_PITCH, MAX_PITCH);
        self.yaw = back.x.atan2(back.z);
        self.look_from(position);
    }

    /// Ставит цель так, чтобы глаз оказался в `eye`.
    fn look_from(&mut self, eye: WorldPoint) {
        let offset = -self.back() * self.distance;
        self.target = eye.translated(offset.as_dvec3().to_array());
    }
}

/// Вектор `to − from`: для двух точных точек без вычитания больших координат.
fn difference(to: WorldPoint, from: WorldPoint) -> DVec3 {
    from.exact()
        .and_then(|from| to.relative_to(ViewOrigin::Relative(from)))
        .map_or_else(
            || DVec3::from_array(to.to_meters()) - DVec3::from_array(from.to_meters()),
            DVec3::from_array,
        )
}

/// Луч в координатах вида; `direction` единичный.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

/// Точка вида `from` в координатах вида `to`; `None`, если перенос не представим точно.
pub fn rebase(point: Vec3, from: ViewOrigin, to: ViewOrigin) -> Option<Vec3> {
    if from == to {
        return Some(point);
    }
    WorldPoint::from_view(from, point.to_array())
        .in_view(to)
        .map(Vec3::from_array)
}

/// Луч через точку изображения с координатами `0..1` от левого верхнего угла.
///
/// Клип-пространство renderer: Y вверх, глубина `[0, 1]`.
pub fn screen_ray(view_projection: Mat4, u: f32, v: f32) -> Option<Ray> {
    let inverse = view_projection.inverse();
    let ndc_x = u * 2.0 - 1.0;
    let ndc_y = 1.0 - v * 2.0;
    let near = inverse.project_point3(Vec3::new(ndc_x, ndc_y, 0.0));
    let far = inverse.project_point3(Vec3::new(ndc_x, ndc_y, 1.0));
    let direction = (far - near).try_normalize()?;
    near.is_finite().then_some(Ray {
        origin: near,
        direction,
    })
}

/// Проекция точки мира в координаты `0..1` изображения; `None`, если точка за камерой.
pub fn project_point(view_projection: Mat4, point: Vec3) -> Option<[f32; 2]> {
    let clip = view_projection * point.extend(1.0);
    if clip.w <= 1e-5 {
        return None;
    }
    Some([(clip.x / clip.w + 1.0) * 0.5, (1.0 - clip.y / clip.w) * 0.5])
}

/// Точка луча на плоскости пола — мировой высоте `y = 0`, если она впереди и не дальше
/// `max_distance`. Луч задан в координатах вида `origin`.
pub fn ground_point(ray: Ray, origin: ViewOrigin, max_distance: f32) -> Option<Vec3> {
    if ray.direction.y.abs() < 1e-5 {
        return None;
    }
    let floor = -origin.to_meters()[1] as f32;
    let t = (floor - ray.origin.y) / ray.direction.y;
    (t > 0.0 && t <= max_distance).then(|| {
        let point = ray.origin + ray.direction * t;
        Vec3 { y: floor, ..point }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gesture_zoom_and_turn_preserve_target_and_bound_distance() {
        let mut camera = EditorCamera::default();
        let original = camera;
        camera.zoom_by(2.0);
        assert_eq!(camera.distance, original.distance / 2.0);
        for invalid in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
            let before = camera;
            camera.zoom_by(invalid);
            assert_eq!(camera, before);
        }
        camera.zoom_by(f32::MIN_POSITIVE);
        assert_eq!(camera.distance, MAX_DISTANCE);
        camera.zoom_by(f32::MAX);
        assert_eq!(camera.distance, MIN_DISTANCE);
        let mut orbit = original;
        orbit.orbit(1.0, 0.0);
        camera.turn(ORBIT_RADIANS_PER_POINT);
        assert_eq!(camera.yaw, orbit.yaw);
        assert_eq!(camera.target, original.target);
    }

    fn world(x: f32, y: f32, z: f32) -> WorldPoint {
        WorldPoint::from_meters([x, y, z])
    }

    fn target(camera: EditorCamera) -> Vec3 {
        Vec3::from_array(camera.target.in_view(camera.origin()).unwrap())
    }

    fn assert_near(a: Vec3, b: Vec3) {
        assert!((a - b).length() < 1e-3, "{a} != {b}");
    }

    #[test]
    fn only_tiny_or_surrounding_objects_need_framing() {
        let camera = EditorCamera::default();
        let center = camera.target;
        assert!(camera.needs_framing(center, 0.02));
        assert!(camera.needs_framing(center, camera.distance * 2.0));
        assert!(!camera.needs_framing(center, 1.0));
    }

    #[test]
    fn ground_point_is_where_the_ray_meets_the_floor_within_reach() {
        let ray = Ray {
            origin: Vec3::new(1.0, 2.0, 0.0),
            direction: Vec3::new(0.0, -1.0, 0.0),
        };
        assert_near(
            ground_point(ray, ViewOrigin::Absolute, 10.0).unwrap(),
            Vec3::new(1.0, 0.0, 0.0),
        );
        assert!(ground_point(ray, ViewOrigin::Absolute, 1.0).is_none());
        let upward = Ray {
            direction: Vec3::Y,
            ..ray
        };
        assert!(ground_point(upward, ViewOrigin::Absolute, 10.0).is_none());
    }

    #[test]
    fn eye_lies_at_distance_from_target() {
        let camera = EditorCamera {
            target: world(1.0, 2.0, 3.0),
            yaw: 0.0,
            pitch: 0.0,
            distance: 5.0,
            ..Default::default()
        };
        assert_near(camera.eye(), Vec3::new(1.0, 2.0, 8.0));
        assert_near(camera.right(), Vec3::X);
        assert_near(camera.up(), Vec3::Y);
    }

    #[test]
    fn orbit_clamps_pitch_and_keeps_the_target() {
        let mut camera = EditorCamera::default();
        let target = camera.target;
        camera.orbit(50.0, 100_000.0);
        assert_eq!(camera.pitch, MAX_PITCH);
        camera.orbit(0.0, -1_000_000.0);
        assert_eq!(camera.pitch, -MAX_PITCH);
        assert_eq!(camera.target, target);
        assert!(camera.camera().view().is_finite());
    }

    #[test]
    fn look_keeps_the_eye_in_place() {
        let mut camera = EditorCamera::default();
        let eye = camera.eye();
        camera.look(40.0, -25.0);
        assert_near(camera.eye(), eye);
    }

    #[test]
    fn pan_moves_scene_with_the_cursor() {
        let mut camera = EditorCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..EditorCamera::default()
        };
        let before = target(camera);
        camera.pan(10.0, 0.0, 600.0);
        assert!(target(camera).x < before.x);
        let projected = |camera: EditorCamera| {
            project_point(camera.camera().view_projection(800, 600), Vec3::ZERO).unwrap()
        };
        let mut moved = EditorCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..EditorCamera::default()
        };
        let start = projected(moved);
        moved.pan(30.0, 0.0, 600.0);
        let end = projected(moved);
        // 30 пунктов из 800 по ширине: при аспекте 4:3 FOV задан по высоте.
        assert!(((end[0] - start[0]) - 30.0 / 800.0).abs() < 1e-3);
    }

    #[test]
    fn zoom_is_multiplicative_and_bounded() {
        let mut camera = EditorCamera::default();
        let distance = camera.distance;
        camera.zoom(100.0);
        assert!(camera.distance < distance);
        camera.zoom(1e6);
        assert_eq!(camera.distance, MIN_DISTANCE);
        camera.zoom(-1e6);
        assert_eq!(camera.distance, MAX_DISTANCE);
    }

    #[test]
    fn fly_forward_moves_along_the_view_direction() {
        let mut camera = EditorCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..EditorCamera::default()
        };
        camera.fly(2.0, 1.0, 3.0);
        assert_near(target(camera), Vec3::new(1.0, 3.0, -2.0));
    }

    #[test]
    fn focus_centers_the_target_and_fits_the_radius() {
        let mut camera = EditorCamera::default();
        camera.focus(world(4.0, 0.0, 0.0), 2.0);
        assert_eq!(camera.target, world(4.0, 0.0, 0.0));
        assert!(camera.distance * (camera.camera().fov_narrow * 0.5).sin() >= 2.0);
    }

    #[test]
    fn focus_keeps_the_whole_sphere_in_landscape_portrait_and_square_views() {
        let center = Vec3::new(4.0, 1.0, -2.0);
        let radius = 3.0;
        for (width, height) in [(1280, 720), (720, 1280), (800, 800)] {
            let mut camera = EditorCamera::default();
            camera.focus(WorldPoint::from_meters(center.to_array()), radius);
            let view_projection = camera.camera().view_projection(width, height);
            // Равномерно разложенные точки на поверхности сферы.
            for index in 0..256 {
                let y = 1.0 - 2.0 * (index as f32 + 0.5) / 256.0;
                let ring = (1.0 - y * y).sqrt();
                let angle = index as f32 * 2.399_963;
                let point = center + radius * Vec3::new(ring * angle.cos(), y, ring * angle.sin());
                let [u, v] = project_point(view_projection, point).expect("точка перед камерой");
                assert!(
                    (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v),
                    "{width}x{height}: точка сферы вне кадра ({u}, {v})"
                );
            }
        }
    }

    #[test]
    fn center_ray_points_at_the_target() {
        let camera = EditorCamera::default();
        let view_projection = camera.camera().view_projection(800, 600);
        let ray = screen_ray(view_projection, 0.5, 0.5).unwrap();
        let to_target = (target(camera) - camera.eye()).normalize();
        assert_near(ray.direction, to_target);
    }

    #[test]
    fn projection_and_ray_are_consistent_and_image_y_points_down() {
        let camera = EditorCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..EditorCamera::default()
        };
        let view_projection = camera.camera().view_projection(800, 600);
        let [u, v] = project_point(view_projection, Vec3::new(1.0, 1.0, 0.0)).unwrap();
        assert!(u > 0.5 && v < 0.5);
        let ray = screen_ray(view_projection, u, v).unwrap();
        let t = -ray.origin.z / ray.direction.z;
        assert_near(ray.origin + ray.direction * t, Vec3::new(1.0, 1.0, 0.0));
    }

    #[test]
    fn points_behind_the_camera_are_not_projected() {
        let camera = EditorCamera::default();
        let view_projection = camera.camera().view_projection(800, 600);
        let behind = camera.eye() + (camera.eye() - target(camera));
        assert_eq!(project_point(view_projection, behind), None);
    }

    #[test]
    fn standard_views_put_the_eye_on_the_named_side_and_keep_target_and_distance() {
        let original = EditorCamera {
            target: world(1.0, 2.0, 3.0),
            distance: 4.0,
            ..EditorCamera::default()
        };
        let side = |view| {
            let mut camera = original;
            camera.set_view(view);
            assert_eq!(camera.target, original.target);
            assert_eq!(camera.distance, original.distance);
            (camera.eye() - target(camera)) / camera.distance
        };
        assert_near(side(View::Front), Vec3::Z);
        assert_near(side(View::Back), -Vec3::Z);
        assert_near(side(View::Right), Vec3::X);
        assert_near(side(View::Left), -Vec3::X);
        assert!(side(View::Top).y > 0.999);
        assert!(side(View::Bottom).y < -0.999);
        // Вид сверху: экранный верх уходит в -Z, как у Front с поднятым глазом.
        let mut top = original;
        top.set_view(View::Top);
        assert!(top.up().z < -0.999);
    }

    #[test]
    fn rotate_steps_move_the_eye_around_the_target_and_clamp_pitch() {
        let mut camera = EditorCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..EditorCamera::default()
        };
        let before = target(camera);
        let distance = camera.distance;
        camera.rotate_by(-PI / 12.0, 0.0);
        assert!(camera.eye().x < -1.0);
        assert_near(target(camera), before);
        assert!((camera.eye().distance(before) - distance).abs() < 1e-3);
        camera.rotate_by(0.0, 10.0);
        assert_eq!(camera.pitch, MAX_PITCH);
        camera.rotate_by(0.0, -20.0);
        assert_eq!(camera.pitch, -MAX_PITCH);
    }

    #[test]
    fn opposite_view_mirrors_the_eye_through_the_target() {
        let mut camera = EditorCamera {
            yaw: 0.7,
            pitch: 0.3,
            ..EditorCamera::default()
        };
        let before = target(camera);
        let eye = camera.eye();
        camera.opposite();
        assert_eq!(target(camera), before);
        assert_near(camera.eye(), before * 2.0 - eye);
    }

    #[test]
    fn align_to_puts_the_eye_at_the_position_and_looks_along_forward() {
        let mut camera = EditorCamera::default();
        let distance = camera.distance;
        let position = Vec3::new(2.0, 3.0, -4.0);
        let point = WorldPoint::from_meters(position.to_array());
        let forward = Vec3::new(1.0, -2.0, 3.0).normalize();
        camera.align_to(point, forward);
        assert_near(camera.eye(), position);
        assert_near((target(camera) - camera.eye()).normalize(), forward);
        assert_near(target(camera), position + forward * distance);
        assert_eq!(camera.distance, distance);

        let before = camera;
        camera.align_to(point, Vec3::ZERO);
        assert_eq!(camera, before);
    }

    /// Камера у нуля и та же камера, перенесённая на целое число секторов.
    fn far_pair(sectors: f64) -> [EditorCamera; 2] {
        [0.0, sectors * 1024.0].map(|shift| EditorCamera {
            target: WorldPoint::from_meters([0.0; 3]).translated([shift + 40.01, 1.5, -7.25]),
            ..EditorCamera::default()
        })
    }

    #[test]
    fn navigation_keeps_the_same_view_ten_thousand_kilometers_away() {
        type Step = fn(&mut EditorCamera);
        let steps: [Step; 8] = [
            |c| c.orbit(12.0, -7.0),
            |c| c.look(40.0, -25.0),
            |c| c.pan(3.0, 9.0, 600.0),
            |c| c.zoom(120.0),
            |c| c.fly(0.01, -0.01, 0.02),
            |c| c.set_view(View::Right),
            |c| c.rotate_by(0.3, 0.1),
            |c| c.opposite(),
        ];
        for sectors in [9_765.0, -9_766.0] {
            let [mut near, mut far] = far_pair(sectors);
            for step in steps {
                step(&mut near);
                step(&mut far);
                assert_eq!(near.camera(), far.camera());
                assert_ne!(near.origin(), far.origin());
            }
        }
    }

    #[test]
    fn far_flight_and_focus_move_by_centimeters() {
        let [_, mut camera] = far_pair(9_765.0);
        camera.set_view(View::Front);
        let before = camera.eye_point();
        camera.fly(0.0, 0.01, 0.0);
        let moved = difference(camera.eye_point(), before);
        assert!((moved.x - 0.01).abs() < 1e-4, "{moved}");
        let center = camera.target.translated([0.01, 0.0, 0.0]);
        let old = camera.target;
        camera.focus(center, 1.0);
        assert!((difference(camera.target, old).x - 0.01).abs() < 1e-4);
        assert!(!camera.needs_framing(center, 1.0));
    }

    #[test]
    fn ground_and_rebased_points_keep_their_world_place_across_a_sector_boundary() {
        let point = |x: f64, y: f64| WorldPoint::default().translated([x, y, 0.0]);
        let origin = |x: f64, y: f64| ViewOrigin::around(point(x, y).exact().unwrap());
        // Глаз на высоте 600 м стоит в секторе с центром на 1024 м, пол остаётся на y = 0.
        let high = origin(0.0, 600.0);
        let ray = Ray {
            origin: Vec3::from_array(point(2.0, 600.0).in_view(high).unwrap()),
            direction: Vec3::NEG_Y,
        };
        let floor = ground_point(ray, high, 1000.0).unwrap();
        assert_eq!(
            WorldPoint::from_view(high, floor.to_array()),
            point(2.0, 0.0)
        );
        assert!(ground_point(ray, high, 599.0).is_none());

        let (left, right) = (origin(511.0, 0.0), origin(513.0, 0.0));
        let moved = rebase(Vec3::new(511.99, 1.0, 2.0), left, right).unwrap();
        assert_eq!(moved, Vec3::new(511.99 - 1024.0, 1.0, 2.0));
        assert_eq!(rebase(moved, right, right), Some(moved));
    }
}
