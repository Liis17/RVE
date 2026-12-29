//! Математика гизмо Move/Rotate/Scale: от положения курсора к локальной трансформации.

use super::camera::{Ray, rebase};
use engine_scene::{SceneTransform, ViewOrigin};
use glam::{DMat3, DVec3, EulerRot, Mat3, Mat4, Quat, Vec3};

const MIN_SCALE: f32 = 0.001;
/// Косинус угла, до которого оси объекта и гизмо считаются совпадающими.
const ALIGNED_AXIS: f32 = 0.99999;

/// Активный инструмент гизмо.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GizmoTool {
    Move,
    Rotate,
    Scale,
}

/// Система координат осей гизмо. На масштабирование не влияет: оно всегда локально.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GizmoSpace {
    Local,
    Global,
}

/// Шаги привязки гизмо. Перемещение и поворот привязываются к шагу относительно начала
/// перетаскивания, масштаб — к кратным шага значениям.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapSettings {
    /// Привязка включена постоянно; без этого её включает удержание Ctrl/Cmd.
    pub enabled: bool,
    pub move_step: f32,
    pub rotate_step_deg: f32,
    pub scale_step: f32,
}

impl Default for SnapSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            move_step: 0.5,
            rotate_step_deg: 15.0,
            scale_step: 0.1,
        }
    }
}

impl SnapSettings {
    /// Шаг инструмента в единицах `GizmoDrag::update`: метры, радианы или доли масштаба.
    pub fn step(&self, tool: GizmoTool) -> f32 {
        match tool {
            GizmoTool::Move => self.move_step,
            GizmoTool::Rotate => self.rotate_step_deg.to_radians(),
            GizmoTool::Scale => self.scale_step,
        }
    }
}

/// Округляет значение до кратного шага; неположительный шаг привязку отключает.
fn snap(value: f32, step: Option<f32>) -> f32 {
    match step {
        Some(step) if step > 0.0 => (value / step).round() * step,
        _ => value,
    }
}

/// Мировое положение и единичные оси гизмо объекта.
pub fn gizmo_axes(world: Mat4, tool: GizmoTool, space: GizmoSpace) -> (Vec3, [Vec3; 3]) {
    let (_, rotation, translation) = world.to_scale_rotation_translation();
    // При неравномерном масштабе предка мировая матрица может содержать shear.
    // Декомпозиция не гарантирует единичный кватернион; гизмо нужен ортонормальный базис.
    let rotation = if rotation.is_finite() && rotation.length_squared() > f32::EPSILON {
        rotation.normalize()
    } else {
        Quat::IDENTITY
    };
    let axes = if space == GizmoSpace::Global && tool != GizmoTool::Scale {
        [Vec3::X, Vec3::Y, Vec3::Z]
    } else {
        [rotation * Vec3::X, rotation * Vec3::Y, rotation * Vec3::Z]
    };
    (translation, axes)
}

/// Ортонормальные оси Rotate из мировой ориентации, без масштаба и shear.
pub fn rotate_axes(orientation: Quat, space: GizmoSpace) -> [Vec3; 3] {
    let orientation = if space == GizmoSpace::Local {
        orientation
    } else {
        Quat::IDENTITY
    };
    [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| orientation * axis)
}

/// Параметр на оси `origin + direction * t`, ближайший к лучу; ось вдоль взгляда даёт `None`.
pub fn closest_axis_parameter(ray: Ray, origin: Vec3, direction: Vec3) -> Option<f32> {
    let offset = origin - ray.origin;
    let cross = direction.cross(ray.direction);
    let denominator = cross.length_squared();
    if denominator < 1e-6 {
        return None;
    }
    Some(ray.direction.cross(offset).dot(cross) / denominator)
}

/// Подписанный угол в радианах вокруг `axis` для точки пересечения луча с плоскостью вращения,
/// отсчитанный от `reference`. `None`, если луч параллелен плоскости или идёт в центр.
pub fn ring_angle(ray: Ray, center: Vec3, axis: Vec3, reference: Vec3) -> Option<f32> {
    let denominator = ray.direction.dot(axis);
    if denominator.abs() < 1e-5 {
        return None;
    }
    let t = (center - ray.origin).dot(axis) / denominator;
    if t < 0.0 {
        return None;
    }
    let radial = ray.origin + ray.direction * t - center;
    if radial.length_squared() < 1e-10 {
        return None;
    }
    Some(
        reference
            .cross(radial)
            .dot(axis)
            .atan2(reference.dot(radial)),
    )
}

/// Объект, который двигает гизмо, в состоянии на начало перетаскивания.
#[derive(Clone, Debug)]
pub struct DragTarget {
    pub id: String,
    pub start: SceneTransform,
    pub parent_world: Mat4,
    pub parent_rotation: Quat,
    /// Положение объекта в координатах вида жеста; вокруг центра гизмо поворачиваются
    /// положения группы.
    pub view_position: Vec3,
}

/// Ручка плоскости задаётся номером её нормали (0 → YZ, 1 → ZX, 2 → XY).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GizmoHandle {
    Axis(usize),
    Plane(usize),
    Uniform,
}

#[derive(Clone, Copy, Debug)]
pub struct GizmoFrame {
    pub origin: Vec3,
    pub axes: [Vec3; 3],
    pub length: f32,
}

impl GizmoFrame {
    pub fn ring_point(self, normal: usize, angle: f32) -> Vec3 {
        let (u, v) = self.tangents(normal);
        let (sin, cos) = angle.sin_cos();
        self.origin + (u * cos + v * sin) * self.length
    }

    pub fn tangents(self, normal: usize) -> (Vec3, Vec3) {
        (self.axes[(normal + 1) % 3], self.axes[(normal + 2) % 3])
    }
}

/// Пересечение впереди начала луча; почти параллельный луч не задаёт устойчивой точки.
fn plane_point(ray: Ray, center: Vec3, normal: Vec3) -> Option<Vec3> {
    let cosine = ray.direction.dot(normal);
    if cosine.abs() < 1e-5 {
        return None;
    }
    let t = (center - ray.origin).dot(normal) / cosine;
    let point = ray.origin + t * ray.direction;
    (t >= 0.0 && point.is_finite()).then_some(point)
}

#[derive(Clone, Copy, Debug)]
enum Motion {
    Linear {
        direction: Vec3,
        grab: f32,
    },
    Plane {
        normal: usize,
        grab: Vec3,
    },
    Ring {
        axis: Vec3,
        reference: Vec3,
    },
    // При виде с ребра кольцо становится отрезком. Перемещение вдоль него задаёт угол.
    EdgeRing {
        axis: Vec3,
        tangent: Vec3,
        grab: f32,
    },
}

