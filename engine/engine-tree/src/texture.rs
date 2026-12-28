use crate::foliage::smoothstep;
use crate::rng::{Rng, mix};
use crate::skeleton::GOLDEN_ANGLE;
use crate::{FoliageLayout, LeafShape, Leaves, TreeAsset, TreeStyle};
use std::f32::consts::PI;

/// Пиксели RGBA8 по строкам сверху вниз.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Процедурная кора: бесшовная albedo (sRGB) и карта нормалей (linear) для realistic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarkTextures {
    pub albedo: TreeTexture,
    pub normal: Option<TreeTexture>,
}

const BARK_SIZE: usize = 512;
const PS1_SIZE: usize = 64;
/// Ячеек по стороне процедурного атласа: четыре варианта листа.
const ATLAS_GRID: usize = 2;
/// Поле внутри ячейки, доля её стороны: соседние варианты не смешиваются в mip-уровнях.
const CELL_PADDING: f32 = 1.0 / 32.0;
/// Оттенков в палитре ps1.
const PS1_LEVELS: usize = 12;

/// Раскладка карточек в текстуре листвы.
pub(crate) struct LeafCells {
    grid: usize,
    padding: f32,
    /// Полуширина карточки в долях её длины: пустые поля узкого листа не попадают в меш.
    pub half_width: f32,
}

pub(crate) fn leaf_cells(leaves: &Leaves) -> LeafCells {
    if leaves.texture.is_some() {
        return LeafCells {
            grid: 1,
            padding: 0.0,
            half_width: 0.5,
        };
    }
    LeafCells {
        grid: ATLAS_GRID,
        padding: CELL_PADDING,
        half_width: match leaves.shape {
            _ if leaves.per_card > 1 => 0.5,
            LeafShape::Round => 0.5,
            LeafShape::Oval => 0.38,
            LeafShape::Pointed => 0.36,
            LeafShape::Needle => 0.1,
        },
    }
}

impl LeafCells {
    pub fn count(&self) -> usize {
        self.grid * self.grid
    }

    /// `x` — `-0.5..0.5` поперёк листа, `y` — `0..1` от черешка к кончику.
    pub fn uv(&self, cell: usize, x: f32, y: f32) -> [f32; 2] {
        let scale = 1.0 - 2.0 * self.padding;
        let grid = self.grid as f32;
        [
            ((cell % self.grid) as f32 + 0.5 + x * scale) / grid,
            ((cell / self.grid) as f32 + 0.5 + (0.5 - y) * scale) / grid,
        ]
    }
}

/// Кора: высота одна и та же для albedo и нормалей.
pub fn bark_textures(tree: &TreeAsset) -> BarkTextures {
    let size = match tree.style {
        TreeStyle::Realistic => BARK_SIZE,
        TreeStyle::Ps1 => PS1_SIZE,
    };
    let noise = Noise::new(tree.seed);
    let mut heights = Vec::with_capacity(size * size);
    let mut grain = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let (u, v) = (x as f32 / size as f32, y as f32 / size as f32);
            let warped = u + (noise.fbm(u, v, [4, 3], 2, 1) - 0.5) * 0.1;
            // Вытянутые вдоль ствола пластины с узкими трещинами и продольными волокнами.
            let fine = noise.fbm(warped, v, [32, 6], 3, 3);
            let crack = noise.cracks(warped + 0.02 * fine, v, [7, 2], 2) + 0.12 * (fine - 0.5);
            let plate = smoothstep(0.02, 0.34, crack);
            heights.push(0.62 * plate + 0.38 * fine);
            grain.push(noise.fbm(u, v, [4, 3], 2, 4));
        }
    }

    let luminance = |i: usize| 0.42 + 0.5 * heights[i] + 0.16 * (grain[i] - 0.5);
    if tree.style == TreeStyle::Ps1 {
        let luminance = (0..size * size).map(luminance).collect::<Vec<_>>();
        return BarkTextures {
            albedo: quantize(size, &luminance, &vec![1.0; size * size]),
            normal: None,
        };
    }

    let mut albedo = Vec::with_capacity(size * size * 4);
    let mut normal = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let i = y * size + x;
            let value = luminance(i);
            // Крупный шум немного уводит оттенок от тёплого к холодному.
            let tint = 0.05 * (grain[i] - 0.5);
            albedo.extend([
                to_byte(value * (1.0 + tint)),
                to_byte(value),
                to_byte(value * (1.0 - tint)),
                255,
            ]);
            let left = heights[y * size + (x + size - 1) % size];
            let right = heights[y * size + (x + 1) % size];
            let above = heights[(y + size - 1) % size * size + x];
            let below = heights[(y + 1) % size * size + x];
            // Ось +Y карты смотрит вверх изображения, как bitangent вершины.
            let (dx, dy) = ((left - right) * 5.0, (below - above) * 5.0);
            let scale = 0.5 / (dx * dx + dy * dy + 1.0).sqrt();
            normal.extend([
                to_byte(0.5 + dx * scale),
                to_byte(0.5 + dy * scale),
                to_byte(0.5 + scale),
                255,
            ]);
        }
    }
    BarkTextures {
        albedo: square(size, albedo),
        normal: Some(square(size, normal)),
    }
}

