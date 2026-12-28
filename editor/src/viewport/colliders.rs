//! Рёбра коллайдеров для Scene повторяют формы и позы `engine-physics`. Каркас аудиозоны
//! использует полную мировую матрицу, как и расчёт её положения в звуковом мосте.

use std::collections::{BTreeSet, HashMap};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use engine_assets::Model;
use engine_physics::{
    Hull, Pose, Shape, TriMesh, character_capsule_shape, object_world_transform,
    primitive_collider_shape,
};
use engine_scene::{
    AcousticProbesComponent, AcousticShapeComponent, AcousticShapeKind, AcousticShapeRole,
    AudioZoneShape, CharacterControllerComponent, ColliderComponent, ColliderShape, JointType,
    ObjectHandle, ViewOrigin, World, WorldPoint,
};
use glam::{Mat4, Vec3};

/// Отрезок в мировых координатах.
pub type Segment = [Vec3; 2];

/// Предел рёбер trimesh: сложная геометрия рисуется своим AABB, чтобы не плодить тысячи линий.
pub const MAX_MESH_WIRE_EDGES: usize = 4096;

const CIRCLE_SEGMENTS: usize = 24;
const ARC_SEGMENTS: usize = 12;

/// Какой компонент рисуется; от этого зависит цвет линий.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireStyle {
    Body,
    Trigger,
    Character,
    AudioZone,
    AcousticDetail,
    AcousticProxy,
    AcousticProbes,
    Joint,
}

/// Рёбра одного коллайдера или капсулы контроллера.
#[derive(Clone, Debug, PartialEq)]
pub struct ColliderWire {
    pub style: WireStyle,
    pub segments: Vec<Segment>,
}

/// Физические компоненты объекта мира, из которых строятся рёбра.
#[derive(Clone)]
pub struct WireSource {
    pub transform: ViewTransform,
    pub collider: Option<ColliderComponent>,
    pub character: Option<CharacterControllerComponent>,
    /// Модель `mesh_renderer`: из неё строятся выпуклая оболочка и trimesh.
    pub model: Option<String>,
}

/// Локальный каркас аудиозоны, преобразованный полной мировой матрицей объекта.
pub fn audio_zone_wire(transform: Mat4, shape: AudioZoneShape) -> ColliderWire {
    let segments = match shape {
        AudioZoneShape::Box { half_extents } => {
            let half = Vec3::from_array(half_extents);
            let points = corners(-half, half).map(|corner| transform.transform_point3(corner));
            box_edge_pairs()
                .into_iter()
                .map(|(a, b)| [points[a], points[b]])
                .collect()
        }
        AudioZoneShape::Sphere { radius } => {
            let mut segments = Vec::new();
            for (a, b) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                let points = (0..=CIRCLE_SEGMENTS).map(|step| {
                    let angle = TAU * step as f32 / CIRCLE_SEGMENTS as f32;
                    (a * angle.cos() + b * angle.sin()) * radius
                });
                chain_matrix(points, transform, &mut segments);
            }
            segments
        }
        AudioZoneShape::Line { start, end } => vec![[
            transform.transform_point3(Vec3::from_array(start)),
            transform.transform_point3(Vec3::from_array(end)),
        ]],
    };
    ColliderWire {
        style: WireStyle::AudioZone,
        segments,
    }
}

/// Local acoustic shape transformed by the full world matrix, including hierarchy shear.
pub fn acoustic_shape_wire(transform: Mat4, shape: &AcousticShapeComponent) -> ColliderWire {
    let offset = Vec3::from_array(shape.offset);
    let segments = match shape.shape {
        AcousticShapeKind::Box => {
            let half = Vec3::from_array(shape.half_extents);
            let points = corners(offset - half, offset + half)
                .map(|corner| transform.transform_point3(corner));
            box_edge_pairs()
                .into_iter()
                .map(|(a, b)| [points[a], points[b]])
                .collect()
        }
        AcousticShapeKind::Sphere => {
            let mut segments = Vec::new();
            for (a, b) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                let points = (0..=CIRCLE_SEGMENTS).map(|step| {
                    let angle = TAU * step as f32 / CIRCLE_SEGMENTS as f32;
                    offset + (a * angle.cos() + b * angle.sin()) * shape.radius
                });
                chain_matrix(points, transform, &mut segments);
            }
            segments
        }
        AcousticShapeKind::Capsule => capsule_wire(transform, offset, shape.radius, shape.height),
    };
    ColliderWire {
        style: if shape.role == Some(AcousticShapeRole::Proxy) {
            WireStyle::AcousticProxy
        } else {
            WireStyle::AcousticDetail
        },
        segments,
    }
}