/// Все значения отсчитываются от нажатия, а не от предыдущего кадра. Группа перемещается,
/// поворачивается и масштабируется в мире вокруг центра гизмо; одиночный объект
/// масштабируется по своей локальной оси.
/// Координаты жеста принадлежат виду, в котором он начат: если камера перешла в другой
/// сектор, луч переводится в него, см. [`GizmoDrag::ray_from`].
#[derive(Clone, Debug)]
pub struct GizmoDrag {
    pub tool: GizmoTool,
    pub handle: GizmoHandle,
    pub frame: GizmoFrame,
    origin: ViewOrigin,
    motion: Motion,
    targets: Vec<DragTarget>,
}

impl GizmoDrag {
    /// Используется луч Scene в координатах вида `origin`. Диагональ экрана задаёт жест центральной ручки Scale.
    pub fn begin(
        tool: GizmoTool,
        handle: GizmoHandle,
        ray: Ray,
        origin: ViewOrigin,
        frame: GizmoFrame,
        screen_diagonal: Vec3,
        targets: Vec<DragTarget>,
    ) -> Option<Self> {
        if frame.length <= 1e-5 || !frame.length.is_finite() || targets.is_empty() {
            return None;
        }
        let frame = GizmoFrame {
            axes: frame.axes.map(clean_axis),
            ..frame
        };
        let linear = |direction| {
            Some(Motion::Linear {
                direction,
                grab: closest_axis_parameter(ray, frame.origin, direction)?,
            })
        };
        let motion = match (tool, handle) {
            (GizmoTool::Move | GizmoTool::Scale, GizmoHandle::Axis(i)) => {
                linear(*frame.axes.get(i)?)?
            }
            (GizmoTool::Scale, GizmoHandle::Uniform) => linear(screen_diagonal.try_normalize()?)?,
            (GizmoTool::Move, GizmoHandle::Plane(i)) => Motion::Plane {
                normal: i,
                grab: plane_point(ray, frame.origin, *frame.axes.get(i)?)?,
            },
            (GizmoTool::Rotate, GizmoHandle::Axis(i)) => {
                let axis = *frame.axes.get(i)?;
                if ray.direction.dot(axis).abs() < 0.06 {
                    let tangent = ray.direction.cross(axis).try_normalize()?;
                    Motion::EdgeRing {
                        axis,
                        tangent,
                        grab: closest_axis_parameter(ray, frame.origin, tangent)?,
                    }
                } else {
                    let reference =
                        (plane_point(ray, frame.origin, axis)? - frame.origin).try_normalize()?;
                    Motion::Ring { axis, reference }
                }
            }
            _ => return None,
        };
        Some(Self {
            tool,
            handle,
            frame,
            origin,
            motion,
            targets,
        })
    }

    /// Луч текущего вида в координатах жеста; `None`, если перенос не представим точно.
    pub fn ray_from(&self, ray: Ray, origin: ViewOrigin) -> Option<Ray> {
        Some(Ray {
            origin: rebase(ray.origin, origin, self.origin)?,
            ..ray
        })
    }

    /// Начальный гизмо в координатах вида `origin`.
    pub fn frame_in(&self, origin: ViewOrigin) -> Option<GizmoFrame> {
        Some(GizmoFrame {
            origin: rebase(self.frame.origin, self.origin, origin)?,
            ..self.frame
        })
    }

    fn linear_offset(&self, ray: Ray) -> Option<f32> {
        let Motion::Linear { direction, grab } = self.motion else {
            return None;
        };
        Some(closest_axis_parameter(ray, self.frame.origin, direction)? - grab)
    }

    fn move_delta(&self, ray: Ray, step: Option<f32>) -> Option<Vec3> {
        match self.motion {
            Motion::Linear { direction, .. } => {
                Some(direction * snap(self.linear_offset(ray)?, step))
            }
            Motion::Plane { normal, grab } => {
                let offset = plane_point(ray, self.frame.origin, self.frame.axes[normal])? - grab;
                let (a, b) = self.frame.tangents(normal);
                Some(a * snap(offset.dot(a), step) + b * snap(offset.dot(b), step))
            }
            _ => None,
        }
    }

    fn scale_factor(&self, ray: Ray, step: Option<f32>) -> Option<f32> {
        let change = self.linear_offset(ray)? / self.frame.length;
        if self.handle != GizmoHandle::Uniform && !self.is_group() {
            return Some(1.0 + change);
        }
        // Защёлкиваем общий множитель, а не компоненты масштаба: не искажаем пропорции и
        // расстояния в группе, даже если исходные масштабы различны или отрицательны.
        let floor = self
            .targets
            .iter()
            .flat_map(|t| match self.handle {
                GizmoHandle::Axis(i) => vec![t.start.scale[self.group_axis(t, i)]],
                _ => t.start.scale.to_vec(),
            })
            .filter(|v| *v != 0.0)
            .map(|v| (MIN_SCALE / v.abs()).min(1.0))
            .fold(MIN_SCALE, f32::max);
        Some((1.0 + snap(change, step)).max(floor))
    }

    fn is_group(&self) -> bool {
        self.targets.len() > 1
    }

    /// Локальная ось объекта группы, масштаб по которой растягивает его вдоль оси гизмо `i`.
    /// Если оси объекта не совпадают с осью гизмо, точный результат содержит сдвиг, который
    /// нельзя записать в TRS: тогда объект масштабируется по собственной оси `i`.
    fn group_axis(&self, target: &DragTarget, i: usize) -> usize {
        let direction = self.frame.axes[i];
        let local = Mat3::from_mat4(target.parent_world)
            * Mat3::from_quat(euler_rotation(target.start.rotation));
        // Растяжение вдоль `direction` в осях объекта равно I + (f − 1)·u·vᵀ. Матрица
        // диагональна, только если u и v направлены вдоль одной и той же оси.
        let (u, v) = (
            (local.inverse() * direction).normalize_or_zero(),
            (local.transpose() * direction).normalize_or_zero(),
        );
        (0..3)
            .find(|&k| u[k].abs() > ALIGNED_AXIS && v[k].abs() > ALIGNED_AXIS)
            .unwrap_or(i)
    }

