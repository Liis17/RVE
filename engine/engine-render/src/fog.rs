//! Объёмный туман: описание объёма, проверка, план вида и тайловый 3D-шум. Vulkan — в `fog_gpu.rs`.

use crate::environment::inverse4x4;
use crate::{Frame, MAX_FOG_VOLUMES, RenderError, multiply_4x4, transform_4x4};
use ash::vk;
use engine_core::position::ViewOrigin;

/// Размер `FogVolume` в fog.frag: девять `vec4`.
const FOG_VOLUME_VECTORS: usize = 9;
/// Размер uniform-буфера объёмов вида.
pub(crate) const FOG_UNIFORM_SIZE: usize = MAX_FOG_VOLUMES * FOG_VOLUME_VECTORS * 16;
/// Сторона тайлового 3D-шума.
pub(crate) const FOG_NOISE_SIZE: u32 = 64;
/// Ячеек базовой октавы на период шума: `FogVolume::noise_scale` задаёт размер одной ячейки.
const NOISE_BASE_CELLS: u32 = 4;
/// Масштаб второго слоя шума; совпадает с `SECOND_LAYER_SCALE` в fog.frag.
const SECOND_LAYER_SCALE: f64 = 2.7;

/// Качество тумана: разрешение, шаги луча, тени и локальный свет.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum FogQuality {
    /// Четверть разрешения, 12 шагов, один слой шума, без теней и локального света.
    Low,
    /// Половина разрешения, 24 шага, два слоя шума и тени направленного света.
    #[default]
    Medium,
    /// Половина разрешения, 48 шагов, тени и локальные источники.
    High,
}

impl FogQuality {
    const fn steps(self) -> u32 {
        match self {
            Self::Low => 12,
            Self::Medium => 24,
            Self::High => 48,
        }
    }

    const fn divisor(self) -> u32 {
        match self {
            Self::Low => 4,
            Self::Medium | Self::High => 2,
        }
    }
}

/// Объём тумана в кадре: ориентированный бокс с центром в начале `transform`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogVolume {
    /// Мировая матрица по столбцам; масштаб умножается на `size`.
    pub transform: [[f32; 4]; 4],
    /// Полные размеры бокса по локальным осям, больше нуля.
    pub size: [f32; 3],
    /// Расстояние от граней, на котором плотность нарастает от нуля, метры.
    pub edge_softness: f32,
    /// Экспоненциальный спад плотности вверх по локальной оси Y, 1/м.
    pub height_falloff: f32,
    /// Линейный цвет рассеяния, каналы в `[0, 1]`.
    pub color: [f32; 3],
    /// Ослабление света, 1/м.
    pub density: f32,
    /// Предельная доля фона, которую туман закрывает, `[0, 1]`.
    pub opacity: f32,
    /// Размер клубов, метры, больше нуля.
    pub noise_scale: f32,
    /// Доля шума в плотности, `[0, 1]`.
    pub noise_strength: f32,
    /// Скорость ветра в мировых осях, м/с.
    pub wind: [f32; 3],
    /// Скорость клубления, м/с.
    pub turbulence: f32,
    /// Множитель рассеяния направленного и локального света.
    pub scattering: f32,
    /// Анизотропия Хеньи — Гринштейна, `[-0.9, 0.9]`; больше нуля — свечение к источнику.
    pub anisotropy: f32,
    pub receive_shadows: bool,
    pub quality: FogQuality,
}

impl Default for FogVolume {
    fn default() -> Self {
        Self {
            transform: crate::IDENTITY_MATRIX,
            size: [10.0, 4.0, 10.0],
            edge_softness: 1.0,
            height_falloff: 0.0,
            color: [1.0; 3],
            density: 0.15,
            opacity: 1.0,
            noise_scale: 3.0,
            noise_strength: 0.6,
            wind: [0.3, 0.0, 0.1],
            turbulence: 0.1,
            scattering: 0.5,
            anisotropy: 0.3,
            receive_shadows: true,
            quality: FogQuality::Medium,
        }
    }
}

