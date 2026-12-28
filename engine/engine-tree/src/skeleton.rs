use crate::rng::Rng;
use crate::{TreeAsset, TreeError, TreeStyle};
use glam::Vec3;
use std::f32::consts::TAU;

/// Золотой угол: соседние ветки и листья не выстраиваются в ряды.
pub(crate) const GOLDEN_ANGLE: f32 = 2.399_963_1;
/// Предел числа веток проверяется до построения скелета.
const MAX_LIMBS: u64 = 8192;
/// Тоньше ветка вырождается в треугольники нулевой площади.
const MIN_RADIUS: f32 = 0.002;
const MIN_LENGTH: f32 = 0.02;

/// Точка оси ствола или ветки.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    pub position: Vec3,
    /// Направление роста.
    pub axis: Vec3,
    /// Перпендикуляр к оси, перенесённый вдоль кривой без скручивания.
    pub side: Vec3,
    /// Расстояние от начала вдоль оси, метры.
    pub distance: f32,
    pub radius: f32,
    pub bend: f32,
}

/// Ствол (`level == 0`) или ветка.
#[derive(Debug)]
pub(crate) struct Limb {
    pub level: usize,
    pub nodes: Vec<Node>,
    pub phase: f32,
}

impl Limb {
    pub fn length(&self) -> f32 {
        self.tip().distance
    }

    pub fn tip(&self) -> &Node {
        &self.nodes[self.nodes.len() - 1]
    }

    /// Точка оси на доле `t` длины.
    pub fn at(&self, t: f32) -> Node {
        let distance = t * self.length();
        let next = self
            .nodes
            .partition_point(|node| node.distance <= distance)
            .clamp(1, self.nodes.len() - 1);
        let (a, b) = (&self.nodes[next - 1], &self.nodes[next]);
        let k = ((distance - a.distance) / (b.distance - a.distance)).clamp(0.0, 1.0);
        let axis = a.axis.lerp(b.axis, k).normalize();
        Node {
            position: a.position.lerp(b.position, k),
            axis,
            side: perpendicular(a.side.lerp(b.side, k), axis),
            distance,
            radius: a.radius + (b.radius - a.radius) * k,
            bend: a.bend + (b.bend - a.bend) * k,
        }
    }
}

pub(crate) struct Skeleton {
    /// Родители всегда раньше детей.
    pub limbs: Vec<Limb>,
    /// Уровень, на котором растёт листва.
    pub last_level: usize,
}

/// Составляющая `vector` поперёк `axis`, единичная; запасная ось — если вектор вдоль `axis`.
pub(crate) fn perpendicular(vector: Vec3, axis: Vec3) -> Vec3 {
    let projected = vector - axis * vector.dot(axis);
    if projected.length_squared() > 1e-8 {
        projected.normalize()
    } else {
        axis.any_orthonormal_vector()
    }
}

pub(crate) fn build(tree: &TreeAsset) -> Result<Skeleton, TreeError> {
    let has_trunk = tree.trunk.height > 0.0;
    let mut parents = 1_u64;
    let mut total = u64::from(has_trunk);
    for level in &tree.branches {
        parents *= u64::from(level.count);
        total += parents;
    }
    if total > MAX_LIMBS {
        return Err(TreeError::TooComplex {
            what: "branches",
            count: total,
            limit: MAX_LIMBS,
        });
    }

    let mut limbs = Vec::with_capacity(total as usize);
    if has_trunk {
        limbs.push(trunk(tree));
    }
    let mut parent_range = 0..limbs.len();
    for (index, config) in tree.branches.iter().enumerate() {
        let first_child = limbs.len();
        if index == 0 && !has_trunk {
            for child in 0..config.count {
                limbs.push(branch(tree, index, child, None, limbs.len()));
            }
        } else {
            for parent in parent_range {
                for child in 0..config.count {
                    let limb = branch(tree, index, child, Some(&limbs[parent]), limbs.len());
                    limbs.push(limb);
                }
            }
        }
        parent_range = first_child..limbs.len();
    }
    Ok(Skeleton {
        limbs,
        last_level: tree.branches.len(),
    })
}

