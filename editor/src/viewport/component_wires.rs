//! Нередактируемые каркасы компонентов в панели Scene.
use crate::viewport::colliders::Segment;
use engine_scene::ProjectionSettings;
use glam::{Mat4, Vec2, Vec3};

const STEPS: usize = 24;

struct Basis {
    origin: Vec3,
    front: Vec3,
    right: Vec3,
    up: Vec3,
}

impl Basis {
    fn new(world: Mat4) -> Option<Self> {
        let origin = world.w_axis.truncate();
        let front = world.transform_vector3(Vec3::NEG_Z).try_normalize()?;
        let right = front
            .cross(world.transform_vector3(Vec3::Y))
            .try_normalize()
            .or_else(|| {
                front
                    .cross(if front.y.abs() > 0.9 {
                        Vec3::X
                    } else {
                        Vec3::Y
                    })
                    .try_normalize()
            })?;
        origin.is_finite().then_some(Self {
            origin,
            front,
            right,
            up: right.cross(front),
        })
    }

    fn quad(&self, distance: f32, x: f32, y: f32) -> [Vec3; 4] {
        let c = self.origin + self.front * distance;
        [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| c + self.right * x + self.up * y)
    }
}

fn loop_edges(points: &[Vec3], out: &mut Vec<Segment>) {
    out.extend((0..points.len()).map(|i| [points[i], points[(i + 1) % points.len()]]));
}

fn circle(center: Vec3, a: Vec3, b: Vec3, radius: f32) -> [Vec3; STEPS] {
    std::array::from_fn(|i| {
        let (s, c) = (std::f32::consts::TAU * i as f32 / STEPS as f32).sin_cos();
        center + (a * c + b * s) * radius
    })
}

pub fn camera(
    world: Mat4,
    settings: ProjectionSettings,
    aspect: f32,
    selected: bool,
) -> Vec<Segment> {
    let Some(b) = Basis::new(world) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let back = b.quad(-0.20, 0.25, 0.15);
    let front = b.quad(0.0, 0.25, 0.15);
    loop_edges(&back, &mut out);
    loop_edges(&front, &mut out);
    out.extend(back.into_iter().zip(front).map(|(a, b)| [a, b]));
    if selected
        && aspect.is_finite()
        && aspect > 0.0
        && settings.near > 0.0
        && settings.far > settings.near
    {
        let tangent = (settings.fov_deg.to_radians() * 0.5).tan();
        if tangent.is_finite() && tangent > 0.0 {
            let x = tangent * aspect.max(1.0);
            let y = tangent / aspect.min(1.0);
            let plane = |d| b.quad(d, d * x, d * y);
            let near = plane(settings.near);
            let far = plane(settings.far);
            loop_edges(&near, &mut out);
            loop_edges(&far, &mut out);
            out.extend(near.into_iter().zip(far).map(|(a, b)| [a, b]));
        }
    }
    out
}

pub fn directional(world: Mat4, selected: bool) -> Vec<Segment> {
    let Some(b) = Basis::new(world) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let points = circle(b.origin, b.right, b.up, 0.17);
    loop_edges(&points, &mut out);
    out.extend((0..STEPS).step_by(3).map(|i| {
        [
            b.origin + (points[i] - b.origin) * 1.3,
            b.origin + (points[i] - b.origin) * 1.85,
        ]
    }));
    for offset in if selected {
        &[-0.24_f32, 0.0, 0.24][..]
    } else {
        &[0.0][..]
    } {
        let start = b.origin + b.right * *offset;
        let tip = start + b.front * if selected { 1.0 } else { 0.44 };
        out.extend([
            [start, tip],
            [tip, tip - b.front * 0.12 + b.up * 0.07],
            [tip, tip - b.front * 0.12 - b.up * 0.07],
        ]);
    }
    out
}