impl FogVolume {
    /// Меняется ли туман со временем: нужны видимый шум и движение клубов.
    pub fn is_animated(&self) -> bool {
        self.density > 0.0
            && self.opacity > 0.0
            && self.noise_strength > 0.0
            && (self.turbulence > 0.0 || self.wind != [0.0; 3])
    }
}

/// Проверяет объёмы кадра. Вырожденная матрица допустима: такой объём не рисуется.
pub(crate) fn validate_fog_volumes(volumes: &[FogVolume]) -> Result<(), RenderError> {
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    let unit = |value: f32| (0.0..=1.0).contains(&value);
    let valid = volumes.iter().all(|volume| {
        volume
            .transform
            .iter()
            .flatten()
            .chain(&volume.wind)
            .all(|value| value.is_finite())
            && volume
                .size
                .iter()
                .chain([&volume.noise_scale])
                .all(|value| value.is_finite() && *value > 0.0)
            && [
                volume.edge_softness,
                volume.height_falloff,
                volume.density,
                volume.turbulence,
                volume.scattering,
            ]
            .into_iter()
            .all(non_negative)
            && volume
                .color
                .into_iter()
                .chain([volume.opacity, volume.noise_strength])
                .all(unit)
            && (-0.9..=0.9).contains(&volume.anisotropy)
    });
    if valid {
        Ok(())
    } else {
        Err(RenderError::InvalidConfig(
            "параметры объёма тумана вне допустимых диапазонов",
        ))
    }
}

/// Прямоугольник в пикселях уменьшенной цели: `[left, top, right, bottom)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FogRect(pub(crate) [u32; 4]);

impl FogRect {
    fn union(self, other: Self) -> Self {
        let ([a, b, c, d], [e, f, g, h]) = (self.0, other.0);
        Self([a.min(e), b.min(f), c.max(g), d.max(h)])
    }

    /// Расширяет прямоугольник на `margin` пикселей внутри `extent`.
    pub(crate) fn expanded(self, margin: u32, extent: vk::Extent2D) -> Self {
        let [left, top, right, bottom] = self.0;
        Self([
            left.saturating_sub(margin),
            top.saturating_sub(margin),
            (right + margin).min(extent.width),
            (bottom + margin).min(extent.height),
        ])
    }

    /// Переводит в пиксели цели, которая больше в `factor` раз.
    pub(crate) fn scaled(self, factor: u32, extent: vk::Extent2D) -> Self {
        let [left, top, right, bottom] = self.0.map(|value| value * factor);
        Self([
            left,
            top,
            right.min(extent.width),
            bottom.min(extent.height),
        ])
    }

    pub(crate) fn vk(self) -> vk::Rect2D {
        let [left, top, right, bottom] = self.0;
        vk::Rect2D {
            offset: vk::Offset2D {
                x: left as i32,
                y: top as i32,
            },
            extent: vk::Extent2D {
                width: right.saturating_sub(left),
                height: bottom.saturating_sub(top),
            },
        }
    }
}

/// Что рисует вид: упакованные объёмы от дальних к ближним и их области.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FogPlan {
    pub(crate) uniforms: Vec<u8>,
    /// Области объёмов в порядке `uniforms`.
    pub(crate) rects: Vec<FogRect>,
    pub(crate) bounds: FogRect,
    pub(crate) divisor: u32,
    /// Используемая часть цели, выделенной в половинном разрешении.
    pub(crate) extent: vk::Extent2D,
}

/// Размер уменьшенной цели с округлением вверх.
pub(crate) fn fog_extent(render_extent: vk::Extent2D, divisor: u32) -> vk::Extent2D {
    vk::Extent2D {
        width: render_extent.width.div_ceil(divisor).max(1),
        height: render_extent.height.div_ceil(divisor).max(1),
    }
}

