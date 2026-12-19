//! Единое экранное представление для рисования и попадания мышью.

use super::{ACTIVE_COLOR, AXIS_COLORS, distance_to_segment, pointer_ray, to_screen};
use crate::viewport::camera::{Ray, screen_ray};
use crate::viewport::gizmo::{GizmoFrame, GizmoHandle, GizmoTool};
use egui::{Color32, Pos2, Rect, Stroke, Vec2};
use glam::{Mat4, Vec3};

const HIT: f32 = 8.0;
const RING_SEGMENTS: usize = 64;
const CENTER_RADIUS: f32 = 5.0;

#[derive(Clone, Copy)]
pub(super) struct View {
    pub matrix: Mat4,
    pub rect: Rect,
}

impl View {
    fn point(self, p: Vec3) -> Option<Pos2> {
        to_screen(self.matrix, self.rect, p)
    }

    /// Ортографическая накладка только для колец. Противоположные точки всегда
    /// равноудалены от проекции pivot, даже в перспективной Scene и у края экрана.
    fn ring_vector(self, v: Vec3, depth: f32) -> Vec2 {
        let clip = self.matrix * v.extend(0.0);
        egui::vec2(clip.x * self.rect.width(), -clip.y * self.rect.height()) * (0.5 / depth)
    }

    pub fn ray(self, tool: GizmoTool, frame: GizmoFrame, pointer: Pos2) -> Option<Ray> {
        if tool != GizmoTool::Rotate {
            return pointer_ray(self.matrix, self.rect, pointer);
        }
        let center = self.matrix * frame.origin.extend(1.0);
        if center.w <= 1e-5 {
            return None;
        }
        let uv = (pointer - self.rect.min) / self.rect.size();
        let ndc = Vec3::new(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, center.z / center.w);
        let at_depth = self.matrix.inverse().project_point3(ndc);
        let direction = screen_ray(self.matrix, 0.5, 0.5)?.direction;
        let origin = at_depth - direction * frame.length * 4.0;
        origin.is_finite().then_some(Ray { origin, direction })
    }
}

enum Cap {
    Arrow([Pos2; 3]),
    Square(Rect),
}
enum Glyph {
    Shaft { start: Pos2, end: Pos2, cap: Cap },
    Ring(Vec<Pos2>),
    Pad([Pos2; 4]),
    Center(Pos2),
}
struct Part {
    handle: GizmoHandle,
    glyph: Glyph,
}

pub(super) struct Projected(Vec<Part>);