/// Box volume in which acoustic probes are placed.
pub fn acoustic_probes_wire(transform: Mat4, probes: AcousticProbesComponent) -> ColliderWire {
    let half = Vec3::from_array(probes.half_extents);
    let points = corners(-half, half).map(|corner| transform.transform_point3(corner));
    ColliderWire {
        style: WireStyle::AcousticProbes,
        segments: box_edge_pairs()
            .into_iter()
            .map(|(a, b)| [points[a], points[b]])
            .collect(),
    }
}

/// Поза объекта, как её строит физика, в координатах вида.
#[derive(Clone, Copy, Debug)]
pub struct ViewTransform {
    pub pose: Pose,
    pub scale: Vec3,
}

/// Поза объекта в координатах вида `origin`.
pub fn view_transform(
    world: &World,
    object: ObjectHandle,
    origin: ViewOrigin,
) -> Option<ViewTransform> {
    let transform = object_world_transform(world, object).ok()?;
    Some(ViewTransform {
        pose: Pose {
            position: world.view_matrix(object, origin)?.w_axis.truncate(),
            rotation: transform.pose.rotation,
        },
        scale: transform.scale,
    })
}

/// Соединение объекта: метки обоих якорей, линии от центров тел через якоря и ось шарнира.
/// Якоря вычисляются так же, как при создании соединения в физике.
pub fn joint_wire(world: &World, object: ObjectHandle, origin: ViewOrigin) -> Option<ColliderWire> {
    const MARK: f32 = 0.08;
    const AXIS: f32 = 0.5;
    let joint = world.joint(object)?;
    let owner = view_transform(world, object, origin)?;
    let anchor = Placement::new(owner, Vec3::from_array(joint.anchor)).point(Vec3::ZERO);
    let connected = match joint.connected.as_deref() {
        Some(id) => Some(view_transform(world, world.handle(id)?, origin)?),
        None => None,
    };
    let connected_anchor = match (joint.connected_anchor, connected) {
        (None, _) => anchor,
        (Some(point), None) => Vec3::from_array(WorldPoint::from_meters(point).in_view(origin)?),
        (Some(point), Some(body)) => {
            Placement::new(body, Vec3::from_array(point)).point(Vec3::ZERO)
        }
    };
    let mut segments = vec![[owner.pose.position, anchor], [anchor, connected_anchor]];
    if let Some(body) = connected {
        segments.push([connected_anchor, body.pose.position]);
    }
    for point in [anchor, connected_anchor] {
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            segments.push([point - axis * MARK, point + axis * MARK]);
        }
    }
    if joint.kind == JointType::Hinge
        && let Some(axis) = (owner.pose.rotation * Vec3::from_array(joint.axis)).try_normalize()
    {
        segments.push([anchor - axis * AXIS, anchor + axis * AXIS]);
    }
    Some(ColliderWire {
        style: WireStyle::Joint,
        segments,
    })
}

fn capsule_wire(transform: Mat4, center: Vec3, radius: f32, cylinder_height: f32) -> Vec<Segment> {
    let half_height = cylinder_height * 0.5;
    let bottom = center - Vec3::Y * half_height;
    let top = center + Vec3::Y * half_height;
    let mut segments = Vec::new();
    for y in [-half_height, half_height] {
        let points = (0..=CIRCLE_SEGMENTS).map(|step| {
            let angle = TAU * step as f32 / CIRCLE_SEGMENTS as f32;
            center + Vec3::Y * y + Vec3::new(angle.cos(), 0.0, angle.sin()) * radius
        });
        chain_matrix(points, transform, &mut segments);
    }
    for radial in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
        segments.push([
            transform.transform_point3(bottom + radial * radius),
            transform.transform_point3(top + radial * radius),
        ]);
    }
    for radial in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
        for (cap, sign) in [(top, 1.0), (bottom, -1.0)] {
            let points = (0..=ARC_SEGMENTS).map(|step| {
                let angle = std::f32::consts::FRAC_PI_2 * step as f32 / ARC_SEGMENTS as f32;
                cap + radial * (radius * angle.sin()) + Vec3::Y * (sign * radius * angle.cos())
            });
            chain_matrix(points, transform, &mut segments);
        }
    }
    segments
}

/// Поза тела и смещение коллайдера в системе тела; `origin` — `offset × scale`, как при
/// построении сцены физики.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pose: Pose,
    origin: Vec3,
}

impl Placement {
    pub fn new(transform: ViewTransform, offset: Vec3) -> Self {
        Self {
            pose: transform.pose,
            origin: offset * transform.scale,
        }
    }

