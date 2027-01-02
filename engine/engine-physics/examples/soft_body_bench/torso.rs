//! Открытая модель размером с персонажа: труба без верха и низа с двумя выступами впереди.
//! Общая для замера и тестов.

use std::f32::consts::TAU;

use super::{RegionInterior, SoftRegion};
use glam::{Quat, Vec2, Vec3};

const RADIUS_X: f32 = 0.17;
pub const RADIUS_Z: f32 = 0.11;
pub const HEIGHT: f32 = 1.7;
const LOBE_HEIGHT: f32 = 1.25;
const LOBE_RADIUS: f32 = 0.065;
/// Радиус шейки: она уже выступа, поэтому между выступами остаётся карман.
const LOBE_NECK: f32 = 0.05;
/// Зазор между выступами.
pub const GAP: f32 = 0.004;

/// Сторона выступа: −1 или 1.
fn lobe_x(side: f32) -> f32 {
    side * (LOBE_RADIUS + GAP * 0.5)
}

fn base_z(x: f32) -> f32 {
    RADIUS_Z * (1.0 - (x / RADIUS_X).powi(2)).max(0.0).sqrt()
}

/// Вершины с шагом `spacing` и треугольники. UV-шов с дублями проходит через середину выступа.
pub fn mesh(spacing: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let columns = (TAU * 0.14 / spacing).ceil() as u32;
    let rows = (HEIGHT / spacing).ceil() as u32;
    let seam = (lobe_x(1.0) / RADIUS_X).acos();
    let mut positions = Vec::new();
    for row in 0..=rows {
        for column in 0..=columns {
            let angle = seam + TAU * (column % columns) as f32 / columns as f32;
            let y = HEIGHT * row as f32 / rows as f32;
            let base = Vec3::new(RADIUS_X * angle.cos(), y, RADIUS_Z * angle.sin());
            positions.push(base + bulge(base));
        }
    }
    let mut triangles = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let a = row * (columns + 1) + column;
            let (b, c, d) = (a + 1, a + columns + 1, a + columns + 2);
            triangles.extend([[a, c, b], [b, c, d]]);
        }
    }
    (positions, triangles)
}

/// Превращает круг шейки на передней стороне в почти полную сферу.
fn bulge(base: Vec3) -> Vec3 {
    if base.z <= 0.0 {
        return Vec3::ZERO;
    }
    let widest = std::f32::consts::PI - (LOBE_NECK / LOBE_RADIUS).asin();
    for side in [-1.0, 1.0] {
        let offset = Vec2::new(base.x - lobe_x(side), base.y - LOBE_HEIGHT);
        let distance = offset.length();
        if distance < LOBE_NECK {
            let angle = widest * distance / LOBE_NECK;
            let sideways = offset.normalize_or_zero() * (LOBE_RADIUS * angle.sin() - distance);
            return sideways.extend(LOBE_RADIUS * (angle.cos() - widest.cos()));
        }
    }
    Vec3::ZERO
}

/// Зоны выступов. Каждый эллипсоид заходит и в соседний выступ.
pub fn regions() -> [SoftRegion; 2] {
    [-1.0, 1.0].map(|side| SoftRegion {
        center: Vec3::new(
            lobe_x(side),
            LOBE_HEIGHT,
            base_z(lobe_x(side)) + (LOBE_RADIUS.powi(2) - LOBE_NECK.powi(2)).sqrt(),
        ),
        rotation: Quat::IDENTITY,
        radii: Vec3::new(0.085, 0.085, 0.095),
        falloff: 0.3,
        interior: RegionInterior::Mesh,
    })
}