impl Projected {
    pub fn new(tool: GizmoTool, frame: GizmoFrame, scales: [f32; 3], view: View) -> Self {
        let mut parts = Vec::with_capacity(6);
        let Some(center) = view.point(frame.origin) else {
            return Self(parts);
        };
        if tool == GizmoTool::Move {
            // Дальняя площадка рисуется первой; в пересечении попадает верхняя.
            let mut pads = Vec::new();
            for i in 0..3 {
                let (u, v) = frame.tangents(i);
                let corners = [(0.15, 0.15), (0.39, 0.15), (0.39, 0.39), (0.15, 0.39)]
                    .map(|(x, y)| view.point(frame.origin + (u * x + v * y) * frame.length));
                if let [Some(a), Some(b), Some(c), Some(d)] = corners {
                    // Видимая почти с ребра плоскость не перехватывает осевую ручку.
                    let width = (b - a).length().max((d - a).length()).max(1.0);
                    if cross(b - a, d - a).abs() / width < 3.0 {
                        continue;
                    }
                    let middle = frame.origin + (u + v) * (0.27 * frame.length);
                    pads.push((
                        (view.matrix * middle.extend(1.0)).w,
                        Part {
                            handle: GizmoHandle::Plane(i),
                            glyph: Glyph::Pad(if cross(b - a, d - a) > 0.0 {
                                [a, b, c, d]
                            } else {
                                [a, d, c, b]
                            }),
                        },
                    ));
                }
            }
            pads.sort_by(|a, b| b.0.total_cmp(&a.0));
            parts.extend(pads.into_iter().map(|(_, p)| p));
        }
        for (i, axis) in frame.axes.into_iter().enumerate() {
            let glyph = match tool {
                GizmoTool::Rotate => {
                    let depth = (view.matrix * frame.origin.extend(1.0)).w;
                    let (u, v) = frame.tangents(i);
                    let u = view.ring_vector(u * frame.length, depth);
                    let v = view.ring_vector(v * frame.length, depth);
                    let points = (0..=RING_SEGMENTS)
                        .map(|j| {
                            let angle = (j % RING_SEGMENTS) as f32 * std::f32::consts::TAU
                                / RING_SEGMENTS as f32;
                            let (s, c) = angle.sin_cos();
                            center + u * c + v * s
                        })
                        .collect();
                    Glyph::Ring(points)
                }
                GizmoTool::Move | GizmoTool::Scale => {
                    let Some(end) = view.point(frame.origin + axis * (frame.length * scales[i]))
                    else {
                        continue;
                    };
                    let dv = end - center;
                    let len = dv.length();
                    if len < 1.0 {
                        continue;
                    }
                    let direction = dv / len;
                    let cap = if tool == GizmoTool::Scale {
                        Cap::Square(Rect::from_center_size(end, Vec2::splat(9.0)))
                    } else {
                        let h = 13.0_f32.min(len * 0.45);
                        let base = end - direction * h;
                        let half = egui::vec2(-direction.y, direction.x) * (h * 0.42);
                        Cap::Arrow([end, base + half, base - half])
                    };
                    Glyph::Shaft {
                        start: center,
                        end,
                        cap,
                    }
                }
            };
            parts.push(Part {
                handle: GizmoHandle::Axis(i),
                glyph,
            });
        }
        if tool == GizmoTool::Scale {
            parts.push(Part {
                handle: GizmoHandle::Uniform,
                glyph: Glyph::Center(center),
            });
        }
        Self(parts)
    }

    pub fn hit(&self, pointer: Pos2) -> Option<GizmoHandle> {
        // Твёрдая ручка важнее размытого допуска соседней линии. При равенстве
        // сохраняем нарисованную последней (верхнюю) часть.
        let mut best: Option<(u8, f32, GizmoHandle)> = None;
        for part in self.0.iter().rev() {
            let score = match &part.glyph {
                Glyph::Center(p) if p.distance(pointer) <= CENTER_RADIUS + 2.0 => (0, 0.0),
                Glyph::Shaft {
                    cap: Cap::Square(r),
                    ..
                } if r.contains(pointer) => (1, 0.0),
                Glyph::Shaft {
                    cap: Cap::Arrow(pts),
                    ..
                } if inside(pts, pointer) => (1, 0.0),
                Glyph::Pad(pts) if inside(pts, pointer) => (2, 0.0),
                Glyph::Shaft { start, end, .. } => (3, distance_to_segment(pointer, *start, *end)),
                Glyph::Ring(pts) => (
                    3,
                    pts.windows(2)
                        .map(|ab| distance_to_segment(pointer, ab[0], ab[1]))
                        .fold(f32::INFINITY, f32::min),
                ),
                _ => continue,
            };
            if score.1 <= HIT && best.is_none_or(|(rank, dist, _)| score < (rank, dist)) {
                best = Some((score.0, score.1, part.handle));
            }
        }
        best.map(|(_, _, h)| h)
    }