    fn point(&self, local: Vec3) -> Vec3 {
        self.pose.position + self.pose.rotation * (self.origin + local)
    }
}

/// Кэш выпуклых оболочек и trimesh по пути модели. Запись действует, пока у модели тот же `Arc`.
#[derive(Default)]
pub struct ColliderCache {
    hulls: HashMap<String, CacheEntry<Hull>>,
    meshes: HashMap<String, CacheEntry<TriMesh>>,
}

struct CacheEntry<T> {
    model: Arc<Model>,
    geometry: Result<Arc<T>, String>,
}

impl ColliderCache {
    /// Выпуклая оболочка модели в её системе координат; масштаб объекта применяется позже.
    pub fn hull(&mut self, path: &str, model: &Arc<Model>) -> Result<Arc<Hull>, String> {
        cached(&mut self.hulls, path, model, |model| {
            Hull::from_points(&model_positions(model)).map_err(|error| error.to_string())
        })
    }

    pub fn mesh(&mut self, path: &str, model: &Arc<Model>) -> Result<Arc<TriMesh>, String> {
        cached(&mut self.meshes, path, model, |model| {
            let (vertices, triangles) = model_triangles(model)?;
            TriMesh::new(vertices, triangles).map_err(|error| error.to_string())
        })
    }
}

fn cached<T>(
    entries: &mut HashMap<String, CacheEntry<T>>,
    path: &str,
    model: &Arc<Model>,
    build: impl FnOnce(&Model) -> Result<T, String>,
) -> Result<Arc<T>, String> {
    if let Some(entry) = entries.get(path)
        && Arc::ptr_eq(&entry.model, model)
    {
        return entry.geometry.clone();
    }
    let geometry = build(model).map(Arc::new);
    entries.insert(
        path.to_owned(),
        CacheEntry {
            model: Arc::clone(model),
            geometry: geometry.clone(),
        },
    );
    geometry
}

fn model_positions(model: &Model) -> Vec<Vec3> {
    model
        .meshes
        .iter()
        .filter(|mesh| mesh.is_solid())
        .flat_map(|mesh| {
            mesh.vertices
                .iter()
                .map(|vertex| Vec3::from_array(vertex.position))
        })
        .collect()
}

/// Объединяет меши модели так же, как `PhysicsSceneDesc::from_world` для trimesh.
fn model_triangles(model: &Model) -> Result<(Vec<Vec3>, Vec<[u32; 3]>), String> {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for mesh in model.meshes.iter().filter(|mesh| mesh.is_solid()) {
        let (chunks, remainder) = mesh.indices.as_chunks::<3>();
        if !remainder.is_empty() {
            return Err("индексы модели не образуют треугольники".to_owned());
        }
        let base =
            u32::try_from(vertices.len()).map_err(|_| "модель слишком большая".to_owned())?;
        vertices.extend(
            mesh.vertices
                .iter()
                .map(|vertex| Vec3::from_array(vertex.position)),
        );
        triangles.extend(
            chunks
                .iter()
                .map(|[a, b, c]| [base + a, base + b, base + c]),
        );
    }
    Ok((vertices, triangles))
}

/// Рёбра всех коллайдеров источника: форма, при неудаче — ошибка для инспектора. Меш, чья модель
/// ещё не загружена, рёбер не даёт.
pub fn source_wires(
    cache: &mut ColliderCache,
    models: &HashMap<String, Arc<Model>>,
    source: &WireSource,
) -> Result<Vec<ColliderWire>, String> {
    let mut wires = Vec::new();
    if let Some(wire) = collider_wire(cache, models, source)? {
        wires.push(wire);
    }
    if let Some(controller) = source.character {
        let shape = character_capsule_shape(controller, source.transform.scale)
            .map_err(|error| error.to_string())?;
        let placement = Placement::new(source.transform, Vec3::ZERO);
        wires.push(ColliderWire {
            style: WireStyle::Character,
            segments: primitive_segments(&shape, &placement),
        });
    }
    Ok(wires)
}