/// Отбирает видимые объёмы и готовит данные вида. `None` — рисовать нечего.
///
/// Разрешение общее для вида и определяется лучшим качеством видимых объёмов. Сверх
/// `MAX_FOG_VOLUMES` остаются ближайшие к камере.
pub(crate) fn plan_fog(frame: &Frame<'_>, render_extent: vk::Extent2D) -> Option<FogPlan> {
    if frame.debug_view != crate::DebugView::Lit {
        return None;
    }
    let view_projection = multiply_4x4(frame.camera.projection, frame.camera.view);
    let mut visible: Vec<_> = frame
        .fog_volumes
        .iter()
        .filter(|volume| volume.density > 0.0 && volume.opacity > 0.0)
        .filter_map(|volume| {
            let mut model = volume.transform;
            for (column, size) in model.iter_mut().zip(volume.size) {
                *column = column.map(|value| value * size * 0.5);
            }
            let inverse = inverse4x4(model)?;
            let bounds = projected_bounds(multiply_4x4(view_projection, model))?;
            // До ближайшей точки бокса: внутри объёма расстояние равно нулю.
            let [x, y, z] = frame.camera.position;
            let unit = transform_4x4(inverse, [x, y, z, 1.0]).map(|value| value.clamp(-1.0, 1.0));
            let nearest = transform_4x4(model, [unit[0], unit[1], unit[2], 1.0]);
            let distance =
                (nearest[0] - x).powi(2) + (nearest[1] - y).powi(2) + (nearest[2] - z).powi(2);
            Some((volume, model, inverse, bounds, distance))
        })
        .collect();
    visible.sort_by(|left, right| left.4.total_cmp(&right.4));
    visible.truncate(MAX_FOG_VOLUMES);
    visible.reverse();
    let divisor = visible
        .iter()
        .map(|entry| entry.0.quality.divisor())
        .min()?;
    let extent = fog_extent(render_extent, divisor);
    let mut uniforms = Vec::with_capacity(visible.len() * FOG_VOLUME_VECTORS * 16);
    let mut rects = Vec::with_capacity(visible.len());
    for (volume, model, inverse, bounds, _) in &visible {
        for vector in volume_vectors(volume, model, inverse, frame.scene_time, frame.origin) {
            for value in vector {
                uniforms.extend_from_slice(&value.to_ne_bytes());
            }
        }
        rects.push(pixel_rect(*bounds, extent));
    }
    let bounds = rects.iter().copied().reduce(FogRect::union)?;
    Some(FogPlan {
        uniforms,
        rects,
        bounds,
        divisor,
        extent,
    })
}

/// Границы куба `[-1, 1]³` в NDC: `[min_x, min_y, max_x, max_y]`. `None` — куб вне пирамиды.
fn projected_bounds(clip_from_unit: [[f32; 4]; 4]) -> Option<[f32; 4]> {
    let corners: [[f32; 4]; 8] = std::array::from_fn(|index| {
        let side = |bit: usize| if index >> bit & 1 == 1 { 1.0 } else { -1.0 };
        transform_4x4(clip_from_unit, [side(0), side(1), side(2), 1.0])
    });
    let outside = |test: &dyn Fn(&[f32; 4]) -> bool| corners.iter().all(test);
    if outside(&|c| c[0] < -c[3])
        || outside(&|c| c[0] > c[3])
        || outside(&|c| c[1] < -c[3])
        || outside(&|c| c[1] > c[3])
        || outside(&|c| c[2] < 0.0)
        || outside(&|c| c[2] > c[3])
    {
        return None;
    }
    // Куб пересекает плоскость камеры: проекция углов не ограничивает его изображение.
    if corners.iter().any(|corner| corner[3] <= 1e-4) {
        return Some([-1.0, -1.0, 1.0, 1.0]);
    }
    let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for [x, y, _, w] in corners {
        let (x, y) = (x / w, y / w);
        bounds = [
            bounds[0].min(x),
            bounds[1].min(y),
            bounds[2].max(x),
            bounds[3].max(y),
        ];
    }
    Some(bounds)
}