fn trunk(tree: &TreeAsset) -> Limb {
    let config = &tree.trunk;
    let mut rng = Rng::new(tree.seed, 1);
    let segments = match tree.style {
        TreeStyle::Realistic => 14,
        TreeStyle::Ps1 => 4,
    };
    let lean = rng.range(0.0, TAU);
    let curl = lean + rng.range(1.2, 2.2);
    let lean = Vec3::new(lean.cos(), 0.0, lean.sin());
    let curl = Vec3::new(curl.cos(), 0.0, curl.sin());
    let amplitude = config.bend * config.height;
    // Кольца гуще у корня, где радиус меняется быстрее всего.
    let power = if config.flare > 0.0 { 1.35 } else { 1.0 };
    let points = (0..=segments)
        .map(|i| {
            let t = (i as f32 / segments as f32).powf(power);
            Vec3::Y * (t * config.height)
                + lean * (amplitude * (0.3 * t * t + 0.09 * (t * TAU).sin() * t))
                + curl * (amplitude * 0.12 * (t * TAU * 0.85).sin() * t)
        })
        .collect::<Vec<_>>();
    let radius = |t: f32, distance: f32| {
        config.radius
            * (1.0 - config.taper * t + config.flare * (-distance / (config.radius * 1.6)).exp())
    };
    let sway = tree.wind.sway * 0.1 * config.height;
    Limb {
        level: 0,
        nodes: nodes(&points, Vec3::X, radius, |t| sway * t * t),
        phase: rng.unit(),
    }
}