/// Рёбра коллайдера; `None`, если модель меша ещё не загружена.
fn collider_wire(
    cache: &mut ColliderCache,
    models: &HashMap<String, Arc<Model>>,
    source: &WireSource,
) -> Result<Option<ColliderWire>, String> {
    let Some(collider) = source.collider.clone() else {
        return Ok(None);
    };
    let placement = Placement::new(source.transform, Vec3::from_array(collider.offset));
    let scale = source.transform.scale;
    let segments = match collider.shape {
        ColliderShape::ConvexMesh | ColliderShape::TriangleMesh => {
            let Some(path) = source.model.as_deref() else {
                return Err("для формы из модели нужен mesh_renderer".to_owned());
            };
            let Some(model) = models.get(path) else {
                return Ok(None);
            };
            if collider.shape == ColliderShape::ConvexMesh {
                let hull = cache.hull(path, model)?;
                hull_segments(&hull, scale, &placement)
            } else {
                let mesh = cache.mesh(path, model)?;
                mesh_segments(&mesh, scale, &placement, MAX_MESH_WIRE_EDGES)
            }
        }
        ColliderShape::Box | ColliderShape::Sphere | ColliderShape::Capsule => {
            let shape = primitive_collider_shape(collider.clone(), scale)
                .map_err(|error| error.to_string())?;
            primitive_segments(&shape, &placement)
        }
    };
    let style = if collider.trigger {
        WireStyle::Trigger
    } else {
        WireStyle::Body
    };
    Ok(Some(ColliderWire { style, segments }))
}

/// Рёбра примитива (`box`, `sphere`, `capsule`) в системе тела с позицией коллайдера.
pub fn primitive_segments(shape: &Shape, placement: &Placement) -> Vec<Segment> {
    match *shape {
        Shape::Box { half_extents } => {
            box_segments(corners(-half_extents, half_extents), placement)
        }
        Shape::Sphere { radius } => {
            let mut segments = Vec::new();
            for (a, b) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                let points = (0..=CIRCLE_SEGMENTS).map(|step| {
                    let angle = TAU * step as f32 / CIRCLE_SEGMENTS as f32;
                    (a * angle.cos() + b * angle.sin()) * radius
                });
                chain(points, placement, &mut segments);
            }
            segments
        }
        Shape::Capsule { radius, height } => capsule_segments(radius, height / 2.0, placement),
        Shape::ConvexHull(_) | Shape::TriMesh(_) | Shape::HeightField(_) => Vec::new(),
    }
}

/// Рёбра выпуклой оболочки, масштабированной как вершины в сцене физики.
pub fn hull_segments(hull: &Hull, scale: Vec3, placement: &Placement) -> Vec<Segment> {
    let points: Vec<Vec3> = hull
        .vertices()
        .iter()
        .map(|vertex| placement.point(*vertex * scale))
        .collect();
    edge_segments(hull.triangles(), &points)
}

/// Рёбра треугольной сетки. Если рёбер больше `max_edges`, возвращается AABB её границ.
pub fn mesh_segments(
    mesh: &TriMesh,
    scale: Vec3,
    placement: &Placement,
    max_edges: usize,
) -> Vec<Segment> {
    let edges = unique_edges(mesh.triangles());
    if edges.len() > max_edges {
        let bounds = mesh.bounds();
        return box_segments(
            corners(bounds.min, bounds.max).map(|corner| corner * scale),
            placement,
        );
    }
    let points: Vec<Vec3> = mesh
        .vertices()
        .iter()
        .map(|vertex| placement.point(*vertex * scale))
        .collect();
    edges
        .into_iter()
        .map(|(a, b)| [points[a as usize], points[b as usize]])
        .collect()
}

/// Восемь углов бокса; бит 0 индекса выбирает X, бит 1 — Y, бит 2 — Z.
fn corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|index| {
        let pick = |axis: usize| {
            if index & (1 << axis) == 0 {
                min[axis]
            } else {
                max[axis]
            }
        };
        Vec3::new(pick(0), pick(1), pick(2))
    })
}

fn box_segments(corners: [Vec3; 8], placement: &Placement) -> Vec<Segment> {
    let points = corners.map(|corner| placement.point(corner));
    box_edge_pairs()
        .into_iter()
        .map(|(a, b)| [points[a], points[b]])
        .collect()
}

/// Двенадцать рёбер бокса: вершины отличаются ровно одним битом.
fn box_edge_pairs() -> Vec<(usize, usize)> {
    (0..8)
        .flat_map(|index| (0..3).map(move |axis| (index, index | (1 << axis))))
        .filter(|&(index, other)| index != other)
        .collect()
}

