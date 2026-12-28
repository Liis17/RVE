use crate::skeleton::{self, Limb};
use crate::{TreeAsset, TreeError, TreeStyle, foliage};
use glam::Vec3;
use std::f32::consts::TAU;

/// Предел вершин обеих частей; проверяется до выделения памяти под меш.
pub const MAX_TREE_VERTICES: u64 = 200_000;

/// Вершина дерева: метры, +Y вверх, `uv` от левого верхнего угла текстуры.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// Направление роста `u` и знак: `cross(normal, tangent) * w` смотрит в сторону убывания `uv.y`.
    pub tangent: [f32; 4],
    /// Множитель albedo, линейный RGB.
    pub color: [f32; 3],
    /// Наибольшее смещение от изгиба ствола и веток, метры.
    pub bend: f32,
    /// Наибольшее смещение от трепета листа, метры.
    pub flutter: f32,
    /// Фаза `0..1`, общая для листа или ветки.
    pub phase: f32,
}

/// Часть дерева; каждые три индекса — треугольник с обходом против часовой стрелки.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeMesh {
    pub vertices: Vec<TreeVertex>,
    pub indices: Vec<u32>,
}

/// Готовое дерево. Одна из частей может быть пустой: у шапки на земле нет коры.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeModel {
    /// Ствол и ветки.
    pub bark: TreeMesh,
    pub leaves: TreeMesh,
}

impl TreeModel {
    /// Минимальный и максимальный углы bounding box без учёта ветра.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let (min, max) = self
            .bark
            .vertices
            .iter()
            .chain(&self.leaves.vertices)
            .map(|vertex| Vec3::from(vertex.position))
            .fold(
                (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
                |(min, max), position| (min.min(position), max.max(position)),
            );
        (min.into(), max.into())
    }
}

/// Проверяет дерево и строит обе части меша.
pub fn generate(tree: &TreeAsset) -> Result<TreeModel, TreeError> {
    tree.validate()?;
    let skeleton = skeleton::build(tree)?;
    let bark_vertices = skeleton
        .limbs
        .iter()
        .map(|limb| limb_vertices(limb, tree.style))
        .sum::<u64>();
    let foliage = foliage::plan(tree, &skeleton);
    let count = bark_vertices.saturating_add(foliage.max_vertices());
    if count > MAX_TREE_VERTICES {
        return Err(TreeError::TooComplex {
            what: "vertices",
            count,
            limit: MAX_TREE_VERTICES,
        });
    }

    let mut bark = TreeMesh::default();
    bark.vertices.reserve_exact(bark_vertices as usize);
    for limb in &skeleton.limbs {
        push_limb(&mut bark, limb, tree, |position| {
            foliage.occlusion(position, None)
        });
    }
    let leaves = foliage.build();
    if bark.vertices.is_empty() && leaves.vertices.is_empty() {
        return Err(TreeError::Empty);
    }
    Ok(TreeModel { bark, leaves })
}

/// Число граней трубки: тоньше ветка — меньше граней.
fn sides(level: usize, style: TreeStyle) -> usize {
    match (style, level) {
        (TreeStyle::Ps1, 0) => 6,
        (TreeStyle::Ps1, _) => 4,
        (TreeStyle::Realistic, 0) => 14,
        (TreeStyle::Realistic, 1) => 9,
        (TreeStyle::Realistic, 2) => 6,
        (TreeStyle::Realistic, _) => 5,
    }
}

fn limb_vertices(limb: &Limb, style: TreeStyle) -> u64 {
    let sides = sides(limb.level, style) as u64;
    let rings = limb.nodes.len() as u64;
    match style {
        // Кольца с повторённым швом и по вершине кончика на грань.
        TreeStyle::Realistic => rings * (sides + 1) + sides,
        // Грани не сшиты: четыре вершины на четырёхугольник, три на треугольник кончика.
        TreeStyle::Ps1 => (rings - 1) * sides * 4 + sides * 3,
    }
}

