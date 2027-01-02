//! Геометрия и трансформации демонстрационной сцены sandbox.

use engine_assets::TextureData;
use engine_render::Vertex;
use engine_scene::CameraSettings;
use engine_scene::camera::{Camera, OrbitCamera};
use engine_scene::light::OrbitingSun;
use glam::camera::rh::proj::directx;
use glam::{Mat4, Vec3};

/// Демонстрационная сцена, выбираемая флагом `--scene`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scene {
    Triangle,
    Cube,
    #[default]
    Shadows,
    Materials,
    Clustered,
    Particles,
    /// Сетка падающих кубов на полу: физика, замеры шага, draw calls и отсечение.
    Stress,
    /// Процедурные чанки CDLOD, материалы terrain и источники теней.
    Terrain,
    /// Проекторы с картинкой на стене и полу; камера неподвижна.
    Projectors,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerrainCameraMode {
    #[default]
    Flyover,
    Flat,
    Slope,
}

impl TerrainCameraMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "flyover" => Some(Self::Flyover),
            "flat" => Some(Self::Flat),
            "slope" => Some(Self::Slope),
            _ => None,
        }
    }

    pub fn is_fixed(self) -> bool {
        self != Self::Flyover
    }

    pub fn scene_time(self, elapsed: f32) -> f32 {
        if self.is_fixed() { 0.0 } else { elapsed }
    }
}

/// Число кубов по стороне сетки `--scene stress`.
pub const STRESS_GRID: usize = 48;
const STRESS_SPACING: f32 = 0.35;
pub const STRESS_CUBE_SIZE: f32 = 0.18;
/// Половина стороны пола `--scene stress`; пол шире сетки, чтобы тени ложились на него.
pub const STRESS_FLOOR_HALF_EXTENT: f32 = 9.0;

const STRESS_CAMERA: OrbitCamera = OrbitCamera {
    target: Vec3::new(0.0, -1.0, 0.0),
    radius: 6.0,
    height: 2.5,
    angular_speed: std::f32::consts::TAU / 40.0,
    fov_narrow: std::f32::consts::FRAC_PI_4,
    near: 0.1,
    far: 100.0,
};

const SHADOWS_CAMERA: OrbitCamera = OrbitCamera {
    target: Vec3::ZERO,
    radius: 4.2,
    height: 1.5,
    angular_speed: std::f32::consts::TAU / 20.0,
    fov_narrow: std::f32::consts::FRAC_PI_4,
    near: 0.1,
    far: 100.0,
};

const PROJECTORS_CAMERA: OrbitCamera = OrbitCamera {
    target: Vec3::new(0.0, 1.8, -1.0),
    radius: 8.5,
    height: 2.6,
    angular_speed: 0.0,
    fov_narrow: std::f32::consts::FRAC_PI_4,
    near: 0.1,
    far: 100.0,
};

const MATERIALS_CAMERA: OrbitCamera = OrbitCamera {
    target: Vec3::new(0.0, -0.3, 0.0),
    radius: 7.4,
    height: 3.1,
    angular_speed: std::f32::consts::TAU / 40.0,
    fov_narrow: std::f32::consts::FRAC_PI_4,
    near: 0.1,
    far: 100.0,
};

const SHADOWS_SUN: OrbitingSun = OrbitingSun {
    elevation: std::f32::consts::PI * 55.0 / 180.0,
    start_azimuth: 0.0,
    angular_speed: -std::f32::consts::TAU / 12.0,
};

pub(super) const SHADOWS_LIGHT_COLOR: [f32; 3] = [1.0; 3];
pub(super) const SHADOWS_AMBIENT: [f32; 3] = [0.15; 3];