fn capsule_segments(radius: f32, half_height: f32, placement: &Placement) -> Vec<Segment> {
    let mut segments = Vec::new();
    for y in [half_height, -half_height] {
        let points = (0..=CIRCLE_SEGMENTS).map(|step| {
            let angle = TAU * step as f32 / CIRCLE_SEGMENTS as f32;
            Vec3::new(radius * angle.cos(), y, radius * angle.sin())
        });
        chain(points, placement, &mut segments);
    }
    for quarter in 0..4 {
        let angle = quarter as f32 * PI / 2.0;
        let x = radius * angle.cos();
        let z = radius * angle.sin();
        segments.push([
            placement.point(Vec3::new(x, -half_height, z)),
            placement.point(Vec3::new(x, half_height, z)),
        ]);
    }
    // Полусферы: дуги в плоскостях XY и ZY от каждой торцевой окружности наружу.
    for sign in [1.0_f32, -1.0] {
        let arc = |to_point: fn(f32, f32) -> Vec3| {
            (0..=ARC_SEGMENTS).map(move |step| {
                let angle = PI * step as f32 / ARC_SEGMENTS as f32;
                let y = sign * (half_height + radius * angle.sin());
                to_point(radius * angle.cos(), y)
            })
        };
        chain(arc(|x, y| Vec3::new(x, y, 0.0)), placement, &mut segments);
        chain(arc(|z, y| Vec3::new(0.0, y, z)), placement, &mut segments);
    }
    segments
}

fn chain(points: impl Iterator<Item = Vec3>, placement: &Placement, out: &mut Vec<Segment>) {
    let mut previous: Option<Vec3> = None;
    for local in points {
        let point = placement.point(local);
        if let Some(before) = previous {
            out.push([before, point]);
        }
        previous = Some(point);
    }
}

fn chain_matrix(points: impl Iterator<Item = Vec3>, matrix: Mat4, out: &mut Vec<Segment>) {
    let mut previous: Option<Vec3> = None;
    for local in points {
        let point = matrix.transform_point3(local);
        if let Some(before) = previous {
            out.push([before, point]);
        }
        previous = Some(point);
    }
}

fn unique_edges(triangles: &[[u32; 3]]) -> BTreeSet<(u32, u32)> {
    let mut edges = BTreeSet::new();
    for [a, b, c] in triangles {
        for (from, to) in [(*a, *b), (*b, *c), (*c, *a)] {
            edges.insert((from.min(to), from.max(to)));
        }
    }
    edges
}

