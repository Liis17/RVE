//! Триангуляция примитивов коллайдера в локальных координатах тела.

use std::f32::consts::{PI, TAU};

use engine_physics::Shape;
use glam::Vec3;

const SEGMENTS: usize = 24;
/// Колец от полюса до экватора.
const RINGS: usize = 6;

/// Замкнутая поверхность бокса, сферы или капсулы. Формы сеток строятся из их вершин отдельно.
pub(crate) fn primitive(shape: &Shape) -> Vec<[Vec3; 3]> {
    match *shape {
        Shape::Box { half_extents } => cuboid(half_extents),
        Shape::Sphere { radius } => capsule(radius, 0.0),
        Shape::Capsule { radius, height } => capsule(radius, height),
        Shape::ConvexHull(_) | Shape::TriMesh(_) | Shape::HeightField(_) => Vec::new(),
    }
}

fn cuboid(half: Vec3) -> Vec<[Vec3; 3]> {
    let mut triangles = Vec::with_capacity(12);
    for axis in 0..3 {
        for side in [-1.0, 1.0] {
            let corner = |u: f32, v: f32| {
                let mut point = Vec3::ZERO;
                point[axis] = side;
                point[(axis + 1) % 3] = u;
                point[(axis + 2) % 3] = v;
                point * half
            };
            let (a, b) = (corner(-1.0, -1.0), corner(1.0, -1.0));
            let (c, d) = (corner(1.0, 1.0), corner(-1.0, 1.0));
            triangles.push([a, b, c]);
            triangles.push([a, c, d]);
        }
    }
    triangles
}

/// `height` — длина цилиндра между полусферами; нулевая высота даёт сферу.
fn capsule(radius: f32, height: f32) -> Vec<[Vec3; 3]> {
    // Кольца сверху вниз; экватор повторяется для верхней и нижней полусферы.
    let rings = (0..=RINGS)
        .map(|ring| (ring, height * 0.5))
        .chain((RINGS..=2 * RINGS).map(|ring| (ring, height * -0.5)))
        .map(|(ring, shift)| {
            let polar = PI * ring as f32 / (2 * RINGS) as f32;
            (radius * polar.sin(), radius * polar.cos() + shift)
        })
        .collect::<Vec<_>>();
    let point = |(radius, y): (f32, f32), segment: usize| {
        let angle = TAU * (segment % SEGMENTS) as f32 / SEGMENTS as f32;
        Vec3::new(radius * angle.cos(), y, radius * angle.sin())
    };
    let mut triangles = Vec::new();
    for pair in rings.windows(2) {
        for segment in 0..SEGMENTS {
            let (a, b) = (point(pair[0], segment), point(pair[0], segment + 1));
            let (c, d) = (point(pair[1], segment), point(pair[1], segment + 1));
            triangles.push([a, b, d]);
            triangles.push([a, d, c]);
        }
    }
    triangles
}