pub fn probe(
    world: Mat4,
    probe: engine_scene::ReflectionProbeComponent,
    inner: bool,
) -> Vec<Segment> {
    use engine_scene::ReflectionProbeComponent::{Box, Sphere};
    let inset = |blend| if inner { blend } else { 0.0 };
    match probe {
        Box {
            mut size,
            blend_distance,
        } => {
            for (side, axis) in size
                .iter_mut()
                .zip([world.x_axis, world.y_axis, world.z_axis])
            {
                *side -= 2.0 * inset(blend_distance) / axis.truncate().length();
                if !side.is_finite() || *side <= 0.0 {
                    return Vec::new();
                }
            }
            fog(world, size)
        }
        Sphere {
            radius,
            blend_distance,
        } => {
            let radius = radius * world.x_axis.truncate().length() - inset(blend_distance);
            let mut out = Vec::new();
            if radius.is_finite() && radius > 0.0 {
                for (a, b) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                    loop_edges(&circle(world.w_axis.truncate(), a, b, radius), &mut out);
                }
            }
            out
        }
    }
}

pub fn point(world: Mat4, range: f32, selected: bool) -> Vec<Segment> {
    let origin = world.w_axis.truncate();
    let mut out = Vec::new();
    if origin.is_finite() {
        for r in [
            Some(0.16),
            (selected && range.is_finite() && range > 0.0).then_some(range),
        ]
        .into_iter()
        .flatten()
        {
            for (a, b) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                loop_edges(&circle(origin, a, b, r), &mut out);
            }
        }
    }
    out
}

/// Угол луча проектора в градусах с тем же пределом, что в рендере и карте теней.
pub fn projector_angle(degrees: f32) -> f32 {
    degrees.min((engine_scene::light::SPOT_SHADOW_MAX_FOV * 0.5).to_degrees())
}

/// Луч spot-света: конус или, если задано `rect_aspect`, пирамида с прямоугольником таких
/// пропорций, вписанным в окружность конуса.
pub fn spot(
    world: Mat4,
    range: f32,
    inner: f32,
    outer: f32,
    rect_aspect: Option<f32>,
    selected: bool,
) -> Vec<Segment> {
    let Some(b) = Basis::new(world) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (angle, r) in [(outer, 0.37), (outer, range), (inner, range)]
        .into_iter()
        .take(if selected && inner < outer {
            3
        } else if selected {
            2
        } else {
            1
        })
    {
        if !r.is_finite() || r <= 0.0 || !angle.is_finite() || !(0.0..90.0).contains(&angle) {
            continue;
        }
        // Runtime range is measured from the light position, not along its axis.
        let (s, c) = angle.to_radians().sin_cos();
        let points = match rect_aspect {
            Some(aspect) => {
                let corner = Vec2::new(aspect, 1.0).normalize() * (r * s);
                b.quad(r * c, corner.x, corner.y).to_vec()
            }
            None => circle(b.origin + b.front * (r * c), b.right, b.up, r * s).to_vec(),
        };
        loop_edges(&points, &mut out);
        out.extend(
            points
                .iter()
                .step_by(points.len() / 4)
                .map(|p| [b.origin, *p]),
        );
    }
    out
}

/// Границы объёма тумана; поворот и масштаб объекта действуют на бокс.
pub fn fog(world: Mat4, size: [f32; 3]) -> Vec<Segment> {
    let half = Vec3::from(size) * 0.5;
    let corner = |x: f32, y: f32, z: f32| world.transform_point3(half * Vec3::new(x, y, z));
    let ring =
        |y| [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, z)| corner(x, y, z));
    let (bottom, top) = (ring(-1.0), ring(1.0));
    let mut out = Vec::new();
    loop_edges(&bottom, &mut out);
    loop_edges(&top, &mut out);
    out.extend(bottom.into_iter().zip(top).map(|(a, b)| [a, b]));
    out
}

pub fn decal(world: Mat4, size: [f32; 3]) -> Vec<Segment> {
    let mut edges = fog(world, size);
    let point = |x, z| world.transform_point3(Vec3::new(x * size[0], 0.0, z * size[2]));
    let tip = point(0.0, -0.75);
    edges.extend([
        [point(0.0, 0.0), tip],
        [tip, point(-0.1, -0.6)],
        [tip, point(0.1, -0.6)],
    ]);
    edges
}

/// Отрезок рождения частиц вдоль локальной X и направление вылета (+Y) из его центра.
pub fn particle_segment(world: Mat4, length: f32) -> Vec<Segment> {
    let end = |side: f32| world.transform_point3(Vec3::X * (length * 0.5 * side));
    let center = world.w_axis.truncate();
    let mut out = vec![[end(-1.0), end(1.0)]];
    if let Some(up) = world.transform_vector3(Vec3::Y).try_normalize() {
        out.push([center, center + up * 0.5]);
    }
    out
}