fn edge_segments(triangles: &[[u32; 3]], points: &[Vec3]) -> Vec<Segment> {
    unique_edges(triangles)
        .into_iter()
        .map(|(a, b)| [points[a as usize], points[b as usize]])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::{ModelMaterial, ModelMesh, ModelVertex};
    use engine_scene::{
        AcousticProbesComponent, AcousticShapeComponent, AcousticShapeKind, AcousticShapeRole,
        AudioZoneShape, SceneDocument, World,
    };
    use glam::Quat;

    fn identity() -> Placement {
        Placement {
            pose: Pose::IDENTITY,
            origin: Vec3::ZERO,
        }
    }

    #[test]
    fn audio_zone_shapes_draw_transformed_box_sphere_and_line_wires() {
        let transform = ViewTransform {
            pose: Pose::new(
                Vec3::new(4.0, 5.0, 6.0),
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            )
            .unwrap(),
            scale: Vec3::new(2.0, 3.0, 4.0),
        };
        let matrix = Mat4::from_scale_rotation_translation(
            transform.scale,
            transform.pose.rotation,
            transform.pose.position,
        );

        let box_wire = audio_zone_wire(
            matrix,
            AudioZoneShape::Box {
                half_extents: [1.0, 2.0, 3.0],
            },
        );
        assert_eq!(box_wire.style, WireStyle::AudioZone);
        assert_eq!(box_wire.segments.len(), 12);
        for [a, b] in &box_wire.segments {
            for point in [a, b] {
                let local = matrix.inverse().transform_point3(*point);
                assert!((local.abs() - Vec3::new(1.0, 2.0, 3.0)).abs().max_element() < 1e-5);
            }
        }

        let sphere_wire = audio_zone_wire(matrix, AudioZoneShape::Sphere { radius: 2.0 });
        assert_eq!(sphere_wire.segments.len(), 3 * CIRCLE_SEGMENTS);
        for [a, b] in &sphere_wire.segments {
            for point in [a, b] {
                let local = matrix.inverse().transform_point3(*point);
                assert!((local.length() - 2.0).abs() < 1e-5);
            }
        }

        let start = Vec3::new(-1.0, 0.5, 2.0);
        let end = Vec3::new(3.0, -0.5, -2.0);
        let line_wire = audio_zone_wire(
            matrix,
            AudioZoneShape::Line {
                start: start.to_array(),
                end: end.to_array(),
            },
        );
        assert_eq!(line_wire.segments.len(), 1);
        assert_eq!(
            line_wire.segments[0],
            [matrix.transform_point3(start), matrix.transform_point3(end)]
        );
    }

    #[test]
    fn audio_zone_line_wire_matches_the_full_world_matrix_under_hierarchical_shear() {
        let document = SceneDocument::parse(
            "shear.rvescene",
            r#"
[[objects]]
id = "camera"
[objects.camera]
active = true

[[objects]]
id = "parent"
[objects.transform]
scale = [2.0, 1.0, 1.0]

[[objects]]
id = "zone"
parent = "parent"
[objects.transform]
rotation = [0.0, 0.0, 45.0]
[objects.audio_zone]
shape = { kind = "line", start = [0.0, 0.0, 0.0], end = [0.0, 1.0, 0.0] }
"#,
        )
        .unwrap();
        let world = World::from_document(&document).unwrap();
        let handle = world.handle("zone").unwrap();
        let matrix = world.world_matrix(handle).unwrap();
        let shape = world
            .object(handle)
            .unwrap()
            .audio_zone
            .as_ref()
            .unwrap()
            .shape;

        let wire = audio_zone_wire(matrix, shape);
        let expected_end = matrix.transform_point3(Vec3::Y);
        assert!(wire.segments[0][1].distance(expected_end) < 1e-5);
    }

    #[test]
    fn acoustic_shapes_and_probe_volume_follow_the_full_transform() {
        let matrix = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 3.0, 4.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(4.0, 5.0, 6.0),
        );
        let center = Vec3::new(1.0, -2.0, 0.5);
        let box_shape = AcousticShapeComponent {
            shape: AcousticShapeKind::Box,
            half_extents: [1.0, 2.0, 3.0],
            offset: center.to_array(),
            ..AcousticShapeComponent::default()
        };
        let box_wire = acoustic_shape_wire(matrix, &box_shape);
        assert_eq!(box_wire.style, WireStyle::AcousticDetail);
        assert_eq!(box_wire.segments.len(), 12);
        for [a, b] in &box_wire.segments {
            for point in [a, b] {
                let local = matrix.inverse().transform_point3(*point) - center;
                assert!((local.abs() - Vec3::new(1.0, 2.0, 3.0)).abs().max_element() < 1e-5);
            }
        }

        let sphere_shape = AcousticShapeComponent {
            shape: AcousticShapeKind::Sphere,
            radius: 2.0,
            offset: center.to_array(),
            ..AcousticShapeComponent::default()
        };
        let sphere_wire = acoustic_shape_wire(matrix, &sphere_shape);
        assert_eq!(sphere_wire.segments.len(), 3 * CIRCLE_SEGMENTS);
        for [a, b] in &sphere_wire.segments {
            for point in [a, b] {
                let local = matrix.inverse().transform_point3(*point) - center;
                assert!((local.length() - 2.0).abs() < 1e-5);
            }
        }

        let capsule_shape = AcousticShapeComponent {
            shape: AcousticShapeKind::Capsule,
            radius: 1.0,
            height: 2.0,
            offset: center.to_array(),
            group: "room".to_owned(),
            role: Some(AcousticShapeRole::Proxy),
            ..AcousticShapeComponent::default()
        };
        let capsule_wire = acoustic_shape_wire(matrix, &capsule_shape);
        assert_eq!(capsule_wire.style, WireStyle::AcousticProxy);
        assert_eq!(
            capsule_wire.segments.len(),
            2 * CIRCLE_SEGMENTS + 4 + 8 * ARC_SEGMENTS
        );
        for [a, b] in &capsule_wire.segments {
            for point in [a, b] {
                let local = matrix.inverse().transform_point3(*point) - center;
                let axis = Vec3::new(0.0, local.y.clamp(-1.0, 1.0), 0.0);
                assert!((local.distance(axis) - 1.0).abs() < 1e-5);
            }
        }

        let probes = AcousticProbesComponent {
            half_extents: [3.0, 2.0, 1.0],
            spacing: 1.0,
            height: 0.5,
        };
        let probe_wire = acoustic_probes_wire(matrix, probes);
        assert_eq!(probe_wire.style, WireStyle::AcousticProbes);
        assert_eq!(probe_wire.segments.len(), 12);
        for [a, b] in &probe_wire.segments {
            for point in [a, b] {
                let local = matrix.inverse().transform_point3(*point);
                assert!((local.abs() - Vec3::new(3.0, 2.0, 1.0)).abs().max_element() < 1e-5);
            }
        }
    }

    fn distance_to_axis(point: Vec3, half_height: f32) -> f32 {
        let clamped = Vec3::new(0.0, point.y.clamp(-half_height, half_height), 0.0);
        point.distance(clamped)
    }

    #[test]
    fn box_has_twelve_edges_that_follow_pose_and_offset() {
        let placement = Placement {
            pose: Pose::new(
                Vec3::new(1.0, 2.0, 3.0),
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            )
            .unwrap(),
            origin: Vec3::new(0.5, 0.0, 0.0),
        };
        let shape = Shape::Box {
            half_extents: Vec3::new(1.0, 2.0, 3.0),
        };
        let segments = primitive_segments(&shape, &placement);
        assert_eq!(segments.len(), 12);
        let half = Vec3::new(1.0, 2.0, 3.0);
        for [a, b] in &segments {
            for point in [a, b] {
                // Обратное преобразование позы и смещения должно дать угол бокса: |x|,|y|,|z| = half.
                let local = placement.pose.rotation.inverse() * (*point - placement.pose.position)
                    - placement.origin;
                assert!((local.abs() - half).abs().max_element() < 1e-5, "{local:?}");
            }
        }
    }

    #[test]
    fn capsule_ends_reach_half_height_plus_radius_and_stay_on_its_axis() {
        let radius = 0.5;
        let half_height = 0.75;
        let segments = capsule_segments(radius, half_height, &identity());
        let top = segments
            .iter()
            .flat_map(|[a, b]| [*a, *b])
            .map(|point| point.y)
            .fold(f32::MIN, f32::max);
        let bottom = segments
            .iter()
            .flat_map(|[a, b]| [*a, *b])
            .map(|point| point.y)
            .fold(f32::MAX, f32::min);
        assert!((top - (half_height + radius)).abs() < 1e-5, "top {top}");
        assert!(
            (bottom + (half_height + radius)).abs() < 1e-5,
            "bottom {bottom}"
        );
        for [a, b] in &segments {
            for point in [a, b] {
                let distance = distance_to_axis(*point, half_height);
                assert!((distance - radius).abs() < 1e-5, "{point:?} at {distance}");
            }
        }
    }

    #[test]
    fn sphere_circles_lie_on_the_radius_in_world_space() {
        let placement = Placement {
            pose: Pose::new(Vec3::new(4.0, 0.0, -1.0), Quat::IDENTITY).unwrap(),
            origin: Vec3::ZERO,
        };
        let segments = primitive_segments(&Shape::Sphere { radius: 2.0 }, &placement);
        assert_eq!(segments.len(), 3 * CIRCLE_SEGMENTS);
        for [a, b] in &segments {
            assert!((a.distance(placement.pose.position) - 2.0).abs() < 1e-5);
            assert!((b.distance(placement.pose.position) - 2.0).abs() < 1e-5);
        }
    }

    #[test]
    fn hull_edges_use_scaled_vertices_in_world_space() {
        let hull = Hull::from_points(&[
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        ])
        .unwrap();
        let placement = Placement {
            pose: Pose::new(Vec3::new(10.0, 0.0, 0.0), Quat::IDENTITY).unwrap(),
            origin: Vec3::ZERO,
        };
        let segments = hull_segments(&hull, Vec3::new(2.0, 1.0, 1.0), &placement);
        assert_eq!(segments.len(), 6);
        let max_x = segments
            .iter()
            .flat_map(|[a, b]| [a.x, b.x])
            .fold(f32::MIN, f32::max);
        assert!((max_x - 12.0).abs() < 1e-5, "{max_x}");
    }

    #[test]
    fn mesh_over_the_edge_limit_becomes_its_scaled_aabb() {
        let mesh = TriMesh::new(
            vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(0.0, 0.0, 1.0),
            ],
            vec![[0, 1, 2], [0, 2, 3], [0, 3, 1], [1, 3, 2]],
        )
        .unwrap();
        let scale = Vec3::new(2.0, 3.0, 1.0);
        let full = mesh_segments(&mesh, scale, &identity(), MAX_MESH_WIRE_EDGES);
        assert_eq!(full.len(), 6, "tetrahedron has six unique edges");

        let boxed = mesh_segments(&mesh, scale, &identity(), 5);
        assert_eq!(boxed.len(), 12);
        let max = boxed
            .iter()
            .flat_map(|[a, b]| [*a, *b])
            .fold(Vec3::MIN, Vec3::max);
        assert_eq!(max, Vec3::new(2.0, 3.0, 1.0));
    }

    #[test]
    fn shared_edges_count_once_toward_the_edge_limit() {
        // Четыре треугольника тетраэдра имеют 12 рёбер по сторонам треугольников,
        // но общие рёбра соседних граней дают только 6 уникальных. Лимит 6 проходит,
        // иначе общие рёбра учитывались бы дважды и модель уходила бы в AABB.
        let mesh = TriMesh::new(
            vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(0.0, 0.0, 1.0),
            ],
            vec![[0, 1, 2], [0, 2, 3], [0, 3, 1], [1, 3, 2]],
        )
        .unwrap();
        let wires = mesh_segments(&mesh, Vec3::ONE, &identity(), 6);
        assert_eq!(wires.len(), 6);
        let boxed = mesh_segments(&mesh, Vec3::ONE, &identity(), 5);
        assert_eq!(
            boxed.len(),
            12,
            "AABB вместо каркаса при 6 рёбрах и лимите 5"
        );
    }

    fn model_with_points(points: &[[f32; 3]]) -> Arc<Model> {
        let vertices = points
            .iter()
            .map(|position| ModelVertex {
                position: *position,
                normal: [0.0, 1.0, 0.0],
                uv: [0.0, 0.0],
                tangent: [0.0; 4],
            })
            .collect();
        Arc::new(Model {
            lods: Vec::new(),
            meshes: vec![ModelMesh {
                vertices,
                indices: Vec::new(),
                material: ModelMaterial::default(),
                skin: None,
                tree: None,
            }],
            textures: Vec::new(),
            skeleton: None,
            animations: Vec::new(),
        })
    }

    #[test]
    fn hull_cache_rebuilds_when_the_model_changes() {
        let mut cache = ColliderCache::default();
        let flat = model_with_points(&[[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(cache.hull("crate.fbx", &flat).is_err());
        assert!(cache.hull("crate.fbx", &flat).is_err());

        let tetrahedron = model_with_points(&[
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ]);
        let hull = cache.hull("crate.fbx", &tetrahedron).unwrap();
        assert_eq!(hull.vertices().len(), 4);
    }

    #[test]
    fn joint_wire_links_both_anchors_and_shows_the_hinge_axis() {
        let source = r#"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "post"
[objects.transform]
position = [4.0, 0.0, 0.0]
[objects.collider]
[[objects]]
id = "door"
[objects.transform]
position = [1.0, 0.0, 0.0]
scale = [2.0, 1.0, 1.0]
[objects.collider]
[objects.rigid_body]
kind = "dynamic"
[objects.joint]
kind = "hinge"
connected = "post"
anchor = [0.5, 0.0, 0.0]
connected_anchor = [-1.0, 0.0, 0.0]
"#;
        let document = engine_scene::SceneDocument::parse("joint.rvescene", source).unwrap();
        let world = World::from_document(&document).unwrap();
        let wire = joint_wire(&world, world.handle("door").unwrap(), ViewOrigin::Absolute).unwrap();
        assert_eq!(wire.style, WireStyle::Joint);
        // Якорь владельца масштабируется, как и смещение коллайдера.
        let anchor = Vec3::new(2.0, 0.0, 0.0);
        let target = Vec3::new(3.0, 0.0, 0.0);
        assert_eq!(wire.segments[1], [anchor, target]);
        assert_eq!(wire.segments[2], [target, Vec3::new(4.0, 0.0, 0.0)]);
        assert_eq!(
            wire.segments.last(),
            Some(&[anchor - Vec3::Y * 0.5, anchor + Vec3::Y * 0.5])
        );
        assert!(joint_wire(&world, world.handle("post").unwrap(), ViewOrigin::Absolute).is_none());
    }

    #[test]
    fn mesh_collider_of_a_model_that_is_not_loaded_draws_nothing() {
        let source = WireSource {
            transform: ViewTransform {
                pose: Pose::IDENTITY,
                scale: Vec3::ONE,
            },
            collider: Some(ColliderComponent {
                shape: ColliderShape::ConvexMesh,
                ..ColliderComponent::default()
            }),
            character: None,
            model: Some("crate.fbx".to_owned()),
        };
        let mut cache = ColliderCache::default();
        let wires = source_wires(&mut cache, &HashMap::new(), &source).unwrap();
        assert!(wires.is_empty());
    }

    #[test]
    fn source_without_model_for_mesh_shape_reports_missing_renderer() {
        let source = WireSource {
            transform: ViewTransform {
                pose: Pose::IDENTITY,
                scale: Vec3::ONE,
            },
            collider: Some(ColliderComponent {
                shape: ColliderShape::TriangleMesh,
                ..ColliderComponent::default()
            }),
            character: None,
            model: None,
        };
        let mut cache = ColliderCache::default();
        assert!(source_wires(&mut cache, &HashMap::new(), &source).is_err());
    }
}