    /// Удлинение ручек рисуется относительно начального гизмо. У осевой ручки одиночного
    /// объекта учитываются та же привязка и ограничение у нуля, что и у его масштаба.
    pub fn display_scales(&self, ray: Ray, step: Option<f32>, active: &str) -> [f32; 3] {
        let mut factors = [1.0; 3];
        if self.tool == GizmoTool::Scale
            && let Some(factor) = self.scale_factor(ray, step)
        {
            match self.handle {
                GizmoHandle::Axis(i) if self.is_group() => factors[i] = factor,
                GizmoHandle::Axis(i) => {
                    let targets = &self.targets;
                    let start = targets
                        .iter()
                        .find(|t| t.id == active)
                        .unwrap_or(&targets[0])
                        .start;
                    factors[i] = if start.scale[i] != 0.0 {
                        scale_snapped(start, i, factor, step).scale[i] / start.scale[i]
                    } else {
                        factor.max(MIN_SCALE)
                    };
                }
                GizmoHandle::Uniform => factors.fill(factor),
                GizmoHandle::Plane(_) => {}
            }
        }
        factors
    }

    /// `None` — луч не задаёт новой позы: остаётся последняя верная.
    pub fn update(&self, ray: Ray, step: Option<f32>) -> Option<Vec<(String, SceneTransform)>> {
        let apply = |change: &dyn Fn(&DragTarget) -> Option<SceneTransform>| {
            self.targets
                .iter()
                .map(|target| Some((target.id.clone(), change(target)?)))
                .collect()
        };
        match self.tool {
            GizmoTool::Move => {
                let delta = self.move_delta(ray, step)?;
                apply(&|target| translate(target.start, target.parent_world, delta))
            }
            GizmoTool::Rotate => {
                let (axis, angle) = match self.motion {
                    Motion::Ring { axis, reference } => {
                        (axis, ring_angle(ray, self.frame.origin, axis, reference)?)
                    }
                    Motion::EdgeRing {
                        axis,
                        tangent,
                        grab,
                    } => (
                        axis,
                        (closest_axis_parameter(ray, self.frame.origin, tangent)? - grab)
                            / self.frame.length,
                    ),
                    _ => return None,
                };
                let rotation = Quat::from_axis_angle(axis, snap(angle, step));
                apply(&|target| {
                    let rotated =
                        rotate_with_parent(target.start, target.parent_rotation, rotation);
                    let offset = target.view_position - self.frame.origin;
                    translate(rotated, target.parent_world, rotation * offset - offset)
                })
            }
            GizmoTool::Scale => {
                let factor = self.scale_factor(ray, step)?;
                let offset = |t: &DragTarget| t.view_position - self.frame.origin;
                match self.handle {
                    GizmoHandle::Axis(i) if self.is_group() => {
                        let axis = self.frame.axes[i];
                        apply(&|t| {
                            let mut scaled = t.start;
                            scaled.scale[self.group_axis(t, i)] *= factor;
                            let delta = axis * (axis.dot(offset(t)) * (factor - 1.0));
                            translate(scaled, t.parent_world, delta)
                        })
                    }
                    GizmoHandle::Uniform if self.is_group() => apply(&|t| {
                        let scaled = SceneTransform {
                            scale: t.start.scale.map(|v| v * factor),
                            ..t.start
                        };
                        translate(scaled, t.parent_world, offset(t) * (factor - 1.0))
                    }),
                    GizmoHandle::Axis(i) => {
                        apply(&|t| Some(scale_snapped(t.start, i, factor, step)))
                    }
                    GizmoHandle::Uniform => apply(&|t| {
                        Some(SceneTransform {
                            scale: t.start.scale.map(|v| v * factor),
                            ..t.start
                        })
                    }),
                    _ => None,
                }
            }
        }
    }
}

/// Масштаб с привязкой: привязка не обнуляет масштаб, минимум — один шаг того же знака.
fn scale_snapped(
    start: SceneTransform,
    axis_index: usize,
    factor: f32,
    step: Option<f32>,
) -> SceneTransform {
    let mut result = scale(start, axis_index, factor);
    if let Some(step) = step.filter(|step| *step > 0.0) {
        let value = &mut result.scale[axis_index];
        let snapped = snap(*value, Some(step));
        *value = if snapped.abs() < step * 0.5 {
            step.copysign(start.scale[axis_index])
        } else {
            snapped
        };
    }
    result
}

/// Переносит объект на смещение, заданное в мировом пространстве. Как и Inspector, складывает
/// позицию точно: если `f32` не передаёт результат без потерь, он хранится по частям. Оси без
/// сдвига сохраняют прежнее значение. `None` — смещение не переводится в систему родителя или
/// выводит точную позицию за границы мира.
pub fn translate(
    start: SceneTransform,
    parent_world: Mat4,
    world_delta: Vec3,
) -> Option<SceneTransform> {
    if world_delta == Vec3::ZERO {
        return Some(start);
    }
    let axes = [
        parent_world.x_axis,
        parent_world.y_axis,
        parent_world.z_axis,
    ];
    let inverse = DMat3::from_cols_array_2d(
        &axes.map(|axis| clean_axis(axis.truncate()).as_dvec3().to_array()),
    )
    .inverse();
    let delta = local_delta(inverse, world_delta.as_dvec3());
    if !delta.is_finite() {
        return None;
    }
    let position = match start.position.exact() {
        Some(position) => position.translated(delta.to_array())?.into(),
        None => {
            let moved = Vec3::from_array(start.position.to_array()) + delta.as_vec3();
            moved.is_finite().then(|| moved.into())?
        }
    };
    Some(SceneTransform { position, ..start })
}

/// Погрешность повёрнутого базиса `f32` относительно длины его оси.
const AXIS_NOISE: f32 = 4.0 * f32::EPSILON;

/// Ось без следов поворота на прямой угол: косинус 90° в `f32` не равен нулю.
fn clean_axis(axis: Vec3) -> Vec3 {
    let noise = axis.abs().max_element() * AXIS_NOISE;
    Vec3::from_array(
        axis.to_array()
            .map(|value| if value.abs() <= noise { 0.0 } else { value }),
    )
}

/// Смещение в осях родителя. Составляющая, которая меньше погрешности собственных слагаемых, —
/// остаток их взаимного вычитания, а не движение: без обнуления она меняла бы нетронутую ось точной
/// позиции. Большой сдвиг по другой оси, не входящей в сумму, её не скрывает.
fn local_delta(inverse: DMat3, world: DVec3) -> DVec3 {
    let noise = DMat3::from_cols(
        inverse.x_axis.abs(),
        inverse.y_axis.abs(),
        inverse.z_axis.abs(),
    ) * world.abs()
        * f64::from(AXIS_NOISE);
    let local = inverse * world;
    DVec3::from_array(std::array::from_fn(|axis| {
        if local[axis].abs() <= noise[axis] {
            0.0
        } else {
            local[axis]
        }
    }))
}