/// Линия между точками клинка следа.
pub fn blade(world: Mat4, start: [f32; 3], end: [f32; 3]) -> Vec<Segment> {
    vec![[start, end].map(|point| world.transform_point3(Vec3::from_array(point)))]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_blend_uses_world_units_for_both_shapes() {
        use engine_scene::ReflectionProbeComponent::{Box, Sphere};
        let world = Mat4::from_scale(Vec3::new(2., 1., 1.));
        let bounds = Box {
            size: [2., 4., 6.],
            blend_distance: 0.5,
        };
        let inner = probe(world, bounds, true);
        assert_eq!(inner.len(), 12);
        assert_eq!(
            inner.iter().flatten().copied().reduce(Vec3::max),
            Some(Vec3::new(1.5, 1.5, 2.5))
        );
        let sphere = Sphere {
            radius: 2.,
            blend_distance: 0.5,
        };
        let rings = probe(Mat4::from_scale(Vec3::splat(2.)), sphere, true);
        assert_eq!(rings.len(), 3 * STEPS);
        assert!(
            rings
                .iter()
                .flatten()
                .all(|v| (v.length() - 3.5).abs() < 1e-5)
        );
    }

    #[test]
    fn particle_segment_follows_the_object_axes() {
        let world = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0))
            * Mat4::from_scale(Vec3::new(3.0, 2.0, 1.0));
        let segments = particle_segment(world, 2.0);
        assert_eq!(
            segments[0],
            [Vec3::new(-2.0, 2.0, 3.0), Vec3::new(4.0, 2.0, 3.0)]
        );
        assert_eq!(
            segments[1],
            [Vec3::new(1.0, 2.0, 3.0), Vec3::new(1.0, 2.5, 3.0)]
        );
    }

    #[test]
    fn decal_box_and_arrow_follow_parent_scale_and_rotation() {
        let world = Mat4::from_scale(Vec3::new(2., 1., 3.))
            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let edges = decal(world, [2., 4., 6.]);
        assert_eq!(edges.len(), 15);
        assert!(edges[0][0].abs_diff_eq(Vec3::new(-6., -2., 3.), 0.001));
        assert!(edges[12][1].abs_diff_eq(Vec3::new(-9., 0., 0.), 0.001));
    }

    #[test]
    fn fog_box_has_twelve_edges_that_follow_scale_and_position() {
        let world = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0))
            * Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
        let edges = fog(world, [2.0, 4.0, 6.0]);
        assert_eq!(edges.len(), 12);
        let points = || edges.iter().flatten().copied();
        assert_eq!(points().reduce(Vec3::min), Some(Vec3::new(-1.0, 0.0, 0.0)));
        assert_eq!(points().reduce(Vec3::max), Some(Vec3::new(3.0, 4.0, 6.0)));
    }

    #[test]
    fn selected_camera_uses_the_full_projection_in_portrait_and_landscape() {
        let settings = ProjectionSettings {
            near: 0.25,
            far: 275.0,
            fov_deg: 90.0,
        };
        for (aspect, x, y) in [(2.0, 550.0, 275.0), (0.5, 275.0, 550.0)] {
            let edges = camera(Mat4::IDENTITY, settings, aspect, true);
            assert_eq!(edges[12][0].z, -0.25);
            assert!(edges[16][0].abs_diff_eq(Vec3::new(-x, -y, -275.0), 0.001));
            assert_eq!(camera(Mat4::IDENTITY, settings, aspect, false).len(), 12);
        }
    }

    #[test]
    fn wire_shapes_follow_projection_range_and_forward() {
        let m = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let camera = camera(m, ProjectionSettings::default(), 2.0, true);
        assert_eq!(camera.len(), 24);
        let corners = camera[16];
        assert!(corners.iter().all(|p| p.x < -1.0));
        let wire = directional(m, true);
        assert!(wire[32][1].x < wire[32][0].x);
        let sphere = point(m, 10.0, true);
        assert!(
            sphere[72..]
                .iter()
                .flatten()
                .all(|p| (p.length() - 10.0).abs() < 1e-5)
        );
        let cone = spot(m, 10.0, 20.0, 30.0, None, true);
        assert_eq!(cone.len(), 84);
        assert!((cone[28][0].x + 10.0 * 30_f32.to_radians().cos()).abs() < 1e-5);
        assert!((cone[28][0].length() - 10.0).abs() < 1e-5);
    }

    #[test]
    fn rect_beam_keeps_its_aspect_on_the_cone_circle_and_rolls_with_the_object() {
        let (sin, cos) = 30_f32.to_radians().sin_cos();
        for aspect in [2.0, 1.0, 0.5] {
            let wire = spot(Mat4::IDENTITY, 10.0, 20.0, 30.0, Some(aspect), true);
            assert_eq!(wire.len(), 3 * 8);
            // Второй прямоугольник — внешний на полной дальности, третий — внутренний.
            let corner = wire[8 + 2][0];
            assert!((corner.x / corner.y - aspect).abs() < 1e-4, "{corner}");
            assert!((corner.truncate().length() - 10.0 * sin).abs() < 1e-4);
            assert!((corner.z + 10.0 * cos).abs() < 1e-4);
            let inner = wire[16 + 2][0];
            assert!((inner.x / inner.y - aspect).abs() < 1e-4, "{inner}");
            let radius = 10.0 * 20_f32.to_radians().sin();
            assert!((inner.truncate().length() - radius).abs() < 1e-4);
            assert!(
                wire[8 + 4..16]
                    .iter()
                    .all(|[start, _]| *start == Vec3::ZERO)
            );
        }
        let roll = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let corner = spot(roll, 10.0, 20.0, 30.0, Some(2.0), true)[8 + 2][0];
        assert!((corner.y / -corner.x - 2.0).abs() < 1e-4, "{corner}");
        assert_eq!(spot(roll, 10.0, 20.0, 30.0, Some(2.0), false).len(), 8);
    }

    #[test]
    fn widest_projector_keeps_its_wire() {
        let outer = projector_angle(90.0);
        for (aspect, edges) in [(Some(2.0), 8), (None, 28)] {
            let wire = spot(Mat4::IDENTITY, 10.0, 20.0, outer, aspect, true);
            assert_eq!(wire.len(), 3 * edges);
            assert!(wire.iter().flatten().all(|point| point.z <= 0.0));
            // Обычный конус 90° по-прежнему не рисуется, остаётся внутренний.
            let plain = spot(Mat4::IDENTITY, 10.0, 20.0, 90.0, aspect, true);
            assert_eq!(plain.len(), edges);
        }
        assert_eq!(projector_angle(30.0), 30.0);
    }

    #[test]
    fn rect_beam_uses_the_image_basis_of_the_rendered_projector() {
        for (rotation, scale) in [
            ("20.0, 35.0, 50.0", "1.0, 1.0, 1.0"),
            ("-90.0, 0.0, 30.0", "1.0, 1.0, 1.0"),
            ("20.0, 35.0, 50.0", "-2.0, 3.0, 0.5"),
            ("20.0, 35.0, 50.0", "1.0, -1.0, 1.0"),
        ] {
            let text = format!(
                "[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"beam\"\n\
                 [objects.transform]\nrotation = [{rotation}]\nscale = [{scale}]\n\
                 [objects.spot_light]\n[objects.projector]\nshape = \"rect\"\n"
            );
            let document = engine_scene::SceneDocument::parse("beam.rvescene", &text).unwrap();
            let mut world = engine_scene::World::from_document(&document).unwrap();
            let [
                engine_scene::LocalLightState::Spot {
                    direction,
                    projector: Some(projector),
                    ..
                },
            ] = world.build_frame().0.local_lights[..]
            else {
                panic!("ожидался один проектор");
            };
            let beam = world.handle("beam").unwrap();
            let matrix = world
                .view_matrix(beam, engine_scene::ViewOrigin::default())
                .unwrap();
            let basis = Basis::new(matrix).unwrap();
            assert!(basis.right.abs_diff_eq(projector.right.into(), 1e-4));
            assert!(basis.front.abs_diff_eq(direction.into(), 1e-4));
        }
    }
}
