use crate::mesh::{TreeMesh, TreeVertex};
use crate::rng::Rng;
use crate::skeleton::{GOLDEN_ANGLE, Limb, Skeleton, perpendicular};
use crate::texture::{self, LeafCells};
use crate::{FoliageLayout, TreeAsset, TreeStyle};
use glam::{Quat, Vec3};
use std::f32::consts::{PI, TAU};

/// Шапка листвы: сплюснутый эллипсоид вокруг конца ветки.
struct Cap {
    center: Vec3,
    extent: Vec3,
    bend: f32,
    cards: u64,
}

/// Участок ветки с карточками вдоль оси.
struct Spray<'a> {
    limb: &'a Limb,
    start: f32,
    cards: u64,
}

/// Раскладка листвы: число карточек известно до построения меша.
pub(crate) struct Plan<'a> {
    tree: &'a TreeAsset,
    caps: Vec<Cap>,
    sprays: Vec<Spray<'a>>,
    cells: LeafCells,
}

/// Одна карточка листа или веточки.
struct Card {
    base: Vec3,
    /// Направление от черешка к кончику.
    direction: Vec3,
    /// Лицевая сторона.
    facing: Vec3,
    length: f32,
    cell: usize,
    color: Vec3,
    bend: f32,
    phase: f32,
}

pub(crate) fn plan<'a>(tree: &'a TreeAsset, skeleton: &'a Skeleton) -> Plan<'a> {
    let foliage = &tree.foliage;
    let mut plan = Plan {
        tree,
        caps: Vec::new(),
        sprays: Vec::new(),
        cells: texture::leaf_cells(&tree.leaves),
    };
    if foliage.density == 0.0 {
        return plan;
    }
    match foliage.layout {
        FoliageLayout::Clusters => {
            let mut rng = Rng::new(tree.seed, 3);
            let mut cap = |center: Vec3, bend: f32| {
                let radius = foliage.cluster_radius * (1.0 + 0.12 * rng.signed());
                let card_area =
                    f64::from(foliage.leaf_size).powi(2) * f64::from(plan.cells.half_width * 1.5);
                let sphere_area = 4.0 * std::f64::consts::PI * f64::from(radius).powi(2);
                let cards = (f64::from(foliage.density) * sphere_area / card_area).ceil() as u64;
                plan.caps.push(Cap {
                    center,
                    extent: Vec3::new(radius, radius * (1.0 - foliage.cluster_flatten), radius),
                    bend,
                    cards,
                });
            };
            for limb in &skeleton.limbs {
                if limb.level == 0 || limb.level == skeleton.last_level {
                    cap(limb.tip().position, limb.tip().bend);
                }
            }
            if skeleton.limbs.is_empty() {
                cap(Vec3::ZERO, 0.0);
            }
        }
        FoliageLayout::Branches => {
            for limb in &skeleton.limbs {
                // У веток, несущих следующий уровень, листва закрывает только конец.
                let start = if limb.level == skeleton.last_level {
                    foliage.start
                } else {
                    foliage.start.max(0.85)
                };
                let length = f64::from(limb.length() * (1.0 - start));
                let cards =
                    (f64::from(foliage.density) * length / f64::from(foliage.leaf_size)).ceil();
                plan.sprays.push(Spray {
                    limb,
                    start,
                    cards: cards as u64 + 1,
                });
            }
        }
    }
    plan
}