impl Scene {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "triangle" => Some(Self::Triangle),
            "cube" => Some(Self::Cube),
            "shadows" => Some(Self::Shadows),
            "materials" => Some(Self::Materials),
            "clustered" => Some(Self::Clustered),
            "particles" => Some(Self::Particles),
            "stress" => Some(Self::Stress),
            "terrain" => Some(Self::Terrain),
            "projectors" => Some(Self::Projectors),
            _ => None,
        }
    }

    pub fn mesh(self) -> (Vec<Vertex>, Vec<u32>) {
        match self {
            Self::Triangle => (TRIANGLE_VERTICES.to_vec(), TRIANGLE_INDICES.to_vec()),
            Self::Cube
            | Self::Shadows
            | Self::Clustered
            | Self::Particles
            | Self::Stress
            | Self::Terrain
            | Self::Projectors => cube_mesh(),
            Self::Materials => uv_sphere_mesh(Vec3::ZERO, 1.0),
        }
    }

    /// Текстура сцены; треугольник рисуется цветом вершин без текстуры.
    pub fn texture(self) -> Option<TextureData> {
        match self {
            Self::Triangle => None,
            Self::Cube
            | Self::Shadows
            | Self::Clustered
            | Self::Particles
            | Self::Stress
            | Self::Terrain => Some(checker_texture()),
            Self::Materials | Self::Projectors => None,
        }
    }

    pub fn view_projection(
        self,
        elapsed: f32,
        width: u32,
        height: u32,
        settings: CameraSettings,
    ) -> Mat4 {
        match self {
            Self::Triangle => triangle_view_projection(width, height),
            Self::Cube => cube_view_projection(width, height),
            Self::Shadows
            | Self::Materials
            | Self::Clustered
            | Self::Particles
            | Self::Stress
            | Self::Terrain
            | Self::Projectors => self
                .camera_at(elapsed, settings)
                .expect("lit sandbox scenes have a camera")
                .view_projection(width, height),
        }
    }

    pub fn camera_at(self, elapsed: f32, settings: CameraSettings) -> Option<Camera> {
        self.camera_at_with_terrain_mode(elapsed, settings, TerrainCameraMode::Flyover)
    }

    pub fn camera_at_with_terrain_mode(
        self,
        elapsed: f32,
        settings: CameraSettings,
        terrain_mode: TerrainCameraMode,
    ) -> Option<Camera> {
        match self {
            Self::Triangle | Self::Cube => None,
            Self::Shadows | Self::Particles => Some(
                OrbitCamera {
                    fov_narrow: settings.projection.fov_deg.to_radians(),
                    near: settings.projection.near,
                    far: settings.projection.far,
                    ..SHADOWS_CAMERA
                }
                .camera_at(elapsed),
            ),
            Self::Materials | Self::Clustered => Some(MATERIALS_CAMERA.camera_at(elapsed)),
            Self::Stress => Some(STRESS_CAMERA.camera_at(elapsed)),
            Self::Terrain => Some(terrain_camera_at(elapsed, settings, terrain_mode)),
            Self::Projectors => Some(PROJECTORS_CAMERA.camera_at(0.0)),
        }
    }

    pub fn camera_position(self, elapsed: f32) -> [f32; 3] {
        self.camera_at(elapsed, CameraSettings::default())
            .map_or([0.0, 0.0, 3.0], |camera| camera.position.to_array())
    }

    pub fn model(self, elapsed: f32) -> Mat4 {
        match self {
            Self::Triangle => Mat4::from_rotation_z(elapsed),
            Self::Cube => cube_model(elapsed),
            Self::Shadows | Self::Clustered | Self::Particles => Mat4::from_rotation_z(elapsed),
            Self::Materials | Self::Stress | Self::Terrain | Self::Projectors => Mat4::IDENTITY,
        }
    }

    /// Мировые трансформации копий объекта сцены; кроме `Stress` объект один.
    pub fn copies(self) -> Vec<Mat4> {
        if self == Self::Terrain {
            return crate::terrain_scene::occlusion_cubes();
        }
        if self != Self::Stress {
            return vec![Mat4::IDENTITY];
        }
        let offset = (STRESS_GRID - 1) as f32 * STRESS_SPACING * 0.5;
        let y = -1.0 + STRESS_CUBE_SIZE * 0.5;
        (0..STRESS_GRID * STRESS_GRID)
            .map(|index| {
                let x = (index % STRESS_GRID) as f32 * STRESS_SPACING - offset;
                let z = (index / STRESS_GRID) as f32 * STRESS_SPACING - offset;
                Mat4::from_translation(Vec3::new(x, y, z))
                    * Mat4::from_scale(Vec3::splat(STRESS_CUBE_SIZE))
            })
            .collect()
    }
}