/// Атлас листьев: окрашенный рисунок (sRGB) и альфа силуэта.
pub fn leaf_texture(tree: &TreeAsset) -> TreeTexture {
    let mut texture = leaf_mask(tree);
    for pixel in texture.rgba.as_chunks_mut::<4>().0 {
        for (channel, tint) in pixel.iter_mut().zip(tree.leaves.texture_color) {
            *channel = ((u16::from(*channel) * u16::from(tint) + 127) / 255) as u8;
        }
    }
    texture
}

fn leaf_mask(tree: &TreeAsset) -> TreeTexture {
    let leaves = &tree.leaves;
    let size = match tree.style {
        // Рисуется вчетверо крупнее и усредняется в пиксели палитры.
        TreeStyle::Ps1 => PS1_SIZE * 4,
        TreeStyle::Realistic if leaves.per_card == 1 => 512,
        TreeStyle::Realistic => 1024,
    };
    let mut canvas = Canvas {
        size,
        luminance: vec![edge_luminance(leaves.outline); size * size],
        alpha: vec![0.0; size * size],
    };
    for cell in 0..ATLAS_GRID * ATLAS_GRID {
        draw_card(&mut canvas, tree, cell);
    }
    if tree.style == TreeStyle::Ps1 {
        let (luminance, alpha) = canvas.downsample(4);
        return quantize(PS1_SIZE, &luminance, &alpha);
    }
    let mut rgba = Vec::with_capacity(size * size * 4);
    for (&value, &alpha) in canvas.luminance.iter().zip(&canvas.alpha) {
        let value = to_byte(value);
        rgba.extend([value, value, value, to_byte(alpha)]);
    }
    square(size, rgba)
}

fn square(size: usize, rgba: Vec<u8>) -> TreeTexture {
    TreeTexture {
        width: size as u32,
        height: size as u32,
        rgba,
    }
}

/// Лист в координатах карточки: `x` — `-0.5..0.5`, `y` — `0..1` снизу вверх.
struct LeafStamp {
    base: [f32; 2],
    /// Угол от вертикали, радианы.
    angle: f32,
    length: f32,
    /// Множитель собственной ширины формы.
    width: f32,
    curve: f32,
    luminance: f32,
}

/// Полуширина листа и её производная, посчитанные заранее: формула дороже выборки.
struct Outline {
    shape: LeafShape,
    /// Значения на равномерной сетке `y`; концы повторены для интерполяции.
    samples: [[f32; 2]; Outline::STEPS + 2],
    max_width: f32,
}

impl Outline {
    const STEPS: usize = 128;

    fn new(shape: LeafShape) -> Self {
        let samples = std::array::from_fn(|i| {
            let y = (i as f32 / Self::STEPS as f32).min(1.0);
            let slope = leaf_half_width(shape, (y + 0.01).min(1.0))
                - leaf_half_width(shape, (y - 0.01).max(0.0));
            [leaf_half_width(shape, y), slope / 0.02]
        });
        Self {
            shape,
            samples,
            max_width: samples.iter().map(|sample| sample[0]).fold(0.0, f32::max),
        }
    }

    /// `y` в пределах `0..=1`.
    fn at(&self, y: f32) -> [f32; 2] {
        let position = y * Self::STEPS as f32;
        let i = position as usize;
        let k = position - i as f32;
        std::array::from_fn(|c| {
            self.samples[i][c] + (self.samples[i + 1][c] - self.samples[i][c]) * k
        })
    }
}

struct Canvas {
    size: usize,
    luminance: Vec<f32>,
    alpha: Vec<f32>,
}