/// Переводит NDC (Y вверх) в пиксели (Y вниз) с запасом в пиксель на jitter и округление.
fn pixel_rect([min_x, min_y, max_x, max_y]: [f32; 4], extent: vk::Extent2D) -> FogRect {
    let to_pixel = |ndc: f32, size: u32| (ndc * 0.5 + 0.5) * size as f32;
    let low = |value: f32| (value.floor() - 1.0).max(0.0) as u32;
    let high = |value: f32, size: u32| ((value.ceil() + 1.0).max(0.0) as u32).min(size);
    FogRect([
        low(to_pixel(min_x, extent.width)).min(extent.width - 1),
        low(to_pixel(-max_y, extent.height)).min(extent.height - 1),
        high(to_pixel(max_x, extent.width), extent.width),
        high(to_pixel(-min_y, extent.height), extent.height),
    ])
}

/// Поля `FogVolume` шейдера в порядке объявления.
fn volume_vectors(
    volume: &FogVolume,
    model: &[[f32; 4]; 4],
    inverse: &[[f32; 4]; 4],
    scene_time: f64,
    origin: ViewOrigin,
) -> [[f32; 4]; FOG_VOLUME_VECTORS] {
    let row = |index: usize| std::array::from_fn(|column| inverse[column][index]);
    let half = |axis: usize| {
        let [x, y, z, _] = model[axis];
        (x * x + y * y + z * z).sqrt()
    };
    let period = f64::from(volume.noise_scale) * f64::from(NOISE_BASE_CELLS);
    let [first, second] = noise_offsets(volume, scene_time, period, origin);
    let flag = |value: bool| if value { 1.0 } else { 0.0 };
    let detailed = volume.quality != FogQuality::Low;
    let [red, green, blue] = volume.color;
    [
        row(0),
        row(1),
        row(2),
        [half(0), half(1), half(2), volume.edge_softness],
        [red, green, blue, volume.density],
        [
            volume.opacity,
            volume.height_falloff,
            (1.0 / period) as f32,
            volume.noise_strength,
        ],
        [first[0], first[1], first[2], volume.scattering],
        [second[0], second[1], second[2], volume.anisotropy],
        [
            volume.quality.steps() as f32,
            flag(volume.receive_shadows && detailed),
            flag(volume.quality == FogQuality::High),
            flag(detailed),
        ],
    ]
}

/// Смещения двух слоёв шума в долях периода. Дробная часть берётся в f64: шум тайловый, поэтому
/// перенос через период не виден, а точность не падает в долгих сессиях. Сюда же входит точка
/// отсчёта вида: шейдер считает координату шума от неё, а сам шум неподвижен в мире.
pub(crate) fn noise_offsets(
    volume: &FogVolume,
    scene_time: f64,
    period: f64,
    origin: ViewOrigin,
) -> [[f32; 3]; 2] {
    const DRIFT: [[f64; 3]; 2] = [[0.61, 0.52, -0.60], [-0.55, 0.64, 0.53]];
    let time = if scene_time.is_finite() {
        scene_time
    } else {
        0.0
    };
    let origin = origin.to_meters();
    // Множители шейдера: координата точки отсчёта должна продолжать координату позиции.
    let frequency = f64::from((1.0 / period) as f32);
    [(0, 1.0), (1, SECOND_LAYER_SCALE)].map(|(layer, scale)| {
        std::array::from_fn(|axis| {
            let velocity =
                f64::from(volume.wind[axis]) + f64::from(volume.turbulence) * DRIFT[layer][axis];
            ((origin[axis] * frequency - velocity * time / period) * scale).rem_euclid(1.0) as f32
        })
    })
}

/// Тексели шума `FOG_NOISE_SIZE³` в порядке x, y, z: R и G — независимые fBm в `[0, 1]`.
pub(crate) fn fog_noise() -> Vec<[f32; 3]> {
    let size = FOG_NOISE_SIZE;
    let mut texels = Vec::with_capacity((size as usize).pow(3));
    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                let point = [x, y, z].map(|value| value as f32 / size as f32);
                texels.push([fbm(point, 0), fbm(point, 97), 0.0]);
            }
        }
    }
    for channel in 0..2 {
        let (low, high) = texels
            .iter()
            .fold((f32::MAX, f32::MIN), |(low, high), texel| {
                (low.min(texel[channel]), high.max(texel[channel]))
            });
        for texel in &mut texels {
            texel[channel] = (texel[channel] - low) / (high - low);
        }
    }
    texels
}