    pub fn paint(&self, painter: &egui::Painter, hover: Option<GizmoHandle>) {
        for part in &self.0 {
            let color = if Some(part.handle) == hover {
                ACTIVE_COLOR
            } else {
                match part.handle {
                    GizmoHandle::Axis(i) | GizmoHandle::Plane(i) => AXIS_COLORS[i],
                    GizmoHandle::Uniform => Color32::WHITE,
                }
            };
            let stroke = Stroke::new(2.5, color);
            match &part.glyph {
                Glyph::Ring(pts) => {
                    painter.add(egui::Shape::line(pts.clone(), stroke));
                }
                Glyph::Shaft { start, end, cap } => {
                    painter.line_segment([*start, *end], stroke);
                    match cap {
                        Cap::Square(r) => {
                            painter.rect_filled(*r, 0.0, color);
                        }
                        Cap::Arrow(pts) => {
                            painter.add(egui::Shape::convex_polygon(
                                pts.to_vec(),
                                color,
                                Stroke::NONE,
                            ));
                        }
                    }
                }
                Glyph::Pad(pts) => {
                    painter.add(egui::Shape::convex_polygon(
                        pts.to_vec(),
                        color.gamma_multiply(0.4),
                        Stroke::new(1.5, color),
                    ));
                }
                Glyph::Center(p) => {
                    painter.circle(*p, CENTER_RADIUS, color, Stroke::new(1.0, Color32::BLACK));
                }
            }
        }
    }
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

fn inside<const N: usize>(polygon: &[Pos2; N], p: Pos2) -> bool {
    let mut positive = false;
    let mut negative = false;
    for i in 0..N {
        let a = polygon[i];
        let side = cross(polygon[(i + 1) % N] - a, p - a);
        positive |= side > 0.001;
        negative |= side < -0.001;
    }
    !(positive && negative)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::camera::EditorCamera;
    use crate::viewport::gizmo::{DragTarget, GizmoDrag};
    use engine_scene::SceneTransform;
    use glam::Quat;

    fn view(yaw: f32, pitch: f32) -> View {
        let camera = EditorCamera {
            yaw,
            pitch,
            ..Default::default()
        };
        View {
            matrix: camera.camera().view_projection(813, 627),
            rect: Rect::from_min_size(egui::pos2(13.0, 49.0), egui::vec2(813.0, 627.0)),
        }
    }
    fn frame(rotation: Quat) -> GizmoFrame {
        GizmoFrame {
            origin: Vec3::new(0.7, -0.9, -0.4),
            axes: [Vec3::X, Vec3::Y, Vec3::Z].map(|v| rotation * v),
            length: 1.2,
        }
    }
    fn targets(start: SceneTransform) -> Vec<DragTarget> {
        vec![DragTarget {
            id: "active".into(),
            start,
            parent_world: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
        }]
    }
    #[test]
    fn move_pads_pick_and_snap_in_the_two_drawn_axes_only() {
        for rotation in [Quat::IDENTITY, Quat::from_rotation_y(0.22)] {
            let frame = frame(rotation);
            let view = view(0.82, 0.6);
            let projected = Projected::new(GizmoTool::Move, frame, [1.0; 3], view);
            for i in 0..3 {
                let (u, v) = frame.tangents(i);
                let grab = frame.origin + (u + v) * 0.27 * frame.length;
                let at = view.point(grab).unwrap();
                let handle = projected.hit(at).unwrap();
                assert_eq!(handle, GizmoHandle::Plane(i));
                let ray = |p| view.ray(GizmoTool::Move, frame, p).unwrap();
                let drag = GizmoDrag::begin(
                    GizmoTool::Move,
                    handle,
                    ray(at),
                    frame,
                    Vec3::X,
                    targets(SceneTransform::default()),
                )
                .unwrap();
                let to = view.point(grab + u * 0.42 - v * 0.61).unwrap();
                let poses = drag.update(ray(to), Some(0.5)).unwrap();
                let delta = Vec3::from_array(poses[0].1.position);
                assert!(delta.distance((u - v) * 0.5) < 1e-4, "{delta:?}");
                assert!(delta.dot(frame.axes[i]).abs() < 1e-4);
            }
            for part in &projected.0 {
                if let Glyph::Shaft {
                    cap: Cap::Arrow(pts),
                    ..
                } = part.glyph
                {
                    let center = pts[0] + ((pts[1] - pts[0]) + (pts[2] - pts[0])) / 3.0;
                    assert_eq!(projected.hit(center), Some(part.handle));
                }
            }
        }
    }

    #[test]
    fn rings_share_a_screen_center_and_their_painted_arcs_drive_the_same_rotation() {
        for (yaw, pitch) in [(0.8, 0.5), (-0.19, 0.73), (2.2, -0.45)] {
            let view = view(yaw, pitch);
            for rotation in [Quat::IDENTITY, Quat::from_rotation_z(0.41)] {
                let frame = frame(rotation);
                let pivot = view.point(frame.origin).unwrap();
                let rings = Projected::new(GizmoTool::Rotate, frame, [1.0; 3], view);
                for (i, part) in rings.0.iter().enumerate() {
                    let Glyph::Ring(pts) = &part.glyph else {
                        panic!()
                    };
                    assert_eq!(pts[0], pts[RING_SEGMENTS]);
                    for j in 0..RING_SEGMENTS / 2 {
                        assert!(
                            (pts[j] + (pts[j + RING_SEGMENTS / 2] - pts[j]) * 0.5).distance(pivot)
                                < 0.001
                        );
                    }
                    // Выбираем точку не на пересечении двух колец.
                    let j = (0..RING_SEGMENTS)
                        .find(|&j| rings.hit(pts[j]) == Some(part.handle))
                        .unwrap();
                    let ray = |p| view.ray(GizmoTool::Rotate, frame, p).unwrap();
                    let drag = GizmoDrag::begin(
                        GizmoTool::Rotate,
                        part.handle,
                        ray(pts[j]),
                        frame,
                        Vec3::X,
                        targets(SceneTransform::default()),
                    )
                    .unwrap();
                    let next = drag
                        .update(ray(pts[(j + RING_SEGMENTS / 8) % RING_SEGMENTS]), None)
                        .unwrap()[0]
                        .1;
                    let [x, y, z] = next.rotation.map(f32::to_radians);
                    let received = Quat::from_euler(glam::EulerRot::YXZ, y, x, z);
                    let expected =
                        Quat::from_axis_angle(frame.axes[i], std::f32::consts::FRAC_PI_4);
                    assert!(
                        received.dot(expected).abs() > 0.9999,
                        "{i} {yaw} {pitch} {j}: {received:?}, {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_edge_on_ring_still_turns_and_a_collapsed_plane_cannot_steal_the_click() {
        let view = view(0.0, 0.0);
        let frame = GizmoFrame {
            origin: Vec3::ZERO,
            ..frame(Quat::IDENTITY)
        };
        let move_ui = Projected::new(GizmoTool::Move, frame, [1.0; 3], view);
        assert!(
            !move_ui
                .0
                .iter()
                .any(|p| matches!(p.handle, GizmoHandle::Plane(0 | 1)))
        );
        let rings = Projected::new(GizmoTool::Rotate, frame, [1.0; 3], view);
        let Glyph::Ring(pts) = &rings.0[0].glyph else {
            panic!()
        };
        let at = pts[10];
        assert_eq!(rings.hit(at), Some(GizmoHandle::Axis(0)));
        let ray = |p| view.ray(GizmoTool::Rotate, frame, p).unwrap();
        let drag = GizmoDrag::begin(
            GizmoTool::Rotate,
            GizmoHandle::Axis(0),
            ray(at),
            frame,
            Vec3::X,
            targets(SceneTransform::default()),
        )
        .unwrap();
        let result = drag.update(ray(at + egui::vec2(0.0, 16.0)), None).unwrap()[0].1;
        assert!(
            result.rotation[0].abs() > 1.0
                && result.rotation[1].abs() < 0.001
                && result.rotation[2].abs() < 0.001
        );
    }
}