fn terrain_camera_at(elapsed: f32, settings: CameraSettings, mode: TerrainCameraMode) -> Camera {
    let fov_narrow = settings.projection.fov_deg.to_radians();
    let near = settings.projection.near;
    let far = settings.projection.far.max(900.0);
    let focus = Vec3::new(-128.0, 0.0, -128.0);
    let (position, target) = match mode {
        TerrainCameraMode::Flyover => {
            let angle = elapsed * std::f32::consts::TAU / 20.0;
            let altitude = 64.0 + 6.0 * (elapsed * 0.23).sin();
            (
                focus + Vec3::new(210.0 * angle.sin(), altitude, -210.0 * angle.cos()),
                focus,
            )
        }
        TerrainCameraMode::Flat => {
            let target = Vec3::new(-338.0, 9.0, -338.0);
            (target + Vec3::new(0.0, 80.0, -62.0), target)
        }
        TerrainCameraMode::Slope => {
            let global_x = 40.0_f64;
            let global_z = 32.0_f64;
            let target = Vec3::new(
                global_x as f32 - 128.0,
                crate::terrain_scene::height_meters(global_x, global_z, 0.0) as f32,
                global_z as f32 - 128.0,
            );
            (target + Vec3::new(72.0, 80.0, -82.0), target)
        }
    };
    Camera {
        position,
        target,
        up: Vec3::Y,
        fov_narrow,
        near,
        far,
    }
}

pub fn shadows_light_direction(elapsed: f32) -> Vec3 {
    SHADOWS_SUN.direction_at(elapsed)
}

/// Ten UV spheres form dielectric and metallic rows with the same roughness sweep.
pub fn material_sphere_meshes() -> Vec<(f32, f32, Vec<Vertex>, Vec<u32>)> {
    const ROUGHNESS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
    const SPACING: f32 = 1.1;
    const RADIUS: f32 = 0.38;
    const HEIGHT: f32 = -0.62;
    const ROW_Z: [f32; 2] = [0.65, -0.65];
    let mut spheres = Vec::with_capacity(ROUGHNESS.len() * 2);
    for (row_z, metallic) in ROW_Z.into_iter().zip([0.0, 1.0]) {
        for (column, roughness) in ROUGHNESS.into_iter().enumerate() {
            let x = (column as f32 - (ROUGHNESS.len() - 1) as f32 * 0.5) * SPACING;
            let center = Vec3::new(x, HEIGHT, row_z);
            let (vertices, indices) = uv_sphere_mesh(center, RADIUS);
            spheres.push((metallic, roughness, vertices, indices));
        }
    }
    spheres
}

fn uv_sphere_mesh(center: Vec3, radius: f32) -> (Vec<Vertex>, Vec<u32>) {
    const LONGITUDES: u32 = 32;
    const LATITUDES: u32 = 24;
    let mut vertices = Vec::with_capacity(((LONGITUDES + 1) * (LATITUDES + 1)) as usize);
    let mut indices = Vec::with_capacity((LONGITUDES * LATITUDES * 6) as usize);
    for latitude in 0..=LATITUDES {
        let v = latitude as f32 / LATITUDES as f32;
        let theta = std::f32::consts::PI * v;
        for longitude in 0..=LONGITUDES {
            let u = longitude as f32 / LONGITUDES as f32;
            let phi = std::f32::consts::TAU * u;
            let normal = Vec3::new(
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            );
            vertices.push(Vertex {
                position: (center + normal * radius).to_array(),
                normal: normal.to_array(),
                uv: [u, v],
                color: [1.0; 3],
                tangent: [0.0; 4],
            });
        }
    }
    let stride = LONGITUDES + 1;
    for latitude in 0..LATITUDES {
        for longitude in 0..LONGITUDES {
            let top_left = latitude * stride + longitude;
            let top_right = top_left + 1;
            let bottom_left = top_left + stride;
            let bottom_right = bottom_left + 1;
            indices.extend([
                top_left,
                top_right,
                bottom_right,
                top_left,
                bottom_right,
                bottom_left,
            ]);
        }
    }
    (vertices, indices)
}

/// Square floor beneath the material rows; UVs tile the procedural normal map.
pub fn materials_plane_mesh() -> (Vec<Vertex>, Vec<u32>) {
    tiled_plane_mesh(4.0, 4.0)
}