/// Поворачивает объект на мировое вращение, сохраняя его локальные положение и масштаб.
#[cfg(test)]
fn rotate(start: SceneTransform, parent_world: Mat4, world_rotation: Quat) -> SceneTransform {
    let (_, parent_rotation, _) = parent_world.to_scale_rotation_translation();
    rotate_with_parent(start, parent_rotation, world_rotation)
}

fn euler_rotation(degrees: [f32; 3]) -> Quat {
    let [x, y, z] = degrees.map(f32::to_radians);
    Quat::from_euler(EulerRot::YXZ, y, x, z)
}

fn rotate_with_parent(
    start: SceneTransform,
    parent_rotation: Quat,
    world_rotation: Quat,
) -> SceneTransform {
    let local = euler_rotation(start.rotation);
    let updated =
        (parent_rotation.inverse() * world_rotation * parent_rotation * local).normalize();
    let (y, x, z) = updated.to_euler(EulerRot::YXZ);
    SceneTransform {
        rotation: [x.to_degrees(), y.to_degrees(), z.to_degrees()],
        ..start
    }
}

/// Умножает локальный масштаб по оси; значение не проходит через ноль и не меняет знак.
pub fn scale(start: SceneTransform, axis_index: usize, factor: f32) -> SceneTransform {
    let mut result = start;
    let value = start.scale[axis_index]
        * factor.max(MIN_SCALE / start.scale[axis_index].abs().max(MIN_SCALE));
    result.scale[axis_index] = value;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::{ScenePosition, WorldPosition, world::LocalTransform};
    use std::f32::consts::FRAC_PI_2;

    fn world_matrix(transform: SceneTransform, parent_world: Mat4) -> Mat4 {
        parent_world * LocalTransform::from(transform).matrix()
    }

    fn assert_near(a: Vec3, b: Vec3) {
        assert!((a - b).length() < 1e-3, "{a} != {b}");
    }

    fn ray_at(x: f32) -> Ray {
        Ray {
            origin: Vec3::new(x, 0.0, 10.0),
            direction: Vec3::NEG_Z,
        }
    }

    #[test]
    fn local_ring_and_axis_rotation_ignore_parent_scale_and_global_uses_the_same_pivot() {
        let parent = Quat::from_euler(EulerRot::YXZ, 0.53, -0.49, 0.33);
        let local = Quat::from_euler(EulerRot::YXZ, -0.25, 0.42, -0.19);
        let origin = Vec3::new(7.0, -9.0, 4.0);
        for space in [GizmoSpace::Global, GizmoSpace::Local] {
            let axes = rotate_axes(parent * local, space);
            let frame = GizmoFrame {
                origin,
                axes,
                length: 1.8,
            };
            for (i, axis) in axes.into_iter().enumerate() {
                let (u, v) = frame.tangents(i);
                assert_near(u.cross(v), axis);
                let offset = frame.ring_point(i, 1.2) - origin;
                assert!(offset.dot(axis).abs() < 1e-5);
                assert!((offset.length() - 1.8).abs() < 1e-5);
            }
        }
        let (y, x, z) = local.to_euler(EulerRot::YXZ);
        let initial = SceneTransform {
            rotation: [x, y, z].map(f32::to_degrees),
            scale: [2.0, 0.5, 3.0],
            ..SceneTransform::default()
        };
        let axis = rotate_axes(parent * local, GizmoSpace::Local)[2];
        let result = rotate_with_parent(initial, parent, Quat::from_axis_angle(axis, 0.42));
        let [x, y, z] = result.rotation.map(f32::to_radians);
        let expected = local * Quat::from_rotation_z(0.42);
        assert!(expected.dot(Quat::from_euler(EulerRot::YXZ, y, x, z)).abs() > 0.99999);
        assert_eq!(result.scale, initial.scale);
    }
    #[test]
    fn closest_parameter_is_where_the_ray_crosses_the_axis() {
        assert!(
            (closest_axis_parameter(ray_at(3.0), Vec3::ZERO, Vec3::X).unwrap() - 3.0).abs() < 1e-4
        );
        assert_eq!(
            closest_axis_parameter(ray_at(3.0), Vec3::ZERO, Vec3::Z),
            None
        );
    }

    #[test]
    fn ring_angle_is_signed_around_the_axis() {
        let from = |x: f32, y: f32| Ray {
            origin: Vec3::new(x, y, 10.0),
            direction: Vec3::NEG_Z,
        };
        let angle = ring_angle(from(0.0, 2.0), Vec3::ZERO, Vec3::Z, Vec3::X).unwrap();
        assert!((angle - std::f32::consts::FRAC_PI_2).abs() < 1e-4);
        let angle = ring_angle(from(0.0, -2.0), Vec3::ZERO, Vec3::Z, Vec3::X).unwrap();
        assert!((angle + std::f32::consts::FRAC_PI_2).abs() < 1e-4);
        assert_eq!(
            ring_angle(from(0.0, 0.0), Vec3::ZERO, Vec3::Z, Vec3::X),
            None
        );
        assert_eq!(
            ring_angle(from(1.0, 0.0), Vec3::ZERO, Vec3::X, Vec3::Y),
            None
        );
    }

    #[test]
    fn global_axes_ignore_rotation_and_local_axes_follow_it() {
        let world = Mat4::from_quat(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let (_, global) = gizmo_axes(world, GizmoTool::Move, GizmoSpace::Global);
        assert_near(global[0], Vec3::X);
        let (_, local) = gizmo_axes(world, GizmoTool::Move, GizmoSpace::Local);
        assert_near(local[0], Vec3::Y);
    }

    #[test]
    fn scale_axes_are_always_local() {
        let world = Mat4::from_quat(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let (_, axes) = gizmo_axes(world, GizmoTool::Scale, GizmoSpace::Global);
        assert_near(axes[0], Vec3::Y);
    }

    #[test]
    fn world_translation_under_a_rotated_scaled_parent_lands_at_the_world_delta() {
        let parent = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(5.0, 0.0, 0.0),
        );
        let start = SceneTransform {
            position: [1.0, 0.0, 0.0].into(),
            ..SceneTransform::default()
        };
        let before = world_matrix(start, parent).w_axis.truncate();
        let moved = translate(start, parent, Vec3::new(0.0, 0.0, 4.0)).unwrap();
        let after = world_matrix(moved, parent).w_axis.truncate();
        assert_near(after - before, Vec3::new(0.0, 0.0, 4.0));
    }

    #[test]
    fn world_rotation_under_a_rotated_parent_is_applied_in_world_space() {
        let parent = Mat4::from_quat(Quat::from_rotation_x(0.7));
        let start = SceneTransform {
            rotation: [10.0, 20.0, 30.0],
            ..SceneTransform::default()
        };
        let delta = Quat::from_rotation_y(0.5);
        let rotated = rotate(start, parent, delta);
        let expected = delta
            * world_matrix(start, parent)
                .to_scale_rotation_translation()
                .1;
        let actual = world_matrix(rotated, parent)
            .to_scale_rotation_translation()
            .1;
        assert!(actual.dot(expected).abs() > 0.9999);
    }

    #[test]
    fn rotation_preserves_position_and_scale() {
        let start = SceneTransform {
            position: [1.0, 2.0, 3.0].into(),
            rotation: [0.0; 3],
            scale: [2.0, 3.0, 4.0],
        };
        let rotated = rotate(start, Mat4::IDENTITY, Quat::from_rotation_y(1.0));
        assert_eq!(rotated.position, start.position);
        assert_eq!(rotated.scale, start.scale);
    }

    #[test]
    fn scale_changes_one_axis_and_stays_nonzero() {
        let start = SceneTransform {
            scale: [2.0, 1.0, 1.0],
            ..SceneTransform::default()
        };
        assert_eq!(scale(start, 0, 1.5).scale, [3.0, 1.0, 1.0]);
        assert!(scale(start, 0, -10.0).scale[0] > 0.0);
        assert!(scale(start, 0, 0.0).scale[0] >= MIN_SCALE - 1e-6);
    }

    fn target(id: &str, start: SceneTransform) -> DragTarget {
        DragTarget {
            id: id.to_owned(),
            start,
            parent_world: Mat4::IDENTITY,
            parent_rotation: Quat::IDENTITY,
            view_position: Vec3::from_array(start.position.to_array()),
        }
    }

    trait Single {
        fn single(self) -> SceneTransform;
    }

    impl Single for Option<Vec<(String, SceneTransform)>> {
        fn single(self) -> SceneTransform {
            let mut results = self.unwrap();
            assert_eq!(results.len(), 1);
            results.remove(0).1
        }
    }

    fn begin_axis(
        tool: GizmoTool,
        i: usize,
        ray: Ray,
        (origin, axis): (Vec3, Vec3),
        length: f32,
        targets: Vec<DragTarget>,
    ) -> Option<GizmoDrag> {
        let mut axes = [Vec3::X, Vec3::Y, Vec3::Z];
        axes[i] = axis;
        GizmoDrag::begin(
            tool,
            GizmoHandle::Axis(i),
            ray,
            ViewOrigin::Absolute,
            GizmoFrame {
                origin,
                axes,
                length,
            },
            Vec3::X,
            targets,
        )
    }

    fn drag(tool: GizmoTool, axis: Vec3, ray: Ray) -> GizmoDrag {
        let targets = vec![target("a", SceneTransform::default())];
        begin_axis(tool, 0, ray, (Vec3::ZERO, axis), 2.0, targets).unwrap()
    }

    #[test]
    fn move_drag_follows_the_cursor_relative_to_the_grab_point() {
        let drag = drag(GizmoTool::Move, Vec3::X, ray_at(1.0));
        let moved = drag.update(ray_at(4.0), None).single();
        assert!((moved.position.to_array()[0] - 3.0).abs() < 1e-4);
        assert_eq!(
            drag.update(ray_at(1.0), None).single().position,
            [0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn scale_drag_converts_handle_lengths_to_a_factor() {
        let drag = drag(GizmoTool::Scale, Vec3::X, ray_at(1.0));
        let scaled = drag.update(ray_at(3.0), None).single();
        assert!((scaled.scale[0] - 2.0).abs() < 1e-4);
    }

    #[test]
    fn rotate_drag_turns_by_the_cursor_angle() {
        let grab = Ray {
            origin: Vec3::new(1.0, 0.0, 10.0),
            direction: Vec3::NEG_Z,
        };
        let turned = Ray {
            origin: Vec3::new(0.0, 1.0, 10.0),
            direction: Vec3::NEG_Z,
        };
        let drag = drag(GizmoTool::Rotate, Vec3::Z, grab);
        let result = drag.update(turned, None).single();
        assert!((result.rotation[2] - 90.0).abs() < 1e-2);
    }

    fn exact(x: f64, y: f64) -> ScenePosition {
        engine_scene::WorldPosition::from_meters([x, y, 0.0])
            .unwrap()
            .into()
    }

    fn placed(position: ScenePosition) -> SceneTransform {
        SceneTransform {
            position,
            ..SceneTransform::default()
        }
    }

    /// Позиция после записи сцены в файл и чтения обратно.
    fn reloaded(position: ScenePosition) -> ScenePosition {
        let text = "[[objects]]\nid='camera'\n[objects.camera]\n";
        let mut document = engine_scene::SceneDocument::parse("gizmo.rvescene", text).unwrap();
        document.objects[0].transform.position = position;
        let text = document.to_toml().unwrap();
        assert_eq!(text.contains("position_parts"), position.needs_parts());
        let document = engine_scene::SceneDocument::parse("gizmo.rvescene", &text).unwrap();
        document.objects[0].transform.position
    }

    #[test]
    fn moves_are_stored_like_in_the_inspector_without_rounding_to_f32() {
        let moved = |start: ScenePosition, delta: f32| {
            translate(placed(start), Mat4::IDENTITY, Vec3::X * delta)
                .unwrap()
                .position
        };
        let near = moved([600.1, 0.0, 0.0].into(), 0.1);
        assert!(near.needs_parts());
        assert_eq!(near, exact(f64::from(600.1_f32) + f64::from(0.1_f32), 0.0));
        let far = moved([10_000_000.0, 0.0, 0.0].into(), 0.01);
        assert!(far.needs_parts());
        assert_eq!(far, exact(10_000_000.01, 0.0));
        let plain = moved([600.25, 0.0, 0.0].into(), 0.25);
        assert_eq!(plain, [600.5, 0.0, 0.0]);
        for position in [near, far, plain] {
            assert_eq!(reloaded(position), position);
        }
    }

    #[test]
    fn precise_positions_survive_moves_rotation_scale_and_zero_shift() {
        let start = placed(exact(10_000_000.01, 600.1));
        let moved = translate(start, Mat4::IDENTITY, Vec3::X * 0.25).unwrap();
        assert_eq!(moved.position, exact(10_000_000.26, 600.1));
        assert_eq!(
            translate(start, Mat4::IDENTITY, Vec3::ZERO),
            Some(start),
            "нулевой сдвиг"
        );
        let rotated = rotate(start, Mat4::IDENTITY, Quat::from_rotation_y(1.0));
        assert_eq!(rotated.position, start.position);
        assert_eq!(scale(start, 0, 2.0).position, start.position);
    }

    #[test]
    fn moves_along_a_rotated_parent_axis_keep_the_other_axes_exact() {
        let rotation = Quat::from_euler(EulerRot::YXZ, 0.53, -0.49, 0.33);
        let parent = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 0.5, 3.0),
            rotation,
            Vec3::new(10_000_000.0, 0.0, 0.0),
        );
        let start = SceneTransform {
            position: [600.1, 700.3, -900.7].into(),
            ..SceneTransform::default()
        };
        let before = start.position.exact().unwrap().parts();
        for axis in 0..3 {
            let direction = rotation * [Vec3::X, Vec3::Y, Vec3::Z][axis];
            let moved = translate(start, parent, direction * 0.01).unwrap();
            let after = moved.position.exact().unwrap().parts();
            for other in (0..3).filter(|other| *other != axis) {
                assert_eq!(after.0[other], before.0[other]);
                assert_eq!(after.1[other], before.1[other]);
            }
            assert_ne!(after.1[axis], before.1[axis]);
        }
        // Нулевой масштаб родителя не переводит смещение в локальное: прежняя поза остаётся.
        assert_eq!(translate(start, Mat4::ZERO, Vec3::X), None);
    }

    #[test]
    fn a_small_shift_survives_a_huge_one_along_another_axis() {
        let start = placed(exact(10_000_000.01, 600.1));
        for parent in [Mat4::IDENTITY, Mat4::from_rotation_y(FRAC_PI_2)] {
            for sign in [1.0, -1.0] {
                let delta = Vec3::new(100_000.0 * sign, 0.01, 0.0);
                let moved = translate(start, parent, delta).unwrap().position;
                let (moved, before) = (
                    moved.exact().unwrap().to_meters(),
                    start.position.exact().unwrap().to_meters(),
                );
                assert!((moved[1] - before[1] - 0.01).abs() < 1e-4, "{moved:?}");
                // Поворот родителя на 90° уводит большой сдвиг в ось Z и не трогает X.
                let still = if parent == Mat4::IDENTITY { 2 } else { 0 };
                assert_eq!(moved[still], before[still]);
            }
        }
    }

    #[test]
    fn a_right_angle_axis_does_not_leak_into_the_other_axes() {
        let rotation = Quat::from_rotation_z(FRAC_PI_2);
        let frame = GizmoFrame {
            origin: Vec3::ZERO,
            axes: [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| rotation * axis),
            length: 1.0,
        };
        let ray = |y: f32| Ray {
            origin: Vec3::new(0.0, y, 10.0),
            direction: Vec3::NEG_Z,
        };
        let start = placed(exact(0.1, 600.1));
        let drag = GizmoDrag::begin(
            GizmoTool::Move,
            GizmoHandle::Axis(0),
            ray(0.0),
            ViewOrigin::Absolute,
            frame,
            Vec3::X,
            vec![target("a", start)],
        )
        .unwrap();
        let moved = drag.update(ray(400.0), None).single().position;
        let (after, before) = (moved.exact().unwrap(), start.position.exact().unwrap());
        assert_eq!(after.to_meters()[0], before.to_meters()[0]);
        assert!((after.to_meters()[1] - 1000.1).abs() < 1e-3);
    }

    #[test]
    fn a_move_past_the_world_edge_changes_nothing_in_the_whole_group() {
        let at = |sector: i32, offset: f32| {
            WorldPosition::from_parts([sector, 9766, 0], [offset, -383.99, 0.0]).unwrap()
        };
        for (edge, inward) in [(at(i32::MAX, 511.75), -0.5), (at(i32::MIN, -511.75), 0.5)] {
            let start = placed(edge.into());
            assert_eq!(translate(start, Mat4::IDENTITY, Vec3::X * -inward), None);
            let moved = translate(start, Mat4::IDENTITY, Vec3::X * inward).unwrap();
            assert_eq!(moved.position.exact().unwrap().parts().1[1], -383.99);

            let frame = GizmoFrame {
                origin: Vec3::ZERO,
                axes: [Vec3::X, Vec3::Y, Vec3::Z],
                length: 1.0,
            };
            let drag = GizmoDrag::begin(
                GizmoTool::Move,
                GizmoHandle::Axis(0),
                ray_at(0.0),
                ViewOrigin::Absolute,
                frame,
                Vec3::X,
                vec![
                    target("free", placed(exact(1.0, 0.0))),
                    target("edge", start),
                ],
            )
            .unwrap();
            assert!(drag.update(ray_at(-inward), None).is_none());
            assert_eq!(drag.update(ray_at(inward), None).unwrap().len(), 2);
        }
        // Неточная старая позиция складывается в `f32`, но не становится нечисловой.
        let legacy = placed([1e20, 1.0, 0.0].into());
        let moved = translate(legacy, Mat4::IDENTITY, Vec3::Y).unwrap();
        assert_eq!(moved.position, [1e20, 2.0, 0.0]);
        let huge = placed([f32::MAX, 0.0, 0.0].into());
        assert_eq!(translate(huge, Mat4::IDENTITY, Vec3::X * f32::MAX), None);
    }

    #[test]
    fn a_drag_continues_in_its_own_view_after_the_camera_changes_sector() {
        let point = |x: f64| engine_scene::WorldPoint::default().translated([x, 0.0, 0.0]);
        let origin = |x: f64| ViewOrigin::around(point(x).exact().unwrap());
        let (left, right) = (origin(511.0), origin(513.0));
        let ray = |view: ViewOrigin, x: f64| Ray {
            origin: Vec3::from_array(point(x).in_view(view).unwrap()) + Vec3::Z * 10.0,
            direction: Vec3::NEG_Z,
        };
        let start = placed(exact(511.99, 0.0));
        let frame = GizmoFrame {
            origin: Vec3::X * 511.99,
            axes: [Vec3::X, Vec3::Y, Vec3::Z],
            length: 1.0,
        };
        let drag = GizmoDrag::begin(
            GizmoTool::Move,
            GizmoHandle::Axis(0),
            ray(left, 512.5),
            left,
            frame,
            Vec3::X,
            vec![target("a", start)],
        )
        .unwrap();
        for view in [left, right] {
            let ray = drag.ray_from(ray(view, 512.52), view).unwrap();
            let moved = drag.update(ray, None).single();
            let x = moved.position.exact().unwrap().to_meters()[0];
            assert!((x - 512.01).abs() < 1e-4, "{x}");
        }
        let shown = drag.frame_in(right).unwrap();
        assert!((shown.origin.x - (511.99 - 1024.0)).abs() < 1e-4);
    }

    #[test]
    fn snapped_move_advances_in_whole_steps_from_the_grab_point() {
        let snap = SnapSettings::default();
        let drag = drag(GizmoTool::Move, Vec3::X, ray_at(1.1));
        let step = Some(snap.step(GizmoTool::Move));
        let moved = drag.update(ray_at(1.1 + 1.3), step).single();
        assert!(
            (moved.position.to_array()[0] - 1.5).abs() < 1e-4,
            "{:?}",
            moved.position
        );
        let back = drag.update(ray_at(1.1 - 0.2), step).single();
        assert_eq!(back.position.to_array()[0], 0.0);
    }

    #[test]
    fn snapped_rotation_turns_by_whole_steps_in_local_and_global_space() {
        let snap = SnapSettings::default();
        let grab = Ray {
            origin: Vec3::new(1.0, 0.0, 10.0),
            direction: Vec3::NEG_Z,
        };
        // 40° от точки захвата превращаются в 45° при шаге 15°.
        let angle = 40_f32.to_radians();
        let turned = Ray {
            origin: Vec3::new(angle.cos(), angle.sin(), 10.0),
            direction: Vec3::NEG_Z,
        };
        let step = Some(snap.step(GizmoTool::Rotate));
        let global = drag(GizmoTool::Rotate, Vec3::Z, grab);
        let result = global.update(turned, step).single();
        assert!(
            (result.rotation[2] - 45.0).abs() < 1e-2,
            "{:?}",
            result.rotation
        );

        // Local: ось гизмо — повёрнутая ось объекта, шаг считается вокруг неё же.
        let start = SceneTransform {
            rotation: [0.0, 0.0, 10.0],
            ..SceneTransform::default()
        };
        let local = begin_axis(
            GizmoTool::Rotate,
            2,
            grab,
            (Vec3::ZERO, Vec3::Z),
            2.0,
            vec![target("a", start)],
        )
        .unwrap();
        let result = local.update(turned, step).single();
        assert!(
            (result.rotation[2] - 55.0).abs() < 1e-2,
            "{:?}",
            result.rotation
        );
    }

    #[test]
    fn snapped_scale_lands_on_multiples_of_the_step_and_never_reaches_zero() {
        let step = Some(SnapSettings::default().step(GizmoTool::Scale));
        let drag = drag(GizmoTool::Scale, Vec3::X, ray_at(1.0));
        let scaled = drag.update(ray_at(3.13), step).single();
        assert!((scaled.scale[0] - 2.1).abs() < 1e-4, "{:?}", scaled.scale);
        let tiny = drag.update(ray_at(-0.95), step).single();
        assert!((tiny.scale[0] - 0.1).abs() < 1e-4, "{:?}", tiny.scale);
        assert_eq!(snap(0.37, Some(0.0)), 0.37);
    }

    #[test]
    fn dragging_an_axis_pointing_at_the_camera_cannot_start() {
        let started = begin_axis(
            GizmoTool::Move,
            2,
            ray_at(0.0),
            (Vec3::ZERO, Vec3::Z),
            1.0,
            vec![target("a", SceneTransform::default())],
        );
        assert!(started.is_none());
    }

    fn at(x: f32, y: f32) -> SceneTransform {
        SceneTransform {
            position: [x, y, 0.0].into(),
            ..SceneTransform::default()
        }
    }

    fn group_drag(tool: GizmoTool, axis_index: usize, axis: Vec3, grab: Ray) -> GizmoDrag {
        // Центр гизмо — среднее положение группы.
        let targets = vec![target("left", at(-2.0, 0.0)), target("right", at(2.0, 0.0))];
        begin_axis(tool, axis_index, grab, (Vec3::ZERO, axis), 2.0, targets).unwrap()
    }

    #[test]
    fn group_move_shifts_every_object_by_the_same_world_delta() {
        let drag = group_drag(
            GizmoTool::Move,
            1,
            Vec3::Y,
            Ray {
                origin: Vec3::new(0.0, 1.0, 10.0),
                direction: Vec3::NEG_Z,
            },
        );
        let moved = drag
            .update(
                Ray {
                    origin: Vec3::new(0.0, 4.0, 10.0),
                    direction: Vec3::NEG_Z,
                },
                None,
            )
            .unwrap();
        assert_eq!(moved[0].0, "left");
        assert_near(
            Vec3::from_array(moved[0].1.position.to_array()),
            Vec3::new(-2.0, 3.0, 0.0),
        );
        assert_near(
            Vec3::from_array(moved[1].1.position.to_array()),
            Vec3::new(2.0, 3.0, 0.0),
        );
    }

    #[test]
    fn group_rotation_turns_positions_around_the_gizmo_center() {
        let grab = Ray {
            origin: Vec3::new(1.0, 0.0, 10.0),
            direction: Vec3::NEG_Z,
        };
        let turned = Ray {
            origin: Vec3::new(0.0, 1.0, 10.0),
            direction: Vec3::NEG_Z,
        };
        let rotated = group_drag(GizmoTool::Rotate, 2, Vec3::Z, grab)
            .update(turned, None)
            .unwrap();
        // Поворот на 90° вокруг Z переводит (-2, 0) в (0, -2), а (2, 0) — в (0, 2).
        assert_near(
            Vec3::from_array(rotated[0].1.position.to_array()),
            Vec3::new(0.0, -2.0, 0.0),
        );
        assert_near(
            Vec3::from_array(rotated[1].1.position.to_array()),
            Vec3::new(0.0, 2.0, 0.0),
        );
        for (_, transform) in &rotated {
            assert!((transform.rotation[2] - 90.0).abs() < 1e-2);
        }
    }

    #[test]
    fn group_scale_stretches_scales_and_positions_from_the_gizmo_center() {
        let scaled = group_drag(GizmoTool::Scale, 0, Vec3::X, ray_at(1.0))
            .update(ray_at(3.0), None)
            .unwrap();
        for ((_, transform), x) in scaled.iter().zip([-4.0, 4.0]) {
            assert_near(Vec3::from_array(transform.scale), Vec3::new(2.0, 1.0, 1.0));
            assert_near(
                Vec3::from_array(transform.position.to_array()),
                Vec3::new(x, 0.0, 0.0),
            );
        }
        // Поперёк оси положения не меняются.
        let across = group_drag(GizmoTool::Scale, 1, Vec3::Y, ray_at_y(1.0))
            .update(ray_at_y(3.0), None)
            .unwrap();
        for ((_, transform), x) in across.iter().zip([-2.0, 2.0]) {
            assert_near(
                Vec3::from_array(transform.position.to_array()),
                Vec3::new(x, 0.0, 0.0),
            );
        }
    }

    fn ray_at_y(y: f32) -> Ray {
        Ray {
            origin: Vec3::new(0.0, y, 10.0),
            direction: Vec3::NEG_Z,
        }
    }

    fn child_target(id: &str, start: SceneTransform, parent_world: Mat4) -> DragTarget {
        DragTarget {
            id: id.to_owned(),
            start,
            parent_world,
            parent_rotation: parent_world.to_scale_rotation_translation().1,
            view_position: world_matrix(start, parent_world).w_axis.truncate(),
        }
    }

    fn scale_group(handle: GizmoHandle, origin: Vec3, targets: Vec<DragTarget>) -> GizmoDrag {
        let frame = GizmoFrame {
            origin,
            axes: [Vec3::X, Vec3::Y, Vec3::Z],
            length: 2.0,
        };
        GizmoDrag::begin(
            GizmoTool::Scale,
            handle,
            ray_at(origin.x),
            ViewOrigin::Absolute,
            frame,
            Vec3::X,
            targets,
        )
        .unwrap()
    }

    /// Точный результат: растяжение мира вокруг `pivot`, применённое к мировой матрице.
    fn stretched(world: Mat4, pivot: Vec3, scale: Vec3) -> Mat4 {
        Mat4::from_translation(pivot)
            * Mat4::from_scale(scale)
            * Mat4::from_translation(-pivot)
            * world
    }

    #[test]
    fn group_scale_is_exact_under_different_rotated_and_scaled_parents() {
        let quarter = std::f32::consts::FRAC_PI_2;
        let parents = [
            // Неравномерный масштаб и поворот на 90°: ось X мира — локальная ось Y ребёнка.
            Mat4::from_scale_rotation_translation(
                Vec3::new(2.0, 0.5, 3.0),
                Quat::from_rotation_z(quarter),
                Vec3::new(5.0, 1.0, 0.0),
            ),
            Mat4::from_scale_rotation_translation(
                Vec3::new(1.0, 4.0, 2.0),
                Quat::IDENTITY,
                Vec3::new(-3.0, 2.0, 1.0),
            ),
        ];
        let start = SceneTransform {
            position: [1.0, -2.0, 0.5].into(),
            scale: [1.5, -2.0, 0.5],
            ..SceneTransform::default()
        };
        let targets = parents.map(|parent| child_target("t", start, parent));
        let pivot = (targets[0].view_position + targets[1].view_position) / 2.0;
        for (handle, scale) in [
            (GizmoHandle::Axis(0), Vec3::new(2.0, 1.0, 1.0)),
            (GizmoHandle::Uniform, Vec3::splat(2.0)),
        ] {
            let poses = scale_group(handle, pivot, targets.to_vec())
                .update(ray_at(pivot.x + 2.0), None)
                .unwrap();
            for ((_, pose), parent) in poses.iter().zip(parents) {
                let expected = stretched(world_matrix(start, parent), pivot, scale);
                let actual = world_matrix(*pose, parent);
                assert!(actual.abs_diff_eq(expected, 1e-3), "{actual} != {expected}");
            }
        }
    }

    #[test]
    fn group_axis_scale_with_shear_keeps_exact_positions_and_uses_the_own_axis() {
        let start = SceneTransform {
            position: [3.0, 1.0, 0.0].into(),
            rotation: [0.0, 0.0, 30.0],
            ..SceneTransform::default()
        };
        let parent = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 1.0, 1.0),
            Quat::from_rotation_z(0.4),
            Vec3::ZERO,
        );
        let targets = vec![child_target("a", start, parent), target("b", at(0.0, 0.0))];
        let pivot = targets[0].view_position / 2.0;
        let poses = scale_group(GizmoHandle::Axis(0), pivot, targets)
            .update(ray_at(pivot.x + 2.0), None)
            .unwrap();
        let pose = poses[0].1;
        assert_eq!(pose.rotation, start.rotation);
        assert_near(Vec3::from_array(pose.scale), Vec3::new(2.0, 1.0, 1.0));
        let expected = stretched(world_matrix(start, parent), pivot, Vec3::new(2.0, 1.0, 1.0));
        assert_near(
            world_matrix(pose, parent).w_axis.truncate(),
            expected.w_axis.truncate(),
        );
    }

    #[test]
    fn snapped_group_axis_scale_uses_one_factor_and_stops_before_zero() {
        let mut small = at(-2.0, 0.0);
        small.scale = [0.5, 1.0, 1.0];
        let mut large = at(2.0, 0.0);
        large.scale = [3.0, 1.0, 1.0];
        let starts = [small, large];
        let targets = vec![target("a", small), target("b", large)];
        let drag = scale_group(GizmoHandle::Axis(0), Vec3::ZERO, targets);
        for (x, factor) in [(1.13, 1.6), (-99.0, 0.002), (0.0, 1.0)] {
            let poses = drag.update(ray_at(x), Some(0.2)).unwrap();
            for ((_, pose), start) in poses.iter().zip(starts) {
                assert!((pose.scale[0] - start.scale[0] * factor).abs() < 1e-4);
                assert!(
                    (pose.position.to_array()[0] - start.position.to_array()[0] * factor).abs()
                        < 1e-4
                );
            }
            let shown = drag.display_scales(ray_at(x), Some(0.2), "a");
            assert!((shown[0] - factor).abs() < 1e-4);
        }
    }

    #[test]
    fn uniform_scale_uses_one_signed_proportion_even_with_snap_or_group_clamping() {
        let a = SceneTransform {
            scale: [2.0, -3.0, 4.0],
            ..Default::default()
        };
        let b = SceneTransform {
            scale: [0.02, 1.0, 5.0],
            ..Default::default()
        };
        let frame = GizmoFrame {
            origin: Vec3::ZERO,
            axes: [Vec3::X, Vec3::Y, Vec3::Z],
            length: 2.0,
        };
        let drag = GizmoDrag::begin(
            GizmoTool::Scale,
            GizmoHandle::Uniform,
            ray_at(0.0),
            ViewOrigin::Absolute,
            frame,
            Vec3::X,
            vec![target("a", a), target("b", b)],
        )
        .unwrap();
        for (x, expected) in [(1.13, 1.6), (-99.0, 0.05), (0.0, 1.0)] {
            let poses = drag.update(ray_at(x), Some(0.2)).unwrap();
            for ((_, pose), start) in poses.iter().zip([a, b]) {
                assert_near(
                    Vec3::from_array(pose.scale),
                    Vec3::from_array(start.scale) * expected,
                );
                assert_eq!(pose.position, start.position);
            }
            assert_near(
                Vec3::from_array(drag.display_scales(ray_at(x), Some(0.2), "a")),
                Vec3::splat(expected),
            );
        }
    }
}