fn fbm(point: [f32; 3], seed: u32) -> f32 {
    let mut sum = 0.0;
    let mut amplitude = 0.5;
    let mut cells = NOISE_BASE_CELLS;
    for octave in 0..3 {
        sum += amplitude
            * value_noise(
                point.map(|value| value * cells as f32),
                cells,
                seed + octave,
            );
        amplitude *= 0.5;
        cells *= 2;
    }
    sum
}

/// Value noise с периодом `cells` по каждой оси.
fn value_noise(point: [f32; 3], cells: u32, seed: u32) -> f32 {
    let base = point.map(|value| value.floor() as u32);
    let fade: [f32; 3] = std::array::from_fn(|axis| {
        let t = point[axis] - base[axis] as f32;
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    });
    (0..8)
        .map(|corner| {
            let bit = |axis: usize| (corner >> axis & 1) as u32;
            let weight: f32 = (0..3)
                .map(|axis| {
                    if bit(axis) == 1 {
                        fade[axis]
                    } else {
                        1.0 - fade[axis]
                    }
                })
                .product();
            let cell: [u32; 3] = std::array::from_fn(|axis| (base[axis] + bit(axis)) % cells);
            weight * lattice(cell, seed)
        })
        .sum()
}

fn lattice([x, y, z]: [u32; 3], seed: u32) -> f32 {
    let mut hash = x
        .wrapping_mul(0x8da6_b343)
        .wrapping_add(y.wrapping_mul(0xd816_3841))
        .wrapping_add(z.wrapping_mul(0xcb1a_b31f))
        .wrapping_add(seed.wrapping_mul(0x9e37_79b9));
    hash = (hash ^ hash >> 16).wrapping_mul(0x7feb_352d);
    hash = (hash ^ hash >> 15).wrapping_mul(0x846c_a68b);
    (hash ^ hash >> 16) as f32 / u32::MAX as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DebugView, DirectionalLight, FrameCamera, IDENTITY_MATRIX, ViewSettings};

    const EXTENT: vk::Extent2D = vk::Extent2D {
        width: 801,
        height: 600,
    };

    /// Перспектива вдоль -Z: near 0.1, far 100, поле зрения 90°.
    fn frame(volumes: &[FogVolume]) -> Frame<'_> {
        let (near, far) = (0.1_f32, 100.0_f32);
        let mut projection = [[0.0; 4]; 4];
        projection[0][0] = 1.0;
        projection[1][1] = 1.0;
        projection[2][2] = far / (near - far);
        projection[2][3] = -1.0;
        projection[3][2] = near * far / (near - far);
        Frame {
            origin: ViewOrigin::Absolute,
            light_positions: &[],
            probe_draws: None,
            wind: Default::default(),
            scene_time: 0.0,
            clear_color: [0.0; 4],
            camera: FrameCamera {
                view: IDENTITY_MATRIX,
                projection,
                position: [0.0; 3],
            },
            environment: None,
            shadow_cascades: &[],
            light: DirectionalLight::default(),
            lights: &[],
            local_light_shadows: &[],
            draws: &[],
            joint_palettes: &[],
            overlay: &[],
            ui: &[],
            debug_view: DebugView::Lit,
            view: ViewSettings::default(),
            reset_history: false,
            particles: &[],
            particle_step: 0.0,
            ribbons: Default::default(),
            terrains: &[],
            fog_volumes: volumes,
            decals: &[],
            reflection_probes: &[],
        }
    }

    fn volume_at(z: f32) -> FogVolume {
        let mut volume = FogVolume {
            size: [2.0; 3],
            ..FogVolume::default()
        };
        volume.transform[3] = [0.0, 0.0, z, 1.0];
        volume
    }

    /// Значение `vec4` номер `vector` объёма `index` из uniform-данных.
    fn vector(plan: &FogPlan, index: usize, vector: usize) -> [f32; 4] {
        let start = (index * FOG_VOLUME_VECTORS + vector) * 16;
        std::array::from_fn(|component| {
            let offset = start + component * 4;
            f32::from_ne_bytes(plan.uniforms[offset..offset + 4].try_into().unwrap())
        })
    }

    #[test]
    fn fog_is_animated_only_while_visible_noise_moves() {
        let fog = FogVolume::default();
        assert!(fog.is_animated());
        let still = FogVolume {
            wind: [0.0; 3],
            turbulence: 0.0,
            ..fog
        };
        assert!(!still.is_animated());
        for turbulence in [0.0, 0.2] {
            let moving = FogVolume {
                turbulence,
                ..still
            };
            assert_eq!(moving.is_animated(), turbulence > 0.0);
        }
        for hidden in [
            FogVolume {
                density: 0.0,
                ..fog
            },
            FogVolume {
                opacity: 0.0,
                ..fog
            },
            FogVolume {
                noise_strength: 0.0,
                ..fog
            },
        ] {
            assert!(!hidden.is_animated());
        }
    }

    #[test]
    fn invisible_volumes_do_not_create_a_pass() {
        let mut transparent = volume_at(-10.0);
        transparent.opacity = 0.0;
        let mut empty = volume_at(-10.0);
        empty.density = 0.0;
        let mut collapsed = volume_at(-10.0);
        collapsed.transform[1] = [0.0; 4];
        for volume in [
            volume_at(10.0),
            volume_at(-200.0),
            transparent,
            empty,
            collapsed,
        ] {
            assert_eq!(plan_fog(&frame(&[volume]), EXTENT), None);
        }
        assert_eq!(plan_fog(&frame(&[]), EXTENT), None);
        let visible = [volume_at(-10.0)];
        let mut normals = frame(&visible);
        normals.debug_view = DebugView::Normals;
        assert_eq!(plan_fog(&normals, EXTENT), None);
    }

    #[test]
    fn volume_covers_only_its_projection_unless_the_camera_is_inside() {
        let plan = plan_fog(&frame(&[volume_at(-10.0)]), EXTENT).unwrap();
        assert_eq!((plan.extent.width, plan.extent.height), (401, 300));
        let [left, top, right, bottom] = plan.bounds.0;
        // Ближняя грань на расстоянии 9: полуширина 1/9 половины кадра.
        assert!((177..=178).contains(&left) && (223..=225).contains(&right));
        assert!((131..=133).contains(&top) && (167..=169).contains(&bottom));

        let inside = plan_fog(&frame(&[volume_at(0.0)]), EXTENT).unwrap();
        assert_eq!(inside.bounds, FogRect([0, 0, 401, 300]));
    }

    #[test]
    fn far_volumes_are_drawn_first_and_the_farthest_are_dropped_over_the_limit() {
        let volumes: Vec<_> = (0..MAX_FOG_VOLUMES + 3)
            .map(|index| {
                let mut volume = volume_at(-5.0 - index as f32 * 3.0);
                volume.density = index as f32 + 1.0;
                volume
            })
            .collect();
        let plan = plan_fog(&frame(&volumes), EXTENT).unwrap();
        assert_eq!(plan.rects.len(), MAX_FOG_VOLUMES);
        assert!(plan.uniforms.len() <= FOG_UNIFORM_SIZE);
        assert_eq!(vector(&plan, 0, 4)[3], MAX_FOG_VOLUMES as f32);
        assert_eq!(vector(&plan, MAX_FOG_VOLUMES - 1, 4)[3], 1.0);
    }

    #[test]
    fn quality_controls_steps_resolution_and_lighting() {
        let with = |quality| FogVolume {
            quality,
            ..volume_at(-10.0)
        };
        let low = plan_fog(&frame(&[with(FogQuality::Low)]), EXTENT).unwrap();
        assert_eq!(
            (low.divisor, vector(&low, 0, 8)),
            (4, [12.0, 0.0, 0.0, 0.0])
        );
        let medium = plan_fog(&frame(&[with(FogQuality::Medium)]), EXTENT).unwrap();
        assert_eq!(
            (medium.divisor, vector(&medium, 0, 8)),
            (2, [24.0, 1.0, 0.0, 1.0])
        );
        let high = plan_fog(&frame(&[with(FogQuality::High)]), EXTENT).unwrap();
        assert_eq!(
            (high.divisor, vector(&high, 0, 8)),
            (2, [48.0, 1.0, 1.0, 1.0])
        );
        let mixed = [with(FogQuality::Low), with(FogQuality::High)];
        assert_eq!(plan_fog(&frame(&mixed), EXTENT).unwrap().divisor, 2);
    }

    #[test]
    fn unit_rows_map_the_scaled_box_to_the_cube() {
        let mut volume = volume_at(-10.0);
        volume.size = [4.0, 2.0, 6.0];
        volume.transform[0][0] = 2.0;
        let plan = plan_fog(&frame(&[volume]), EXTENT).unwrap();
        let corner = [4.0, 1.0, -7.0, 1.0];
        for row in 0..3 {
            let mapped: f32 = vector(&plan, 0, row)
                .iter()
                .zip(corner)
                .map(|(left, right)| left * right)
                .sum();
            assert!((mapped - 1.0).abs() < 1e-5);
        }
        assert_eq!(vector(&plan, 0, 3)[..3], [4.0, 1.0, 3.0]);
    }

    #[test]
    fn noise_moves_with_time_and_stays_in_one_period() {
        let volume = volume_at(-10.0);
        let period = f64::from(volume.noise_scale) * f64::from(NOISE_BASE_CELLS);
        let start = noise_offsets(&volume, 0.0, period, ViewOrigin::Absolute);
        assert_eq!(start, [[0.0; 3]; 2]);
        assert_ne!(
            noise_offsets(&volume, 1.0, period, ViewOrigin::Absolute),
            start
        );
        let late = noise_offsets(&volume, 1.0e7, period, ViewOrigin::Absolute);
        assert!(
            late.iter()
                .flatten()
                .all(|value| (0.0..=1.0).contains(value))
        );
        let calm = FogVolume {
            wind: [0.0; 3],
            turbulence: 0.0,
            ..volume
        };
        assert_eq!(
            noise_offsets(&calm, 50.0, period, ViewOrigin::Absolute),
            start
        );
    }

    #[test]
    fn noise_is_normalized_and_tiles_without_a_seam() {
        let texels = fog_noise();
        let size = FOG_NOISE_SIZE as usize;
        assert_eq!(texels.len(), size.pow(3));
        let at = |x: usize, y: usize, z: usize| texels[(z * size + y) * size + x];
        let mut inner = 0.0_f32;
        let mut seam = 0.0_f32;
        for a in 0..size {
            for b in 0..size {
                for channel in 0..2 {
                    inner = inner.max((at(1, a, b)[channel] - at(0, a, b)[channel]).abs());
                    for (first, last) in [
                        (at(0, a, b), at(size - 1, a, b)),
                        (at(a, 0, b), at(a, size - 1, b)),
                        (at(a, b, 0), at(a, b, size - 1)),
                    ] {
                        seam = seam.max((first[channel] - last[channel]).abs());
                    }
                }
            }
        }
        // Шов не резче соседних текселей внутри периода.
        assert!(seam < inner * 2.0, "{seam} {inner}");
        assert!(
            texels
                .iter()
                .all(|[r, g, _]| (0.0..=1.0).contains(r) && (0.0..=1.0).contains(g))
        );
    }

    #[test]
    fn invalid_parameters_are_rejected() {
        assert!(validate_fog_volumes(&[FogVolume::default()]).is_ok());
        let cases: [fn(&mut FogVolume); 8] = [
            |volume| volume.size[1] = 0.0,
            |volume| volume.noise_scale = 0.0,
            |volume| volume.density = -1.0,
            |volume| volume.opacity = 1.5,
            |volume| volume.color[0] = 2.0,
            |volume| volume.anisotropy = 1.0,
            |volume| volume.wind[2] = f32::NAN,
            |volume| volume.transform[3][0] = f32::INFINITY,
        ];
        for change in cases {
            let mut volume = FogVolume::default();
            change(&mut volume);
            assert!(validate_fog_volumes(&[volume]).is_err());
        }
    }
}
