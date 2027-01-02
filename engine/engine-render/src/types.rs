//! Публичные типы данных сцены и кадра: вершины, материалы, свет, камера и настройки вида.

use crate::*;

/// Вершина меша в пространстве модели.
///
/// `uv` отсчитывается от левого верхнего угла текстуры, `color` умножается
/// на цвет текстуры в линейном RGB. `tangent` — единичное направление ∂P/∂u в xyz и знак
/// bitangent в w (±1): bitangent = `cross(normal, tangent.xyz) * w`. `[0, 0, 0, 0]` означает,
/// что tangent отсутствует, и шейдер строит базис по производным экрана.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 3],
    pub tangent: [f32; 4],
}

/// Данные ветра вершины дерева для [`Renderer::create_tree_mesh`], в пространстве модели.
///
/// Соприкасающиеся части дерева должны иметь в точке касания равный `bend`: лист — `bend`
/// ветки у черешка, ветка — `bend` ствола у основания. Иначе на ветру они разойдутся.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TreeVertex {
    /// Наибольшее смещение от изгиба ствола и ветки, метры (0 у корня).
    pub bend: f32,
    /// Наибольшее смещение от трепета листа, метры (0 у коры и у черешка).
    pub flutter: f32,
    /// Фаза трепета 0..1, одинаковая у вершин одного листа.
    pub phase: f32,
}

/// Вершина 2D-оверлея, рисуемого поверх кадра в разрешении окна.
///
/// `position` задаётся в физических пикселях от левого верхнего угла окна,
/// `color` — линейный RGB с непредумноженной альфой.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OverlayVertex {
    pub position: [f32; 2],
    pub color: [f32; 4],
}

/// Идентификатор меша, созданного [`Renderer::create_mesh`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshId(pub(crate) usize);

/// Идентификатор текстуры, созданной [`Renderer::create_texture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureId(pub(crate) usize);

/// Идентификатор неизменяемого материала, созданного [`Renderer::create_material`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MaterialId(pub(crate) usize);

/// Identifier for a runtime-compiled surface shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShaderId(pub(crate) usize);

/// Интерпретация RGBA8 texel-ов GPU-текстуры.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureColorSpace {
    Srgb,
    Linear,
}

/// Назначение RGBA8-текстуры; определяет способ построения её mip-уровней.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureRole {
    /// Обычная текстура: mip-уровни строятся blit-ом на GPU.
    Color,
    /// Normal map в кодировании `v * 0.5 + 0.5`: mip-уровни усредняются и нормализуются на CPU.
    Normal,
}

/// Готовая RGBA8 mip-цепочка normal map. Строится без `Renderer` (например, в фоновом потоке
/// загрузки) и отправляется в GPU через `Renderer::create_texture_from_mip_chain`.
pub struct NormalMipChain {
    width: u32,
    height: u32,
    mip_levels: u32,
    data: Vec<u8>,
}

impl NormalMipChain {
    /// Строит цепочку из RGBA8 уровня 0 (строки сверху вниз, кодирование `v * 0.5 + 0.5`).
    /// Размеры и длина `rgba` проверяются как у текстур; предела GPU здесь нет, он проверяется
    /// при загрузке.
    pub fn build(width: u32, height: u32, rgba: &[u8]) -> Result<Self, RenderError> {
        validate_texture(width, height, rgba.len(), u32::MAX)?;
        Ok(Self {
            width,
            height,
            mip_levels: mip_level_count(width, height),
            data: normal_mip_chain(width, height, rgba)?,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn mip_levels(&self) -> u32 {
        self.mip_levels
    }

    /// Плотные RGBA8-уровни от уровня 0 до последнего, раскладка — `mip_chain_layout`.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn into_data(self) -> Vec<u8> {
        self.data
    }
}

impl std::fmt::Debug for NormalMipChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NormalMipChain")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("mip_levels", &self.mip_levels)
            .finish_non_exhaustive()
    }
}

/// Обработка альфа-канала материала.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AlphaMode {
    /// Всегда непрозрачный; альфа текстуры и `opacity` игнорируются.
    #[default]
    Opaque,
    /// Пиксели ниже порога отбрасываются, остальные остаются непрозрачными.
    Mask { cutoff: f32 },
    /// Альфа смешивается с уже нарисованным цветом в порядке от дальнего к ближнему.
    Blend,
}