/// Квадратный пол на высоте −1 с обходом CCW со стороны +Y и UV, повторёнными `uv_tiles` раз.
pub fn tiled_plane_mesh(half_extent: f32, uv_tiles: f32) -> (Vec<Vertex>, Vec<u32>) {
    let positions = [
        [-half_extent, -1.0, -half_extent],
        [-half_extent, -1.0, half_extent],
        [half_extent, -1.0, half_extent],
        [half_extent, -1.0, -half_extent],
    ];
    let vertices = positions
        .into_iter()
        .zip([
            [0.0, 0.0],
            [0.0, uv_tiles],
            [uv_tiles, uv_tiles],
            [uv_tiles, 0.0],
        ])
        .map(|(position, uv)| Vertex {
            position,
            normal: [0.0, 1.0, 0.0],
            uv,
            color: [0.78, 0.78, 0.78],
            tangent: [0.0; 4],
        })
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Procedural periodic height field encoded as a tangent-space RGBA8 normal map.
pub fn sinusoidal_normal_texture() -> TextureData {
    const SIZE: u32 = 128;
    const PERIODS: f32 = 4.0;
    const AMPLITUDE: f32 = 0.025;
    let frequency = std::f32::consts::TAU * PERIODS;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        let v = y as f32 / SIZE as f32;
        for x in 0..SIZE {
            let u = x as f32 / SIZE as f32;
            let (u_wave, v_wave) = (frequency * u, frequency * v);
            let du = AMPLITUDE * frequency * u_wave.cos() * v_wave.sin();
            let dv = AMPLITUDE * frequency * u_wave.sin() * v_wave.cos();
            let normal = Vec3::new(-du, -dv, 1.0).normalize();
            rgba.extend(
                normal
                    .to_array()
                    .map(|component| ((component * 0.5 + 0.5) * 255.0).round() as u8),
            );
            rgba.push(255);
        }
    }
    TextureData {
        width: SIZE,
        height: SIZE,
        rgba,
    }
}

/// Квадратная плоскость 2×2 на высоте −1, с обходом CCW со стороны +Y.
pub fn plane_mesh() -> (Vec<Vertex>, Vec<u32>) {
    let positions = [
        [-1.0, -1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, -1.0, -1.0],
    ];
    let vertices = positions
        .into_iter()
        .zip([[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]])
        .map(|(position, uv)| Vertex {
            position,
            normal: [0.0, 1.0, 0.0],
            uv,
            color: [0.78, 0.78, 0.78],
            tangent: [0.0; 4],
        })
        .collect();
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

const TRIANGLE_NORMAL: [f32; 3] = [0.0, 0.0, 1.0];

pub const TRIANGLE_VERTICES: [Vertex; 3] = [
    Vertex {
        position: [0.0, 0.6, 0.0],
        normal: TRIANGLE_NORMAL,
        uv: [0.5, 0.0],
        color: [1.0, 0.0, 0.0],
        tangent: [0.0; 4],
    },
    Vertex {
        position: [-0.52, -0.3, 0.0],
        normal: TRIANGLE_NORMAL,
        uv: [0.0, 1.0],
        color: [0.0, 1.0, 0.0],
        tangent: [0.0; 4],
    },
    Vertex {
        position: [0.52, -0.3, 0.0],
        normal: TRIANGLE_NORMAL,
        uv: [1.0, 1.0],
        color: [0.0, 0.0, 1.0],
        tangent: [0.0; 4],
    },
];
pub const TRIANGLE_INDICES: [u32; 3] = [0, 1, 2];

/// Грани куба: внешняя нормаль и оси `u`, `v` текстуры, причём `u × v` равно нормали.
const CUBE_FACES: [[[f32; 3]; 3]; 6] = [
    [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
    [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
    [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]],
    [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    [[0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
];

/// Куб со стороной 1 и центром в начале координат: по 4 вершины на грань,
/// чтобы у каждой грани были свои нормаль и развёртка текстуры на весь квадрат.
pub fn cube_mesh() -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for [normal, u, v] in CUBE_FACES {
        let first = vertices.len() as u32;
        for (s, t) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            let position =
                Vec3::from(normal) * 0.5 + Vec3::from(u) * (s - 0.5) + Vec3::from(v) * (t - 0.5);
            vertices.push(Vertex {
                position: position.to_array(),
                normal,
                // Ось v текстуры направлена вниз, а ось v грани — вверх.
                uv: [s, 1.0 - t],
                color: [1.0, 1.0, 1.0],
                tangent: [0.0; 4],
            });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|offset| first + offset));
    }
    (vertices, indices)
}

/// Шахматная текстура 256x256 из клеток 32x32.
pub fn checker_texture() -> TextureData {
    const SIZE: u32 = 256;
    const CELL: u32 = 32;
    let rgba = (0..SIZE * SIZE)
        .flat_map(|index| {
            let (x, y) = (index % SIZE, index / SIZE);
            if (x / CELL + y / CELL).is_multiple_of(2) {
                [235, 235, 235, 255]
            } else {
                [40, 110, 200, 255]
            }
        })
        .collect();
    TextureData {
        width: SIZE,
        height: SIZE,
        rgba,
    }
}

/// Сохраняет пропорции треугольника при любом соотношении сторон окна.
pub fn triangle_view_projection(width: u32, height: u32) -> Mat4 {
    let aspect = aspect_ratio(width, height);
    let fit = if aspect >= 1.0 {
        Vec3::new(1.0 / aspect, 1.0, 1.0)
    } else {
        Vec3::new(1.0, aspect, 1.0)
    };
    Mat4::from_scale(fit)
}

/// Камера в точке z = 3 смотрит вдоль -Z.
///
/// Угол обзора 45° относится к более узкой стороне окна, поэтому куб виден целиком
/// и в горизонтальном, и в вертикальном окне.
pub fn cube_view_projection(width: u32, height: u32) -> Mat4 {
    let aspect = aspect_ratio(width, height);
    let half_fov_tan = 22.5_f32.to_radians().tan();
    let vertical_fov = 2.0 * (half_fov_tan / aspect.min(1.0)).atan();
    // Соглашение DirectX совпадает с контрактом renderer: Y вверх, глубина в [0, 1].
    let projection = directx::perspective(vertical_fov, aspect, 0.1, 100.0);
    let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0));
    projection * view
}