fn draw_card(canvas: &mut Canvas, tree: &TreeAsset, cell: usize) {
    let leaves = &tree.leaves;
    let mut rng = Rng::new(tree.seed, 0x3_0000 + cell as u64);
    // Обводка ps1 не тоньше пикселя итоговой текстуры, иначе она пропадает при усреднении.
    let outline_width = match tree.style {
        TreeStyle::Realistic => 0.018,
        TreeStyle::Ps1 => (4 * ATLAS_GRID) as f32 / canvas.size as f32,
    };
    let outline = Outline::new(leaves.shape);
    if leaves.per_card == 1 {
        let stamp = LeafStamp {
            base: [0.0, 0.0],
            angle: 0.0,
            length: 1.0,
            width: rng.range(0.76, 1.0),
            curve: rng.signed() * 0.04,
            luminance: 0.92,
        };
        canvas.stamp(cell, &outline, &stamp, leaves.outline, outline_width);
        return;
    }

    let needle = leaves.shape == LeafShape::Needle;
    let count = leaves.per_card as f32;
    if tree.foliage.layout == FoliageLayout::Clusters && !needle {
        // Пучок для шапки: листья заполняют круг и чешуёй ложатся от кончика к основанию.
        let length = (1.35 / count.sqrt()).clamp(0.26, 0.5);
        let turn = rng.range(0.0, 2.0 * PI);
        let mut centers = (0..leaves.per_card)
            .map(|i| {
                let angle = turn + i as f32 * GOLDEN_ANGLE;
                let radius = (0.5 - 0.5 * length) * ((i as f32 + 0.5) / count).sqrt();
                [angle.sin() * radius, 0.5 + angle.cos() * radius]
            })
            .collect::<Vec<_>>();
        centers.sort_by(|a, b| b[1].total_cmp(&a[1]));
        for [x, y] in centers {
            // Лист отклоняется наружу от оси карточки.
            let angle = x * 2.6 + rng.signed() * 0.25;
            let half = length * 0.5;
            let stamp = LeafStamp {
                base: [x - angle.sin() * half, y - angle.cos() * half],
                angle,
                length: length * rng.range(0.85, 1.0),
                width: rng.range(0.9, 1.1),
                curve: rng.signed() * 0.05,
                luminance: rng.range(0.72, 0.98),
            };
            canvas.stamp(cell, &outline, &stamp, leaves.outline, outline_width);
        }
        return;
    }
    let bow = rng.signed() * 0.06;
    // Чем больше листьев на веточке, тем они мельче.
    let length = if needle {
        0.34
    } else {
        (1.15 / count.sqrt()).clamp(0.2, 0.5)
    };
    // Последний лист заканчивается у верхнего края карточки.
    let stem = |t: f32| [bow * (t * PI).sin(), t * (0.98 - length)];
    let twig = Outline::new(LeafShape::Needle);
    for i in 0..=24 {
        let stamp = LeafStamp {
            base: stem(i as f32 / 24.0),
            angle: 0.0,
            length: 0.06,
            width: 4.0,
            curve: 0.0,
            luminance: 0.55,
        };
        canvas.stamp(cell, &twig, &stamp, 0.0, outline_width);
    }
    // Последний лист продолжает стебель, остальные чередуются по сторонам.
    let spread = if needle { 0.95 } else { 1.15 };
    // Игла тоньше пикселя ps1 исчезла бы при усреднении.
    let thickness = match tree.style {
        TreeStyle::Ps1 if needle => 2.6,
        _ => 1.0,
    };
    for i in 0..leaves.per_card {
        let terminal = i + 1 == leaves.per_card;
        let side = if i % 2 == 0 { 1.0 } else { -1.0 };
        let (t, angle) = if terminal {
            (1.0, rng.signed() * 0.15)
        } else {
            let t = 0.1 + 0.88 * (i as f32 + rng.unit() * 0.5) / (count - 1.0);
            (t, side * (spread * (1.0 - 0.4 * t) + rng.signed() * 0.2))
        };
        let stamp = LeafStamp {
            base: stem(t),
            angle,
            length: length * rng.range(0.8, 1.0),
            width: rng.range(0.9, 1.1) * thickness,
            curve: rng.signed() * 0.06,
            luminance: rng.range(0.76, 0.98),
        };
        canvas.stamp(cell, &outline, &stamp, leaves.outline, outline_width);
    }
}

/// Полуширина листа в долях длины на высоте `y`.
fn leaf_half_width(shape: LeafShape, y: f32) -> f32 {
    let arch = |power: f32| (PI * y.powf(power)).sin().max(0.0);
    match shape {
        LeafShape::Round => 0.44 * arch(1.25).powf(0.5 + 0.22 * (1.0 - y)),
        LeafShape::Oval => 0.32 * arch(1.05).powf(0.7),
        LeafShape::Pointed => 0.3 * arch(0.75).powf(1.15),
        LeafShape::Needle => 0.03 * arch(1.0).powf(0.35),
    }
}