/// Поверхность встроенного шейдера деревьев.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TreeSurface {
    /// Листья: нормаль одинакова с обеих сторон, мягкий диффуз и просвечивание.
    /// `false` — кора: обычный Lit с ветром.
    pub leaves: bool,
    /// Выборка albedo ближайшим texel для пиксельных текстур.
    pub pixelated: bool,
    /// Сила просвечивания листа против света (0..=1); действует только у листьев.
    pub translucency: f32,
}

/// Неизменяемые параметры материала, отсечение граней и необязательные текстуры.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// User surface shader; `None` selects the built-in Lit surface.
    pub shader: Option<ShaderId>,
    /// User numeric properties packed by `engine-scene` shader layout.
    pub user_values: [[f32; 4]; 16],
    /// User texture properties indexed by shader texture slot.
    pub user_textures: [Option<TextureId>; 8],
    /// UV repeat frequency in Lit schema order, or user texture slot order for custom shaders.
    pub texture_scales: [f32; 8],
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub opacity: f32,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub base_color_texture: Option<TextureId>,
    pub metallic_roughness_texture: Option<TextureId>,
    pub normal_texture: Option<TextureId>,
    pub emissive_texture: Option<TextureId>,
    pub occlusion_texture: Option<TextureId>,
    /// Linear-карта roughness (канал R); умножается на G из `metallic_roughness_texture`.
    pub roughness_texture: Option<TextureId>,
    /// Linear-карта metallic (канал R); умножается на B из `metallic_roughness_texture`.
    pub metallic_texture: Option<TextureId>,
    /// Линейная карта высот Lit: белый R — верх поверхности, чёрный — дно.
    pub height_texture: Option<TextureId>,
    /// Глубина параллакса в долях UV (0..=0.2); 0 отключает эффект.
    pub height_scale: f32,
    /// Fraction of water coverage/fill on the built-in Lit surface (0 = dry).
    pub wetness: f32,
    /// Surface ripple strength [0, 1]. Only reflects light on wetted Lit pixels.
    pub ripple_strength: f32,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    /// Шейдер деревьев. Действует на меши [`Renderer::create_tree_mesh`], если `shader` не задан;
    /// в остальных случаях материал рисуется как обычно.
    pub tree: Option<TreeSurface>,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            shader: None,
            user_values: [[0.0; 4]; 16],
            user_textures: [None; 8],
            texture_scales: [1.0; 8],
            base_color: [1.0; 3],
            metallic: 0.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            opacity: 1.0,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            base_color_texture: None,
            metallic_roughness_texture: None,
            normal_texture: None,
            emissive_texture: None,
            occlusion_texture: None,
            roughness_texture: None,
            metallic_texture: None,
            height_texture: None,
            height_scale: 0.04,
            wetness: 0.0,
            ripple_strength: 0.0,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            tree: None,
        }
    }
}

/// Команда рисования меша.
///
/// `model` переводит пространство модели в координаты кадра и задаётся по столбцам.
/// `None` выбирает встроенный белый dielectric материал.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawCommand {
    /// Receiver layer index (0..32).
    pub layer: u8,
    /// Объект с неизменным transform для запекания отражений.
    pub is_static: bool,
    /// Per-instance Lit override: streamed each frame without rebuilding a GPU material.
    pub wetness: Option<f32>,
    pub ripple_strength: Option<f32>,
    pub mesh: MeshId,
    pub material: Option<MaterialId>,
    pub model: [[f32; 4]; 4],
    /// Точное мировое размещение для запекания отражений и листопада; `None` — его задаёт `model`.
    pub position: Option<WorldPoint>,
    /// Previous frame's transform in the coordinates of this frame, or `None` to reuse `model`.
    pub previous_model: Option<[[f32; 4]; 4]>,
    /// Selected mesh LOD; zero is the highest detail level.
    pub lod_level: u8,
    /// Index stream within the mesh. Manual model switches always use stream zero.
    pub mesh_lod: u8,
    /// Попадает ли меш в shadow map; на получение тени не влияет.
    pub casts_shadow: bool,
    /// Экземпляр skinning меша и палитра кадра; `None` для статического меша.
    pub skin: Option<SkinBinding>,
}