/// Вращает куб вокруг осей Y и X.
pub fn cube_model(elapsed: f32) -> Mat4 {
    Mat4::from_rotation_y(elapsed) * Mat4::from_rotation_x(elapsed * 0.7)
}

/// Отношение ширины к высоте; нулевые размеры свёрнутого окна считаются единицей.
fn aspect_ratio(width: u32, height: u32) -> f32 {
    width.max(1) as f32 / height.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::{
        CameraSettings, Scene, TRIANGLE_INDICES, TRIANGLE_VERTICES, TerrainCameraMode,
        checker_texture, cube_mesh, cube_model, cube_view_projection, material_sphere_meshes,
        materials_plane_mesh, plane_mesh, shadows_light_direction, sinusoidal_normal_texture,
        triangle_view_projection,
    };
    use glam::{Mat4, Vec3, Vec4};

    fn clip(transform: Mat4, position: [f32; 3]) -> Vec4 {
        transform * Vec3::from(position).extend(1.0)
    }

    fn triangle_transform(elapsed: f32, width: u32, height: u32) -> Mat4 {
        triangle_view_projection(width, height) * Scene::Triangle.model(elapsed)
    }

    #[test]
    fn triangle_indices_reference_existing_vertices() {
        assert!(
            TRIANGLE_INDICES
                .iter()
                .all(|&index| (index as usize) < TRIANGLE_VERTICES.len())
        );
    }

    #[test]
    fn triangle_stays_inside_clip_space_for_any_angle_and_window_shape() {
        for (width, height) in [(1280, 720), (720, 1280), (1, 1), (0, 0), (4000, 10)] {
            for step in 0..64 {
                let transform = triangle_transform(step as f32 * 0.1, width, height);
                for vertex in TRIANGLE_VERTICES {
                    let point = clip(transform, vertex.position);
                    assert!(point.x.abs() <= 1.0 && point.y.abs() <= 1.0, "{point:?}");
                    assert_eq!(point.w, 1.0);
                }
            }
        }
    }

    #[test]
    fn triangle_rotates_counter_clockwise_and_keeps_square_pixels() {
        let top = TRIANGLE_VERTICES[0].position;
        let quarter = clip(
            triangle_transform(std::f32::consts::FRAC_PI_2, 1280, 720),
            top,
        );
        assert!(
            (quarter.x - -0.6 * 720.0 / 1280.0).abs() < 1e-6,
            "{quarter:?}"
        );
        assert!(quarter.y.abs() < 1e-6, "{quarter:?}");

        let tall = clip(triangle_transform(0.0, 720, 1280), top);
        assert!((tall.y - 0.6 * 720.0 / 1280.0).abs() < 1e-6, "{tall:?}");
    }

    #[test]
    fn scenes_parse_by_name_and_default_to_shadows() {
        assert_eq!(Scene::parse("triangle"), Some(Scene::Triangle));
        assert_eq!(Scene::parse("cube"), Some(Scene::Cube));
        assert_eq!(Scene::parse("shadows"), Some(Scene::Shadows));
        assert_eq!(Scene::parse("materials"), Some(Scene::Materials));
        assert_eq!(Scene::parse("clustered"), Some(Scene::Clustered));
        assert_eq!(Scene::parse("particles"), Some(Scene::Particles));
        assert_eq!(Scene::parse("terrain"), Some(Scene::Terrain));
        assert_eq!(Scene::parse("projectors"), Some(Scene::Projectors));
        assert_eq!(Scene::parse("Cube"), None);
        assert_eq!(Scene::parse(""), None);
        assert_eq!(Scene::default(), Scene::Shadows);
        assert_eq!(Scene::Triangle.mesh().0, TRIANGLE_VERTICES);
        assert_eq!(Scene::Cube.mesh(), cube_mesh());
        assert_eq!(Scene::Shadows.mesh(), cube_mesh());
        assert_eq!(Scene::Clustered.mesh(), cube_mesh());
        assert!(Scene::Triangle.texture().is_none());
        assert!(Scene::Cube.texture().is_some());
        assert!(Scene::Shadows.texture().is_some());
        assert!(Scene::Materials.texture().is_none());
        assert!(Scene::Clustered.texture().is_some());
        assert_eq!(Scene::Terrain.copies().len(), 96);
    }

    #[test]
    fn terrain_camera_presets_are_finite_and_fixed_presets_do_not_move() {
        let settings = CameraSettings::default();
        for mode in [
            TerrainCameraMode::Flyover,
            TerrainCameraMode::Flat,
            TerrainCameraMode::Slope,
        ] {
            let first = Scene::Terrain
                .camera_at_with_terrain_mode(0.0, settings, mode)
                .unwrap();
            let later = Scene::Terrain
                .camera_at_with_terrain_mode(10.0, settings, mode)
                .unwrap();
            assert!(first.view_projection(1280, 720).is_finite());
            if mode.is_fixed() {
                assert_eq!(first, later);
            } else {
                assert_ne!(first.position, later.position);
            }
        }
    }

    #[test]
    fn material_sphere_rows_have_unit_normals_valid_indices_and_full_roughness_sweeps() {
        let spheres = material_sphere_meshes();
        assert_eq!(spheres.len(), 10);
        for (index, (metallic, roughness, vertices, indices)) in spheres.iter().enumerate() {
            assert_eq!(*metallic, if index < 5 { 0.0 } else { 1.0 });
            assert_eq!(*roughness, [0.0, 0.25, 0.5, 0.75, 1.0][index % 5]);
            assert!(indices.len().is_multiple_of(3));
            assert!(indices.iter().all(|&i| (i as usize) < vertices.len()));
            assert!(vertices.iter().all(|vertex| {
                let normal = Vec3::from(vertex.normal);
                normal.is_finite() && (normal.length() - 1.0).abs() < 1e-5
            }));
        }
    }

    #[test]
    fn material_sphere_rows_stay_inside_the_orbit_camera_view() {
        let spheres = material_sphere_meshes();
        for (width, height) in [(1280, 720), (720, 1280), (1000, 1000)] {
            for step in 0..40 {
                let elapsed = step as f32;
                let view_projection = Scene::Materials.view_projection(
                    elapsed,
                    width,
                    height,
                    CameraSettings::default(),
                );
                for vertex in spheres.iter().flat_map(|(_, _, vertices, _)| vertices) {
                    let point = clip(view_projection, vertex.position);
                    let ndc = point.truncate() / point.w;
                    assert!(point.w > 0.0, "{width}x{height} t={elapsed}: {point:?}");
                    assert!(
                        ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0,
                        "{width}x{height} t={elapsed}: {ndc:?}"
                    );
                    assert!(
                        (0.0..=1.0).contains(&ndc.z),
                        "{width}x{height} t={elapsed}: {ndc:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn procedural_sinusoidal_normal_map_decodes_to_unit_vectors() {
        let texture = sinusoidal_normal_texture();
        assert_eq!((texture.width, texture.height), (128, 128));
        assert_eq!(texture.rgba.len(), 128 * 128 * 4);
        for pixel in texture.rgba.as_chunks::<4>().0 {
            let normal = Vec3::new(
                f32::from(pixel[0]) / 255.0 * 2.0 - 1.0,
                f32::from(pixel[1]) / 255.0 * 2.0 - 1.0,
                f32::from(pixel[2]) / 255.0 * 2.0 - 1.0,
            );
            assert!((normal.length() - 1.0).abs() < 0.01, "{normal:?}");
            assert_eq!(pixel[3], 255);
        }
    }

    #[test]
    fn cube_faces_have_outward_normals_matching_winding_and_full_uv_squares() {
        let (vertices, indices) = cube_mesh();
        assert_eq!((vertices.len(), indices.len()), (24, 36));
        assert!(
            indices
                .iter()
                .all(|&index| (index as usize) < vertices.len())
        );
        for &triangle in indices.as_chunks::<3>().0 {
            let corners = triangle.map(|index| vertices[index as usize]);
            let points = corners.map(|vertex| Vec3::from(vertex.position));
            let winding = (points[1] - points[0]).cross(points[2] - points[0]);
            let normal = Vec3::from(corners[0].normal);
            // Нормаль единичная, общая для треугольника, смотрит от центра и совпадает с обходом CCW.
            assert!((normal.length() - 1.0).abs() < 1e-6);
            assert!(
                corners
                    .iter()
                    .all(|vertex| vertex.normal == corners[0].normal)
            );
            assert!(normal.dot(points[0]) > 0.0, "{triangle:?}");
            assert!(winding.normalize().dot(normal) > 0.999, "{triangle:?}");
        }
        for face in vertices.chunks(4) {
            let mut uvs = face.iter().map(|vertex| vertex.uv).collect::<Vec<_>>();
            uvs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(uvs, [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]]);
        }
    }

    #[test]
    fn cube_texture_top_row_matches_upward_face_axis() {
        let (vertices, _) = cube_mesh();
        // Передняя грань (+Z): верхние вершины имеют v = 0, то есть первую строку текстуры.
        let front = &vertices[16..20];
        assert!(front.iter().all(|vertex| vertex.normal == [0.0, 0.0, 1.0]));
        for vertex in front {
            assert_eq!(vertex.uv[1] == 0.0, vertex.position[1] > 0.0, "{vertex:?}");
        }
    }

    #[test]
    fn checker_texture_alternates_cells_and_has_expected_size() {
        let texture = checker_texture();
        assert_eq!((texture.width, texture.height), (256, 256));
        assert_eq!(texture.rgba.len(), 256 * 256 * 4);
        let texel = |x: usize, y: usize| &texture.rgba[(y * 256 + x) * 4..][..4];
        assert_eq!(texel(0, 0), texel(31, 31));
        assert_ne!(texel(0, 0), texel(32, 0));
        assert_ne!(texel(0, 0), texel(0, 32));
        assert_eq!(texel(0, 0), texel(32, 32));
        assert!(texture.rgba.chunks(4).all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn cube_projects_inside_view_with_depth_in_vulkan_range() {
        let (vertices, _) = cube_mesh();
        for (width, height) in [(1280, 720), (720, 1280), (0, 0), (1000, 1000)] {
            for step in 0..64 {
                let transform = cube_view_projection(width, height) * cube_model(step as f32 * 0.1);
                for vertex in &vertices {
                    let point = clip(transform, vertex.position);
                    let ndc = point.truncate() / point.w;
                    assert!(point.w > 0.0, "{point:?}");
                    assert!(ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0, "{ndc:?}");
                    assert!(ndc.z > 0.0 && ndc.z < 1.0, "{ndc:?}");
                }
            }
        }
    }

    #[test]
    fn nearer_cube_points_get_smaller_depth() {
        let transform = cube_view_projection(1280, 720) * cube_model(0.0);
        let front = clip(transform, [0.0, 0.0, 0.5]);
        let back = clip(transform, [0.0, 0.0, -0.5]);
        assert!(front.z / front.w < back.z / back.w);
    }

    #[test]
    fn plane_is_two_meters_square_at_y_minus_one_with_upward_winding() {
        let (vertices, indices) = plane_mesh();
        assert_eq!(vertices.len(), 4);
        assert_eq!(indices, [0, 1, 2, 0, 2, 3]);
        assert!(vertices.iter().all(|vertex| {
            vertex.position[1] == -1.0
                && (-1.0..=1.0).contains(&vertex.position[0])
                && (-1.0..=1.0).contains(&vertex.position[2])
                && vertex.normal == [0.0, 1.0, 0.0]
        }));
        for triangle in indices.as_chunks::<3>().0 {
            let points = triangle.map(|index| Vec3::from(vertices[index as usize].position));
            let winding = (points[1] - points[0]).cross(points[2] - points[0]);
            assert!(winding.dot(Vec3::Y) > 0.0);
        }
        assert_eq!(
            vertices.iter().map(|vertex| vertex.uv).collect::<Vec<_>>(),
            [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]
        );
    }

    #[test]
    fn materials_plane_triangles_follow_their_upward_normals() {
        let (vertices, indices) = materials_plane_mesh();
        assert_eq!(indices, [0, 1, 2, 0, 2, 3]);
        for triangle in indices.as_chunks::<3>().0 {
            let points = triangle.map(|index| Vec3::from(vertices[index as usize].position));
            let normal = Vec3::from(vertices[triangle[0] as usize].normal);
            assert!(
                (points[1] - points[0])
                    .cross(points[2] - points[0])
                    .dot(normal)
                    > 0.0
            );
        }
    }

    #[test]
    fn shadow_cube_rotates_around_z_and_stays_above_the_plane() {
        let (vertices, _) = cube_mesh();
        assert!(
            Scene::Shadows
                .model(1.73)
                .transform_point3(Vec3::Z)
                .abs_diff_eq(Vec3::Z, 1e-6)
        );
        for step in 0..64 {
            let model = Scene::Shadows.model(step as f32 * 0.13);
            for vertex in &vertices {
                assert!(model.transform_point3(Vec3::from(vertex.position)).y > -1.0);
            }
        }
    }

    #[test]
    fn shadow_scene_projects_cube_and_plane_inside_all_window_shapes() {
        let (cube_vertices, _) = cube_mesh();
        let (plane_vertices, _) = plane_mesh();
        for (width, height) in [(1280, 720), (720, 1280), (1000, 1000), (0, 0)] {
            for step in 0..64 {
                // Равномерные моменты проходят также через диагональные азимуты камеры.
                let elapsed = step as f32 * 20.0 / 64.0;
                let transform = Scene::Shadows.view_projection(
                    elapsed,
                    width,
                    height,
                    CameraSettings::default(),
                );
                let model = Scene::Shadows.model(elapsed);
                for position in cube_vertices
                    .iter()
                    .map(|vertex| model.transform_point3(Vec3::from(vertex.position)))
                    .chain(
                        plane_vertices
                            .iter()
                            .map(|vertex| Vec3::from(vertex.position)),
                    )
                {
                    let point = transform * position.extend(1.0);
                    let ndc = point.truncate() / point.w;
                    assert!(point.w > 0.0, "{width}x{height} t={elapsed}: {point:?}");
                    assert!(
                        ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0,
                        "{width}x{height} t={elapsed}: {ndc:?}"
                    );
                    assert!(
                        ndc.z > 0.0 && ndc.z < 1.0,
                        "{width}x{height} t={elapsed}: {ndc:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn shadow_scene_uses_camera_asset_projection_settings() {
        let defaults = CameraSettings::default();
        let mut narrow = defaults;
        narrow.projection.fov_deg = 30.0;
        narrow.projection.near = 0.5;
        narrow.projection.far = 500.0;
        assert_ne!(
            Scene::Shadows.view_projection(1.0, 1280, 720, defaults),
            Scene::Shadows.view_projection(1.0, 1280, 720, narrow)
        );
    }

    #[test]
    fn materials_showcase_keeps_its_own_orbit_camera_projection() {
        let defaults = CameraSettings::default();
        let mut different = defaults;
        different.projection.fov_deg = 30.0;
        different.projection.near = 0.5;
        different.projection.far = 500.0;
        assert_eq!(
            Scene::Materials.view_projection(1.0, 1280, 720, defaults),
            Scene::Materials.view_projection(1.0, 1280, 720, different)
        );
    }

    #[test]
    fn camera_and_sun_move_in_opposite_azimuth_directions() {
        let start = super::SHADOWS_CAMERA.camera_at(0.0);
        let next = super::SHADOWS_CAMERA.camera_at(0.001);
        let right = start
            .view()
            .inverse()
            .transform_vector3(Vec3::X)
            .normalize();
        assert!((next.position - start.position).dot(right) > 0.0);
        assert!(shadows_light_direction(0.25).x < 0.0);
    }

    #[test]
    fn sun_projection_of_cube_center_hits_the_plane_square_at_every_azimuth() {
        for step in 0..64 {
            let elapsed = step as f32 * 12.0 / 64.0;
            let direction = shadows_light_direction(elapsed);
            assert!(direction.y < 0.0);
            let distance = -1.0 / direction.y;
            let projected = direction * distance;
            assert!((projected.y + 1.0).abs() < 1e-6);
            assert!(
                projected.x.abs() <= 1.0 && projected.z.abs() <= 1.0,
                "{projected:?}"
            );
        }
    }

    #[test]
    fn lit_scene_cameras_are_finite_for_full_camera_and_sun_orbits() {
        for step in 0..=64 {
            let elapsed = step as f32 * 12.0 / 64.0;
            let shadows = Scene::Shadows
                .camera_at(elapsed, CameraSettings::default())
                .unwrap();
            let materials = Scene::Materials
                .camera_at(elapsed, CameraSettings::default())
                .unwrap();
            assert!(shadows.view_projection(1280, 720).is_finite());
            assert!(materials.view_projection(1280, 720).is_finite());
            assert!(shadows_light_direction(elapsed).is_finite());
        }
    }
}