/// Яркость у силуэта; ею же заполнен фон, поэтому в mip-уровнях нет светлых ореолов.
fn edge_luminance(outline: f32) -> f32 {
    0.9 * (1.0 - 0.72 * outline)
}

impl Canvas {
    /// `rim` — сила обводки, `rim_width` — её ширина в долях карточки.
    fn stamp(&mut self, cell: usize, shape: &Outline, leaf: &LeafStamp, rim: f32, rim_width: f32) {
        let cell_size = self.size / ATLAS_GRID;
        let (left, top) = (cell % ATLAS_GRID * cell_size, cell / ATLAS_GRID * cell_size);
        let scale = cell_size as f32 * (1.0 - 2.0 * CELL_PADDING);
        let origin = [
            left as f32 + cell_size as f32 * 0.5,
            top as f32 + cell_size as f32 * (1.0 - CELL_PADDING),
        ];
        let (sin, cos) = leaf.angle.sin_cos();
        // Переход альфы занимает около трёх пикселей, его середина лежит на силуэте.
        let softness = 1.5 / scale;
        // Прямоугольник повёрнутого листа с изгибом и мягким краем.
        let along = leaf.length * 0.5;
        let across = leaf.length * (shape.max_width * leaf.width + leaf.curve.abs()) + softness;
        let bounds = |middle: f32, reach: f32, low: usize| {
            let clamp = |value: f32| (value.max(0.0) as usize).clamp(low, low + cell_size);
            clamp(middle - reach * scale)..clamp(middle + reach * scale + 1.0)
        };
        let columns = bounds(
            origin[0] + (leaf.base[0] + sin * along) * scale,
            sin.abs() * along + cos.abs() * across,
            left,
        );
        let rows = bounds(
            origin[1] - (leaf.base[1] + cos * along) * scale,
            cos.abs() * along + sin.abs() * across,
            top,
        );
        let edge = edge_luminance(rim) * leaf.luminance / 0.92;
        for row in rows {
            for column in columns.clone() {
                let px = (column as f32 + 0.5 - origin[0]) / scale - leaf.base[0];
                let py = (origin[1] - row as f32 - 0.5) / scale - leaf.base[1];
                let y = (px * sin + py * cos) / leaf.length;
                if !(0.0..=1.0).contains(&y) {
                    continue;
                }
                // Парабола вместо синуса: изгиб нужен в каждом пикселе.
                let x = (px * cos - py * sin) / leaf.length - leaf.curve * 4.0 * y * (1.0 - y);
                if x.abs() * leaf.length > across {
                    continue;
                }
                let [half, slope] = shape.at(y).map(|value| value * leaf.width);
                let distance = (half - x.abs()) / (1.0 + slope * slope).sqrt() * leaf.length;
                let alpha = (0.5 + distance / (2.0 * softness)).clamp(0.0, 1.0);
                if alpha == 0.0 {
                    continue;
                }
                let mut value = leaf.luminance * (0.94 + 0.08 * y);
                if shape.shape != LeafShape::Needle {
                    // Прожилка с боковыми жилками; одна половина листа чуть светлее другой.
                    let middle = (-(x / 0.012).powi(2)).exp() * (1.0 - y);
                    let lateral = ((y * 9.0 - x.abs() * 7.0) * PI).sin().abs();
                    let lateral = (1.0 - lateral / 0.22).max(0.0);
                    value *= (1.0 - 0.14 * middle) * (1.0 - 0.035 * lateral);
                    value *= if x > 0.0 { 1.02 } else { 0.98 };
                }
                if rim > 0.0 {
                    let inside = smoothstep(rim_width * 0.45, rim_width, distance);
                    value = edge + (value - edge) * inside;
                }
                let i = row * self.size + column;
                self.luminance[i] += (value - self.luminance[i]) * alpha;
                self.alpha[i] = self.alpha[i].max(alpha);
            }
        }
    }