/// Направленный свет и фоновое освещение сцены в линейном RGB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionalLight {
    /// Направление лучей в мировом пространстве; длина не важна, но не может быть нулевой.
    pub direction: [f32; 3],
    pub color: [f32; 3],
    pub ambient: [f32; 3],
}

/// A point or spot light accepted by the renderer. `color_intensity` is linear RGB after
/// multiplying the scene color by its intensity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LocalLight {
    Point {
        position: [f32; 3],
        color_intensity: [f32; 3],
        range: f32,
    },
    Spot {
        position: [f32; 3],
        direction: [f32; 3],
        color_intensity: [f32; 3],
        range: f32,
        cos_inner_angle: f32,
        cos_outer_angle: f32,
        /// Shape and picture of the beam; `None` is a plain round spot.
        projector: Option<SpotProjector>,
    },
}

/// Picture of a spot projector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectorSource {
    /// An sRGB texture of [`Renderer::create_texture_with_color_space`].
    Texture(TextureId),
    /// Frames passed to [`Renderer::set_projector_video`] with this key. The beam is dark until the
    /// first frame.
    Video(u64),
}

/// Cross-section of a projector beam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectorShape {
    /// The picture covers the circle of the outer cone and is cropped by it.
    Cone,
    /// A rectangle with the proportions of the picture, inscribed in the outer cone. Its mask
    /// replaces the round falloff; the inner and outer angles set the soft edge.
    Rect,
}

/// Turns a spot light into a projector. Light is multiplied by linear RGB and alpha of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotProjector {
    /// `None` is a white beam with 1:1 proportions.
    pub source: Option<ProjectorSource>,
    pub shape: ProjectorShape,
    /// Right side of the picture when looking along the beam: a unit vector perpendicular to the
    /// light direction. The top of the picture is `cross(right, direction)`.
    pub right: [f32; 3],
}

/// CPU-generated matrices associated with a point or spot light. The renderer
/// validates the light index and matrix type before applying its per-frame
/// shadow-layer budget.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // The fixed six-face point matrix set is copied as frame data.
pub enum LocalLightShadowMatrices {
    Point {
        /// +X, -X, +Y, -Y, +Z, -Z face order.
        matrices: [[[f32; 4]; 4]; 6],
    },
    Spot {
        matrix: [[f32; 4]; 4],
    },
}

/// Shadow matrices for one entry in [`Frame::lights`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalLightShadow {
    pub light_index: usize,
    pub matrices: LocalLightShadowMatrices,
}

impl Default for DirectionalLight {
    /// Свет сверху слева со стороны камеры, смотрящей вдоль -Z.
    fn default() -> Self {
        Self {
            direction: [0.4, -0.7, -0.6],
            color: [1.0, 1.0, 1.0],
            ambient: [0.15, 0.15, 0.15],
        }
    }
}

/// Идентификатор GPU-эмиттера частиц, выдаётся `Renderer::create_particle_emitter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParticleEmitterId(pub(crate) usize);

/// Часть модели, которую рисуют частицы: меш и его материал; `None` — материал по умолчанию.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleMeshPart {
    pub mesh: MeshId,
    pub material: Option<MaterialId>,
}

/// Модель частиц эмиттера `ParticleRenderMode::Mesh` в этом кадре.
///
/// Рисуются части с материалом Lit без альфа-смешивания, см. `Renderer::supports_particle_mesh`;
/// остальные пропускаются. Skinned-меш рисуется в bind pose.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleMeshFrame {
    pub parts: Vec<ParticleMeshPart>,
    /// `false` скрывает частицы и их тени; симуляция продолжается.
    pub visible: bool,
    /// Как в [`DrawCommand`]: `None` наследует значение материала.
    pub wetness: Option<f32>,
    pub ripple_strength: Option<f32>,
}

/// Эмиттер, который вид показывает в кадре.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleEmitterFrame {
    pub emitter: ParticleEmitterId,
    /// Матрица эмиттера (столбцы). Место задаёт `position`, перенос матрицы не используется.
    pub transform: [[f32; 4]; 4],
    /// Точное мировое размещение: частицы живут в мире, а не в координатах вида.
    pub position: WorldPoint,
    /// Рождение новых частиц; симуляция продолжается и при `false`.
    pub emitting: bool,
    /// Модель частиц-мешей; у billboard-эмиттера не используется.
    pub mesh: Option<ParticleMeshFrame>,
}

