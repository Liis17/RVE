//! Сцена `--scene projectors`: проекторы с асимметричной картинкой на стене и полу.

use crate::content::Mesh;
use crate::scene::cube_mesh;
use engine_assets::{ModelMaterial, TextureData};
use engine_render::{
    LocalLight, LocalLightShadow, LocalLightShadowMatrices, ProjectorShape, ProjectorSource,
    SpotProjector, TextureId,
};
use engine_scene::light::spot_shadow_view_projection;
use glam::Vec3;

const WIDTH: u32 = 512;
const HEIGHT: u32 = 256;
const RANGE: f32 = 14.0;
/// Буквы R, V, E: строки по пять битов сверху вниз.
const GLYPHS: [[u8; 7]; 3] = [
    [
        0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
    ],
    [
        0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
    ],
    [
        0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
    ],
];

/// Надпись RVE в белой рамке; красный квадрат отмечает левый верхний угол, правый нижний прозрачен.
pub fn picture() -> TextureData {
    let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let border = x < 8 || y < 8 || x >= WIDTH - 8 || y >= HEIGHT - 8;
            let (column, row) = (x.wrapping_sub(88) / 20, y.wrapping_sub(58) / 20);
            let glyph = GLYPHS
                .get((column / 6) as usize)
                .and_then(|glyph| glyph.get(row as usize))
                .is_some_and(|bits| column % 6 < 5 && bits & (0b10000 >> (column % 6)) != 0);
            rgba.extend(if x < 56 && y < 56 {
                [255, 20, 20, 255]
            } else if x >= WIDTH - 56 && y >= HEIGHT - 56 {
                [255, 255, 255, 0]
            } else if border || glyph {
                [255; 4]
            } else {
                [20, 60, 150, 255]
            });
        }
    }
    TextureData {
        width: WIDTH,
        height: HEIGHT,
        rgba,
    }
}

/// Пол, стена и столб, который отбрасывает тень внутри первой проекции.
pub fn room() -> Vec<Mesh> {
    [
        ([0.0, -0.1, 0.0], [14.0, 0.2, 12.0]),
        ([0.0, 3.0, -4.1], [14.0, 6.0, 0.2]),
        ([-3.0, 1.0, -2.5], [0.3, 2.0, 0.3]),
    ]
    .map(|(center, size)| {
        let (mut vertices, indices) = cube_mesh();
        for vertex in &mut vertices {
            vertex.position =
                (Vec3::from(vertex.position) * Vec3::from(size) + Vec3::from(center)).to_array();
        }
        Mesh {
            vertices,
            indices,
            material: ModelMaterial {
                base_color: [0.8; 3],
                roughness: 0.9,
                ..ModelMaterial::default()
            },
            tree: None,
            environment: true,
        }
    })
    .into()
}

/// Прямоугольник с тенью, два перекрытых луча на стене, круг и белый прямоугольник на полу.
pub fn lights(picture: TextureId) -> (Vec<LocalLight>, Vec<LocalLightShadow>) {
    let source = Some(ProjectorSource::Texture(picture));
    let (rect, cone) = (ProjectorShape::Rect, ProjectorShape::Cone);
    let (wall, floor) = (Vec3::NEG_Z, Vec3::NEG_Y);
    let (roll_sin, roll_cos) = 20.0_f32.to_radians().sin_cos();
    let rolled = Vec3::new(roll_cos, roll_sin, 0.0);
    [
        (Vec3::new(-3.2, 2.2, 1.5), wall, Vec3::X, source, rect, 20.0),
        (Vec3::new(1.5, 2.6, 1.0), wall, rolled, source, rect, 24.0),
        (Vec3::new(3.6, 2.6, 1.0), wall, Vec3::X, source, cone, 18.0),
        (Vec3::new(1.2, 4.0, 1.6), floor, Vec3::X, source, cone, 18.0),
        (Vec3::new(-2.4, 4.0, 1.6), floor, Vec3::X, None, rect, 24.0),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(light_index, (position, direction, right, source, shape, inner))| {
            let outer = 24.0_f32;
            let light = LocalLight::Spot {
                position: position.to_array(),
                direction: direction.to_array(),
                color_intensity: [90.0; 3],
                range: RANGE,
                cos_inner_angle: f32::to_radians(inner).cos(),
                cos_outer_angle: outer.to_radians().cos(),
                projector: Some(SpotProjector {
                    source,
                    shape,
                    right: right.to_array(),
                }),
            };
            let matrix = spot_shadow_view_projection(position, direction, inner, outer, RANGE)
                .expect("demo spot has a shadow projection")
                .to_cols_array_2d();
            let shadow = LocalLightShadow {
                light_index,
                matrices: LocalLightShadowMatrices::Spot { matrix },
            };
            (light, shadow)
        },
    )
    .unzip()
}