    /// Среднее по блокам `factor`×`factor`; яркость взвешена покрытием.
    fn downsample(&self, factor: usize) -> (Vec<f32>, Vec<f32>) {
        let size = self.size / factor;
        let mut luminance = Vec::with_capacity(size * size);
        let mut alpha = Vec::with_capacity(size * size);
        for y in 0..size {
            for x in 0..size {
                let (mut sum, mut coverage) = (0.0, 0.0);
                for row in y * factor..(y + 1) * factor {
                    for column in x * factor..(x + 1) * factor {
                        let i = row * self.size + column;
                        sum += self.luminance[i] * self.alpha[i];
                        coverage += self.alpha[i];
                    }
                }
                luminance.push(if coverage > 0.0 { sum / coverage } else { 0.5 });
                alpha.push(coverage / (factor * factor) as f32);
            }
        }
        (luminance, alpha)
    }
}

/// Переводит яркость в палитру ps1 с упорядоченным дизерингом 4×4; альфа — только 0 или 255.
fn quantize(size: usize, luminance: &[f32], alpha: &[f32]) -> TreeTexture {
    const BAYER: [[f32; 4]; 4] = [
        [0.0, 8.0, 2.0, 10.0],
        [12.0, 4.0, 14.0, 6.0],
        [3.0, 11.0, 1.0, 9.0],
        [15.0, 7.0, 13.0, 5.0],
    ];
    let levels = (PS1_LEVELS - 1) as f32;
    let mut rgba = Vec::with_capacity(size * size * 4);
    for (i, (&value, &alpha)) in luminance.iter().zip(alpha).enumerate() {
        let threshold = (BAYER[i / size % 4][i % size % 4] + 0.5) / 16.0;
        let level = (value.clamp(0.0, 1.0) * levels + threshold)
            .floor()
            .min(levels)
            / levels;
        // Тени чуть холоднее света: сдвиг оттенка читается даже в короткой палитре.
        rgba.extend([
            to_byte(level * (0.94 + 0.06 * level)),
            to_byte(level),
            to_byte(level * (1.04 - 0.1 * level)),
            if alpha >= 0.5 { 255 } else { 0 },
        ]);
    }
    square(size, rgba)
}

fn to_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Периодический value noise: рисунок сходится на краях плитки при целых частотах.
struct Noise {
    seed: u64,
}

impl Noise {
    fn new(seed: u32) -> Self {
        Self {
            seed: mix(u64::from(seed) + 0x5eed),
        }
    }

    fn lattice(&self, x: i32, y: i32, period: [i32; 2], salt: u64) -> f32 {
        let x = x.rem_euclid(period[0]) as u64;
        let y = y.rem_euclid(period[1]) as u64;
        let hash = mix(self.seed ^ (x | (y << 16) | (salt << 32)));
        (hash >> 40) as f32 / (1_u32 << 24) as f32
    }

    fn value(&self, u: f32, v: f32, period: [i32; 2], salt: u64) -> f32 {
        let (x, y) = (u * period[0] as f32, v * period[1] as f32);
        let (x0, y0) = (x.floor(), y.floor());
        let fade = |t: f32| t * t * (3.0 - 2.0 * t);
        let (fx, fy) = (fade(x - x0), fade(y - y0));
        let at = |dx, dy| self.lattice(x0 as i32 + dx, y0 as i32 + dy, period, salt);
        let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
        let low = a + (b - a) * fx;
        let high = c + (d - c) * fx;
        low + (high - low) * fy
    }

    /// Разность расстояний до двух ближайших точек решётки: ноль на границе пластин.
    fn cracks(&self, u: f32, v: f32, period: [i32; 2], salt: u64) -> f32 {
        let (x, y) = (u * period[0] as f32, v * period[1] as f32);
        let (x0, y0) = (x.floor(), y.floor());
        let (mut nearest, mut second) = (f32::MAX, f32::MAX);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let cell = [x0 as i32 + dx, y0 as i32 + dy];
                let px = cell[0] as f32 + self.lattice(cell[0], cell[1], period, salt * 8);
                let py = cell[1] as f32 + self.lattice(cell[0], cell[1], period, salt * 8 + 1);
                let distance = ((px - x) * (px - x) + (py - y) * (py - y)).sqrt();
                if distance < nearest {
                    second = nearest;
                    nearest = distance;
                } else {
                    second = second.min(distance);
                }
            }
        }
        second - nearest
    }

    /// Сумма октав в `0..1`; `frequency` — целые частоты первой октавы.
    fn fbm(&self, u: f32, v: f32, frequency: [i32; 2], octaves: u32, salt: u64) -> f32 {
        let (mut sum, mut weight, mut total) = (0.0, 1.0, 0.0);
        for octave in 0..octaves {
            let period = frequency.map(|value| value << octave);
            sum += self.value(u, v, period, salt * 8 + u64::from(octave)) * weight;
            total += weight;
            weight *= 0.5;
        }
        sum / total
    }
}