fn branch(tree: &TreeAsset, index: usize, child: u32, parent: Option<&Limb>, id: usize) -> Limb {
    let config = &tree.branches[index];
    let mut rng = Rng::new(tree.seed, 0x100 + id as u64);
    // Начальный азимут общий для детей одного родителя: дальше он растёт на золотой угол.
    let first_azimuth = match parent {
        Some(parent) => parent.phase * TAU,
        None => Rng::new(tree.seed, 2).range(0.0, TAU),
    };
    let azimuth = first_azimuth + child as f32 * GOLDEN_ANGLE + rng.signed() * 0.35;
    // Первая и последняя ветки стоят на границах участка.
    let along = if config.count > 1 {
        let step = 1.0 / (config.count - 1) as f32;
        (child as f32 * step + rng.signed() * 0.25 * step).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let root = match parent {
        Some(parent) => parent.at(config.start + (config.end - config.start) * along),
        None => Node {
            position: Vec3::ZERO,
            axis: Vec3::Y,
            side: Vec3::X,
            distance: 0.0,
            radius: tree.trunk.radius,
            bend: 0.0,
        },
    };
    let parent_length = parent.map_or(1.0, Limb::length);
    let length = (parent_length
        * config.length
        * (1.0 + (config.tip_length - 1.0) * along)
        * (1.0 + 0.15 * rng.signed()))
    .max(MIN_LENGTH);
    let base_radius = root.radius * config.radius;

    let outward = root.side * azimuth.cos() + root.axis.cross(root.side) * azimuth.sin();
    let angle = (config.angle + rng.signed() * 0.12 * config.angle).to_radians();
    let mut direction = (root.axis * angle.cos() + outward * angle.sin()).normalize();
    let segments = match (tree.style, index) {
        (TreeStyle::Ps1, 0) => 3,
        (TreeStyle::Ps1, _) => 2,
        (TreeStyle::Realistic, 0) => 8,
        (TreeStyle::Realistic, 1) => 5,
        (TreeStyle::Realistic, _) => 3,
    };
    let wobble = rng.range(0.0, TAU);
    let mut points = vec![root.position];
    let mut position = root.position;
    for i in 0..segments {
        position += direction * (length / segments as f32);
        points.push(position);
        let turn = (i as f32 / segments as f32 * TAU * 0.8 + wobble).sin();
        let sideways = perpendicular(direction.cross(Vec3::Y), direction);
        direction = (direction
            + Vec3::Y * (config.upturn * 1.8 / segments as f32)
            + sideways * (config.bend * 1.6 * turn / segments as f32))
            .normalize();
    }

    let own_sway = tree.wind.sway * length * if parent.is_some() { 0.06 } else { 0.12 };
    Limb {
        level: index + 1,
        nodes: nodes(
            &points,
            outward,
            |t, _| (base_radius * (1.0 - tree.trunk.taper * t)).max(MIN_RADIUS),
            |t| root.bend + own_sway * t * t,
        ),
        phase: rng.unit(),
    }
}

/// Строит оси и рамки по точкам кривой; `radius(t, distance)` и `bend(t)` задают профиль.
fn nodes(
    points: &[Vec3],
    side_hint: Vec3,
    radius: impl Fn(f32, f32) -> f32,
    bend: impl Fn(f32) -> f32,
) -> Vec<Node> {
    let length = points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum::<f32>();
    let last = points.len() - 1;
    let mut distance = 0.0;
    let mut side = side_hint;
    points
        .iter()
        .enumerate()
        .map(|(i, &position)| {
            if i > 0 {
                distance += position.distance(points[i - 1]);
            }
            let axis = (points[(i + 1).min(last)] - points[i.saturating_sub(1)]).normalize();
            // Проекция прежнего вектора на новую плоскость не добавляет скручивания.
            side = perpendicular(side, axis);
            let t = (distance / length).min(1.0);
            Node {
                position,
                axis,
                side,
                distance,
                radius: radius(t, distance),
                bend: bend(t),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{foliage, presets};

    /// Ближайшая к `position` точка веток и расстояние до неё.
    fn nearest<'a>(limbs: impl Iterator<Item = &'a Limb>, position: Vec3) -> (f32, Node) {
        limbs
            .flat_map(|limb| (0..=400).map(move |i| limb.at(i as f32 / 400.0)))
            .map(|node| (node.position.distance(position), node))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap()
    }

    #[test]
    fn branches_start_inside_their_parent_with_its_bend() {
        for preset in presets() {
            let mut tree = preset.tree.clone();
            tree.wind.sway = 1.0;
            let skeleton = build(&tree).unwrap();
            for limb in skeleton.limbs.iter().filter(|limb| limb.level > 0) {
                let start = &limb.nodes[0];
                if limb.level == 1 && tree.trunk.height == 0.0 {
                    assert_eq!((start.position, start.bend), (Vec3::ZERO, 0.0));
                    continue;
                }
                let parents = skeleton
                    .limbs
                    .iter()
                    .filter(|parent| parent.level + 1 == limb.level);
                let (distance, parent) = nearest(parents, start.position);
                assert!(distance < 0.05, "{}: {distance}", preset.name);
                assert!(start.radius <= parent.radius, "{}", preset.name);
                assert!(
                    (start.bend - parent.bend).abs() < 5e-3,
                    "{}: {} и {}",
                    preset.name,
                    start.bend,
                    parent.bend
                );
            }
        }
    }

    #[test]
    fn leaves_take_the_bend_of_their_attachment() {
        for preset in presets() {
            let mut tree = preset.tree.clone();
            tree.wind.sway = 1.0;
            let skeleton = build(&tree).unwrap();
            let leaves = foliage::plan(&tree, &skeleton).build();
            let card = match tree.style {
                TreeStyle::Realistic => 6,
                TreeStyle::Ps1 => 4,
            };
            for card in leaves.vertices.chunks(card).step_by(17) {
                let base = (Vec3::from(card[0].position) + Vec3::from(card[1].position)) * 0.5;
                // Прирост изгиба не больше 4 % расстояния до оси: лист не отрывается от шапки.
                let error = skeleton
                    .limbs
                    .iter()
                    .map(|limb| {
                        let (distance, node) = nearest(std::iter::once(limb), base);
                        let tip = limb.tip();
                        let by_tip =
                            (card[0].bend - tip.bend).abs() - 0.041 * tip.position.distance(base);
                        let by_axis = (card[0].bend - node.bend).abs() + distance;
                        by_tip.min(by_axis)
                    })
                    .fold(f32::MAX, f32::min);
                assert!(error < 0.02, "{}: {error}", preset.name);
            }
        }
    }

    #[test]
    fn frames_follow_the_curve_without_twist() {
        let skeleton = build(&TreeAsset::default()).unwrap();
        for limb in &skeleton.limbs {
            for pair in limb.nodes.windows(2) {
                assert!(pair[0].side.dot(pair[0].axis).abs() < 1e-4);
                // Поворот рамки не больше поворота самой оси.
                let turn = pair[0].axis.dot(pair[1].axis);
                assert!(pair[0].side.dot(pair[1].side) >= turn - 1e-4);
                assert!(pair[1].radius <= pair[0].radius + 1e-6);
            }
        }
    }
}