fn push_limb(mesh: &mut TreeMesh, limb: &Limb, tree: &TreeAsset, occlusion: impl Fn(Vec3) -> f32) {
    let sides = sides(limb.level, tree.style);
    let tile = tree.bark.tile_size;
    let length = limb.length();
    let mean_radius =
        limb.nodes.iter().map(|node| node.radius).sum::<f32>() / limb.nodes.len() as f32;
    // Целое число повторов по окружности: рисунок сходится на шве.
    let repeats = (TAU * mean_radius / tile).round().max(1.0);
    let u = |column: f32| column / sides as f32 * repeats;
    // Кончик закрыт конусом высотой в свой радиус; v растёт к корню.
    let tip = limb.tip();
    let tip_position = tip.position + tip.axis * tip.radius;
    let v = |distance: f32| (length + tip.radius - distance) / tile;
    let radial = |ring: usize, column: f32| {
        let node = &limb.nodes[ring];
        let angle = column / sides as f32 * TAU;
        node.side * angle.cos() + node.axis.cross(node.side) * angle.sin()
    };
    let vertex = |position: Vec3, normal: Vec3, tangent: Vec3, uv, bend, shade: f32| TreeVertex {
        position: position.into(),
        normal: normal.into(),
        uv,
        tangent: tangent.extend(1.0).into(),
        color: [shade; 3],
        bend,
        flutter: 0.0,
        phase: limb.phase,
    };
    let shades = limb
        .nodes
        .iter()
        .map(|node| occlusion(node.position))
        .collect::<Vec<_>>();
    let last = limb.nodes.len() - 1;

    if tree.style == TreeStyle::Realistic {
        let first = mesh.vertices.len() as u32;
        for (ring, node) in limb.nodes.iter().enumerate() {
            let (a, b) = (
                &limb.nodes[ring.saturating_sub(1)],
                &limb.nodes[(ring + 1).min(last)],
            );
            let slope = (b.radius - a.radius) / (b.distance - a.distance);
            for column in 0..=sides {
                // Последний столбец повторяет первый побитово, отличается только u.
                let out = radial(ring, (column % sides) as f32);
                mesh.vertices.push(vertex(
                    node.position + out * node.radius,
                    (out - node.axis * slope).normalize(),
                    node.axis.cross(out).normalize(),
                    [u(column as f32), v(node.distance)],
                    node.bend,
                    shades[ring],
                ));
            }
        }
        for column in 0..sides {
            let middle = column as f32 + 0.5;
            mesh.vertices.push(vertex(
                tip_position,
                tip.axis,
                tip.axis.cross(radial(last, middle)).normalize(),
                [u(middle), 0.0],
                tip.bend,
                shades[last],
            ));
        }
        let stride = sides as u32 + 1;
        for ring in 0..last as u32 {
            for column in 0..sides as u32 {
                let a = first + ring * stride + column;
                let (b, c, d) = (a + 1, a + stride + 1, a + stride);
                mesh.indices.extend([a, b, c, a, c, d]);
            }
        }
        let ring = first + last as u32 * stride;
        for column in 0..sides as u32 {
            mesh.indices
                .extend([ring + column, ring + column + 1, ring + stride + column]);
        }
        return;
    }

    let point = |ring: usize, column: usize| {
        limb.nodes[ring].position + radial(ring, (column % sides) as f32) * limb.nodes[ring].radius
    };
    let mut face = |points: &[Vec3], uvs: &[[f32; 2]], rings: &[usize]| {
        let first = mesh.vertices.len() as u32;
        // Для треугольника последняя точка — третья, и формула остаётся верной.
        let normal = (points[2] - points[0])
            .cross(points[points.len() - 1] - points[1])
            .normalize();
        let tangent = skeleton::perpendicular(points[1] - points[0], normal);
        for ((&position, &uv), &ring) in points.iter().zip(uvs).zip(rings) {
            mesh.vertices.push(vertex(
                position,
                normal,
                tangent,
                uv,
                limb.nodes[ring].bend,
                shades[ring],
            ));
        }
        mesh.indices.extend([first, first + 1, first + 2]);
        if points.len() == 4 {
            mesh.indices.extend([first, first + 2, first + 3]);
        }
    };
    for column in 0..sides {
        let (left, right) = (u(column as f32), u(column as f32 + 1.0));
        for ring in 0..last {
            let (low, high) = (
                v(limb.nodes[ring].distance),
                v(limb.nodes[ring + 1].distance),
            );
            face(
                &[
                    point(ring, column),
                    point(ring, column + 1),
                    point(ring + 1, column + 1),
                    point(ring + 1, column),
                ],
                &[[left, low], [right, low], [right, high], [left, high]],
                &[ring, ring, ring + 1, ring + 1],
            );
        }
        let low = v(length);
        face(
            &[point(last, column), point(last, column + 1), tip_position],
            &[[left, low], [right, low], [(left + right) * 0.5, 0.0]],
            &[last; 3],
        );
    }
}