/// Camera matrices and position for one rendered view, relative to [`Frame::origin`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameCamera {
    /// World-to-view matrix, stored by columns. Clustering visible local lights
    /// requires a rigid affine transform (rotation/reflection and translation).
    pub view: [[f32; 4]; 4],
    /// View-to-clip matrix, stored by columns; Vulkan depth is `[0, 1]`.
    pub projection: [[f32; 4]; 4],
    pub position: [f32; 3],
}

/// Environment selected for one view. The id is renderer-local.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameEnvironment {
    pub id: EnvironmentId,
    pub intensity: f32,
    /// World rotation as three column vectors.
    pub rotation: [[f32; 3]; 3],
    pub skybox: bool,
}

/// Состояние последнего запекания конкретного вида.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeStatus {
    pub generation: u64,
    pub ready: usize,
    pub omitted: usize,
    pub stale: bool,
    pub error: Option<String>,
}

/// CPU-описание с точным мировым центром. Ключ действует в пределах поколения сцены.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionProbe {
    pub scene: u64,
    pub key: u64,
    pub center: WorldPoint,
    /// Нормированные оси по столбцам.
    pub axes: [[f32; 3]; 3],
    pub half_extents: [f32; 3],
    pub sphere: bool,
    pub blend_distance: f32,
}

/// Описание кадра для [`Renderer::render_frame`].
///
/// `camera` contains view and projection matrices with Y-up and Vulkan depth `[0, 1]`.
/// Ось Y clip space направлена вверх, глубина после деления на `w` лежит в `[0, 1]`.
/// `shadow_cascades` содержит от нуля до четырёх матриц clip space света с той же конвенцией
/// Y-up и глубиной `[0, 1]`; пустой срез отключает тени. Матрицы должны быть конечными.
/// `overlay` — треугольники (по три вершины), которые рисуются с альфа-смешиванием
/// поверх итогового изображения без масштабирования `render_scale`; пустой срез
/// отключает оверлей. `ui` — игровой UI вида, который рисуется сразу после `overlay`
/// внутри того же output pass, без своего render pass; пустой срез не создаёт работы.
/// `UiImage::Viewport` в `ui` запрещён: результат другого вида в этот момент не готов.
/// `view` задаёт render scale, экспозицию, tonemapper и сглаживание.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// Точка отсчёта всех матриц и позиций `f32` кадра: камеры, моделей, света, теней, тумана,
    /// декалей. Поля [`WorldPoint`] от неё не зависят.
    pub origin: ViewOrigin,
    /// Elapsed scene time in seconds, used to animate surface effects. Use zero for stills.
    pub scene_time: f64,
    /// Global scene wind.
    pub wind: crate::terrain_foliage::Wind,
    pub clear_color: [f32; 4],
    pub camera: FrameCamera,
    pub environment: Option<FrameEnvironment>,
    pub shadow_cascades: &'a [[[f32; 4]; 4]],
    pub light: DirectionalLight,
    pub lights: &'a [LocalLight],
    /// Точные размещения `lights` в том же порядке для запекания отражений. Пустой срез — места
    /// из `lights`.
    pub light_positions: &'a [WorldPoint],
    /// Sparse point and spot shadow requests. Each entry refers to the same
    /// index in `lights`; omitted entries render that light without a shadow.
    pub local_light_shadows: &'a [LocalLightShadow],
    pub draws: &'a [DrawCommand],
    /// Палитры skinning кадра: матрицы костей по столбцам, одна палитра на `SkinBinding::palette`.
    pub joint_palettes: &'a [&'a [[[f32; 4]; 4]]],
    pub overlay: &'a [OverlayVertex],
    /// Игровой UI вида: только `UiImage::Texture`, рисуется поверх `overlay`.
    pub ui: &'a [UiPrimitive<'a>],
    pub debug_view: DebugView,
    pub view: ViewSettings,
    /// Discards temporal history for this view before rendering it.
    pub reset_history: bool,
    /// Эмиттеры частиц, которые показывает вид. Симулирует первый записанный вид с `particle_step > 0`.
    pub particles: &'a [ParticleEmitterFrame],
    /// Шаг симуляции частиц в секундах; 0 — только отрисовка. Значения больше `MAX_PARTICLE_STEP` обрезаются.
    pub particle_step: f32,
    /// Terrain instances rendered by this view.
    pub terrains: &'a [TerrainFrame],
    /// Объёмы тумана вида; рисуются только при `DebugView::Lit`, ближайшие `MAX_FOG_VOLUMES`.
    pub fog_volumes: &'a [FogVolume],
    /// Active projectors in stable compositing order, including off-camera bake inputs.
    pub decals: &'a [Decal],
    /// Ленты вида: полосы вдоль сплайнов и следы.
    pub ribbons: RibbonFrame<'a>,
    pub reflection_probes: &'a [ReflectionProbe],
    /// Статические меши для запекания: уровень детализации выбран от центра зонда, а не камеры.
    /// Нужны, пока [`Renderer::probe_bake_pending`]; `None` — запекание берёт `draws`.
    pub probe_draws: Option<&'a [ProbeDraw]>,
}