impl Plan<'_> {
    /// Сегментов по длине карточки: реалистичный лист слегка выгнут.
    fn segments(&self) -> usize {
        match self.tree.style {
            TreeStyle::Realistic => 2,
            TreeStyle::Ps1 => 1,
        }
    }

    /// Верхняя граница числа вершин: листья внутри соседних шапок не строятся.
    pub fn max_vertices(&self) -> u64 {
        let cards = self
            .caps
            .iter()
            .map(|cap| cap.cards)
            .chain(self.sprays.iter().map(|spray| spray.cards))
            .fold(0_u64, u64::saturating_add);
        cards.saturating_mul((self.segments() as u64 + 1) * 2)
    }

    /// Затенение точки шапками, кроме `own`: 1 — открыта.
    pub fn occlusion(&self, position: Vec3, own: Option<usize>) -> f32 {
        self.caps
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != own)
            .map(|(_, cap)| {
                let distance = ((position - cap.center) / cap.extent).length();
                0.5 + 0.5 * smoothstep(0.75, 1.5, distance)
            })
            .product::<f32>()
            .max(0.3)
    }

    pub fn build(&self) -> TreeMesh {
        let mut mesh = TreeMesh::default();
        mesh.vertices.reserve(self.max_vertices() as usize);
        for (index, cap) in self.caps.iter().enumerate() {
            self.push_cap(&mut mesh, index, cap);
        }
        if !self.sprays.is_empty() {
            self.push_sprays(&mut mesh);
        }
        mesh
    }

    fn push_cap(&self, mesh: &mut TreeMesh, index: usize, cap: &Cap) {
        let foliage = &self.tree.foliage;
        let mut rng = Rng::new(self.tree.seed, 0x1_0000 + index as u64);
        let first_azimuth = rng.range(0.0, TAU);
        let spacing = (4.0 * PI / cap.cards as f32).sqrt();
        for i in 0..cap.cards {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / cap.cards as f32;
            let azimuth = first_azimuth + i as f32 * GOLDEN_ANGLE;
            let ring = (1.0 - y * y).sqrt();
            let jitter =
                Vec3::new(rng.signed(), rng.signed(), rng.signed()) * (0.45 * spacing.min(1.0));
            let point = (Vec3::new(ring * azimuth.cos(), y, ring * azimuth.sin()) + jitter)
                .normalize_or(Vec3::Y);
            // Каждый четвёртый лист лежит глубже и закрывает просветы.
            let inner = i % 4 == 3;
            let depth = if inner {
                0.74
            } else {
                1.0 + 0.05 * rng.signed()
            };
            let length = foliage.leaf_size * (1.0 + foliage.size_variation * rng.signed());
            let normal = (point / cap.extent).normalize();
            let fallback = Vec3::new(azimuth.cos(), 0.0, azimuth.sin());
            let growth = Quat::from_axis_angle(normal, rng.signed() * 0.8)
                * perpendicular(fallback * 0.25 - Vec3::Y, normal);
            // На верхушке листья приподняты сильнее: силуэт остаётся лепестковым.
            let lift = if inner {
                0.4
            } else {
                1.0 + 0.6 * point.y.max(0.0)
            };
            let tilt = (foliage.tilt * lift * rng.range(0.5, 1.5))
                .min(90.0)
                .to_radians();
            let direction = growth * tilt.cos() + normal * tilt.sin();
            let facing = normal * tilt.cos() - growth * tilt.sin();
            // Лист касается шапки серединой, поэтому черешок утоплен.
            let base = cap.center + point * cap.extent * depth - direction * (length * 0.45);

            let cell = (rng.next() % self.cells.count() as u64) as usize;
            let mut shade = self.occlusion(base, Some(index));
            if inner {
                shade *= 0.55;
            }
            let light = smoothstep(-0.7, 0.95, point.y) * if inner { 0.4 } else { 1.0 };
            let color = self.leaf_color(&mut rng, light) * shade;
            let phase = rng.unit();
            // Листья внутри соседней шапки или под землёй не видны.
            let hidden = self.caps.iter().enumerate().any(|(other, cap)| {
                other != index && ((base - cap.center) / cap.extent).length() < 0.72
            });
            if hidden || base.y + direction.y * length * 0.5 < 0.0 {
                continue;
            }
            let bend = cap.bend + self.tree.wind.sway * 0.04 * base.distance(cap.center);
            self.push_card(
                mesh,
                &Card {
                    base,
                    direction,
                    facing,
                    length,
                    cell,
                    color,
                    bend,
                    phase,
                },
                |position| {
                    ((position - cap.center) / (cap.extent * cap.extent)).normalize_or(normal)
                },
                0.3,
            );
        }
    }

    fn push_sprays(&self, mesh: &mut TreeMesh) {
        let foliage = &self.tree.foliage;
        // Крона как эллипсоид: общий объём для нормалей и затенения внутренних карточек.
        let (min, max) = self
            .sprays
            .iter()
            .flat_map(|spray| [spray.limb.at(spray.start), *spray.limb.tip()])
            .fold(
                (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
                |(min, max), node| (min.min(node.position), max.max(node.position)),
            );
        let center = (min + max) * 0.5;
        let extent = (max - min) * 0.5 + Vec3::splat(foliage.leaf_size * 0.5);

        for (index, spray) in self.sprays.iter().enumerate() {
            let mut rng = Rng::new(self.tree.seed, 0x2_0000 + index as u64);
            let first_azimuth = rng.range(0.0, TAU);
            for i in 0..spray.cards {
                // Последняя карточка продолжает ветку.
                let terminal = i + 1 == spray.cards;
                let along = if terminal {
                    1.0
                } else {
                    (i as f32 + rng.unit()) / (spray.cards - 1) as f32
                };
                let node = spray.limb.at(spray.start + (1.0 - spray.start) * along);
                let azimuth = first_azimuth + i as f32 * GOLDEN_ANGLE;
                let right = perpendicular(node.axis.cross(Vec3::Y), node.axis);
                let up = right.cross(node.axis);
                // У горизонтальной ветки карточки растут в основном в стороны.
                let flat = 1.0 - 0.6 * (1.0 - node.axis.y.abs());
                let outward = (right * azimuth.cos() + up * azimuth.sin() * flat).normalize();
                let tilt = if terminal {
                    0.0
                } else {
                    (foliage.tilt * rng.range(0.75, 1.25))
                        .min(90.0)
                        .to_radians()
                };
                let direction = node.axis * tilt.cos() + outward * tilt.sin();
                let roll = Quat::from_axis_angle(direction, rng.signed() * 0.9);
                let facing = roll * perpendicular(Vec3::Y + outward * 0.35, direction);
                let length = foliage.leaf_size
                    * (1.0 + foliage.size_variation * rng.signed())
                    * (1.0 - 0.3 * along);
                let offset = (node.position - center) / extent;
                let depth = offset.length().min(1.0);
                let light = (0.25 + 0.75 * depth * depth) * smoothstep(-1.3, 0.7, offset.y);
                let color = self.leaf_color(&mut rng, light) * (0.55 + 0.45 * depth);
                let cell = (rng.next() % self.cells.count() as u64) as usize;
                let phase = rng.unit();
                self.push_card(
                    mesh,
                    &Card {
                        base: node.position,
                        direction,
                        facing,
                        length,
                        cell,
                        color,
                        bend: node.bend,
                        phase,
                    },
                    |position| {
                        let outside = (position - center) / (extent * extent);
                        outside.normalize_or(Vec3::Y) + Vec3::Y * 0.35
                    },
                    0.45,
                );
            }
        }
    }

    /// Цвет листа: `light` смешивает тёмный и светлый, разброс сдвигает оттенок и яркость.
    fn leaf_color(&self, rng: &mut Rng, light: f32) -> Vec3 {
        let leaves = &self.tree.leaves;
        let variation = leaves.color_variation;
        let light = (light + 0.35 * variation * rng.signed()).clamp(0.0, 1.0);
        let hue = rng.signed() * variation;
        let brightness = 1.0 + 0.3 * variation * rng.signed();
        let color = Vec3::from(leaves.color_dark).lerp(Vec3::from(leaves.color_light), light);
        color * Vec3::new(1.0 + 0.55 * hue, 1.0 + 0.08 * hue, 1.0 - 0.45 * hue) * brightness
    }

    /// `volume(position)` — нормаль объёма кроны, `detail` — примесь нормали самой карточки.
    fn push_card(
        &self,
        mesh: &mut TreeMesh,
        card: &Card,
        volume: impl Fn(Vec3) -> Vec3,
        detail: f32,
    ) {
        let segments = self.segments();
        let first = mesh.vertices.len() as u32;
        let right = card.direction.cross(card.facing);
        let half_width = card.length * self.cells.half_width;
        let droop = match self.tree.style {
            TreeStyle::Realistic => 0.16,
            TreeStyle::Ps1 => 0.0,
        };
        let flutter = self.tree.wind.flutter * 0.15 * card.length;
        for row in 0..=segments {
            let t = row as f32 / segments as f32;
            let middle = card.base + card.direction * (card.length * t)
                - card.facing * (card.length * droop * t * t);
            let leaf_normal = (card.facing + card.direction * (2.0 * droop * t)).normalize();
            for x in [-1.0_f32, 1.0] {
                let position = middle + right * (half_width * x);
                let normal = volume(position)
                    .normalize_or(card.facing)
                    .lerp(leaf_normal, detail)
                    .normalize_or(card.facing);
                let color = (card.color * (0.62 + 0.38 * t)).clamp(Vec3::ZERO, Vec3::ONE);
                mesh.vertices.push(TreeVertex {
                    position: position.into(),
                    normal: normal.into(),
                    uv: self.cells.uv(card.cell, x * self.cells.half_width, t),
                    tangent: perpendicular(right, normal).extend(1.0).into(),
                    color: color.into(),
                    bend: card.bend,
                    flutter: flutter * t,
                    phase: card.phase,
                });
            }
        }
        for row in 0..segments as u32 {
            let a = first + row * 2;
            mesh.indices.extend([a, a + 1, a + 3, a, a + 3, a + 2]);
        }
    }
}

pub(crate) fn smoothstep(low: f32, high: f32, value: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