/// Меш, который видит зонд `probe` ([`ReflectionProbe::key`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeDraw {
    pub probe: u64,
    pub draw: DrawCommand,
}

/// Настройки масштабирования и обработки цвета одного вида.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSettings {
    pub render_scale: f32,
    /// Экспозиция, tonemapper и эффекты постобработки вида.
    pub post: PostProcess,
    pub anti_aliasing: AntiAliasing,
    /// Пользовательские экранные шейдеры вида; работают только при `DebugView::Lit`.
    pub screen_shaders: ScreenShaders,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            render_scale: 1.0,
            post: PostProcess::default(),
            anti_aliasing: AntiAliasing::Fxaa,
            screen_shaders: ScreenShaders::default(),
        }
    }
}

/// Оператор преобразования HDR-цвета в SDR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tonemapper {
    #[default]
    Aces,
    Neutral,
    None,
}

impl Tonemapper {
    pub(crate) const fn code(self) -> u32 {
        match self {
            Self::Aces => 0,
            Self::Neutral => 1,
            Self::None => 2,
        }
    }
}

/// Пространственная фильтрация перед выводом кадра.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AntiAliasing {
    #[default]
    Fxaa,
    None,
    Taa,
    Fsr,
    Dlss,
}

/// Alternate scene outputs used to inspect geometry and lighting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DebugView {
    #[default]
    Lit,
    Wireframe,
    Normals,
    Overdraw,
    LodLevels,
    ShadowCascades,
}

impl DebugView {
    /// Stable shader-facing value; zero is the normal lit renderer path.
    pub const fn code(self) -> u32 {
        match self {
            Self::Lit => 0,
            Self::Wireframe => 1,
            Self::Normals => 2,
            Self::Overdraw => 3,
            Self::LodLevels => 4,
            Self::ShadowCascades => 5,
        }
    }

    pub(crate) const fn has_linear_output(self) -> bool {
        matches!(
            self,
            Self::Normals | Self::Overdraw | Self::LodLevels | Self::ShadowCascades
        )
    }
}

impl AntiAliasing {
    pub(crate) const fn code(self) -> u32 {
        match self {
            Self::Fxaa => 0,
            Self::None => 1,
            Self::Taa => 2,
            Self::Fsr => 3,
            Self::Dlss => 4,
        }
    }

    pub(crate) const fn is_temporal(self) -> bool {
        matches!(self, Self::Taa | Self::Fsr | Self::Dlss)
    }
}

/// Requested presentation behavior for the swapchain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentMode {
    /// V-sync; Vulkan guarantees this mode for a usable surface.
    #[default]
    Fifo,
    /// Low-latency presentation that may replace queued frames.
    Mailbox,
    /// Immediate presentation without waiting for a vertical blank.
    Immediate,
}

impl PresentMode {
    pub(crate) fn vk(self) -> vk::PresentModeKHR {
        match self {
            Self::Fifo => vk::PresentModeKHR::FIFO,
            Self::Mailbox => vk::PresentModeKHR::MAILBOX,
            Self::Immediate => vk::PresentModeKHR::IMMEDIATE,
        }
    }

    pub(crate) fn from_vk(mode: vk::PresentModeKHR) -> Self {
        match mode {
            vk::PresentModeKHR::FIFO => Self::Fifo,
            vk::PresentModeKHR::MAILBOX => Self::Mailbox,
            vk::PresentModeKHR::IMMEDIATE => Self::Immediate,
            _ => Self::Fifo,
        }
    }
}
