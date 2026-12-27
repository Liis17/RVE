//! Ленты кадра: полосы вдоль сплайнов и следы. Геометрия строится на CPU от точной опоры ленты,
//! переносится в координаты вида,
//! копируется в буферы слота и рисуется с альфа-смешиванием без записи глубины и velocity.

use crate::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Наибольшее число вершин лент в одном виде.
pub const MAX_RIBBON_VERTICES: usize = 131_072;

const VERTEX_SHADER: MaterialShader = material_shader!("ribbon.vert");
const FRAGMENT_SHADER: MaterialShader = material_shader!("mesh.frag.ribbon");
/// Сдвиг глубины лент на поверхности (константа, наклон): прижатая лента не мерцает.
const SURFACE_DEPTH_BIAS: (f32, f32) = (-16.0, -2.0);

/// Вершина ленты в мировых осях относительно [`RibbonDraw::position`]. Цвет умножает albedo и emissive, альфа — непрозрачность.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// xyz — направление роста U, w — знак bitangent, как у [`Vertex`].
    pub tangent: [f32; 4],
    pub color: [f32; 4],
}

const _: () = assert!(size_of::<RibbonVertex>() == 64);

/// Место ленты относительно прозрачных мешей.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RibbonGroup {
    /// Лежит на поверхности: рисуется до прозрачных мешей со сдвигом глубины.
    Surface,
    /// Висит в воздухе: рисуется после прозрачных мешей.
    Blade,
}

/// Одна лента: диапазон индексов [`RibbonFrame::indices`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonDraw {
    /// `None` — белый Lit. Лента с материалом на собственном шейдере пропускается.
    pub material: Option<MaterialId>,
    pub first_index: u32,
    pub index_count: u32,
    /// Вершины ленты; ленты вида их не делят.
    pub first_vertex: u32,
    pub vertex_count: u32,
    /// Точная опора вершин и центра: геометрия не зависит от камеры.
    pub position: WorldPoint,
    pub group: RibbonGroup,
    /// Центр ленты от опоры; внутри группы дальние рисуются первыми.
    pub center: [f32; 3],
}

/// Ленты одного вида.
#[derive(Clone, Copy, Debug, Default)]
pub struct RibbonFrame<'a> {
    pub vertices: &'a [RibbonVertex],
    /// Тройки индексов вершин этого вида.
    pub indices: &'a [u32],
    pub draws: &'a [RibbonDraw],
}

/// Ленты вида в буферах слота.
#[derive(Clone, Copy)]
pub(crate) struct RibbonPass<'a> {
    pipeline: vk::Pipeline,
    vertex_buffer: vk::Buffer,
    index_buffer: vk::Buffer,
    base: RibbonBase,
    draws: &'a [RibbonDraw],
}

/// Начало вида в общих буферах слота.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RibbonBase {
    vertex: i32,
    index: u32,
}

/// Буферы лент слота вместе с началом каждого вида.
#[derive(Default)]
pub(crate) struct WrittenRibbons {
    vertex_buffer: vk::Buffer,
    index_buffer: vk::Buffer,
    bases: Vec<RibbonBase>,
    /// Ленты каждого вида с центрами в его координатах.
    draws: Vec<Vec<RibbonDraw>>,
}

impl WrittenRibbons {
    /// `None`, если вид не рисует лент.
    pub(crate) fn pass(
        &self,
        view: usize,
        pipeline: Option<vk::Pipeline>,
    ) -> Option<RibbonPass<'_>> {
        let draws = &self.draws[view];
        let pipeline = pipeline.filter(|_| !draws.is_empty())?;
        Some(RibbonPass {
            pipeline,
            vertex_buffer: self.vertex_buffer,
            index_buffer: self.index_buffer,
            base: self.bases[view],
            draws,
        })
    }
}

/// Проверяет размеры, индексы и материалы лент вида.
pub(crate) fn validate_ribbons<T>(
    ribbons: RibbonFrame<'_>,
    materials: &[Option<T>],
) -> Result<(), RenderError> {
    if ribbons.vertices.len() > MAX_RIBBON_VERTICES {
        return Err(RenderError::InvalidMesh(
            "лент вида больше MAX_RIBBON_VERTICES вершин",
        ));
    }
    if u32::try_from(ribbons.indices.len()).is_err()
        || ribbons
            .indices
            .iter()
            .any(|index| *index as usize >= ribbons.vertices.len())
    {
        return Err(RenderError::InvalidMesh(
            "индекс ленты выходит за пределы вершин",
        ));
    }
    for draw in ribbons.draws {
        let end = u64::from(draw.first_index) + u64::from(draw.index_count);
        if end > ribbons.indices.len() as u64 || !draw.index_count.is_multiple_of(3) {
            return Err(RenderError::InvalidMesh("диапазон индексов ленты неверен"));
        }
        let end = u64::from(draw.first_vertex) + u64::from(draw.vertex_count);
        if end > ribbons.vertices.len() as u64 {
            return Err(RenderError::InvalidMesh("диапазон вершин ленты неверен"));
        }
        let material = draw.material.map_or(DEFAULT_MATERIAL, |id| id.0);
        if !materials.get(material).is_some_and(Option::is_some) {
            return Err(RenderError::InvalidMaterial(
                "MaterialId не принадлежит renderer".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Ленты всех видов, сложенные подряд.
#[derive(Default)]
struct PackedRibbons {
    vertices: Vec<RibbonVertex>,
    indices: Vec<u32>,
    bases: Vec<RibbonBase>,
    draws: Vec<Vec<RibbonDraw>>,
}

/// Складывает ленты видов подряд и переносит их от опор в координаты каждого вида; индексы видов
/// считаются от своей первой вершины. Лента без точной опоры в точный вид не попадает.
fn pack_ribbons<'a>(
    views: impl IntoIterator<Item = (ViewOrigin, RibbonFrame<'a>)>,
) -> PackedRibbons {
    let PackedRibbons {
        mut vertices,
        mut indices,
        mut bases,
        mut draws,
    } = PackedRibbons::default();
    for (origin, view) in views {
        let first = vertices.len();
        bases.push(RibbonBase {
            vertex: vertices.len() as i32,
            index: indices.len() as u32,
        });
        if !view.draws.is_empty() {
            vertices.extend_from_slice(view.vertices);
            indices.extend_from_slice(view.indices);
        }
        let place = |draw: &RibbonDraw| {
            let offset = draw.position.relative_to(origin)?;
            let shift = |point: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|axis| (offset[axis] + f64::from(point[axis])) as f32)
            };
            let start = first + draw.first_vertex as usize;
            for vertex in &mut vertices[start..start + draw.vertex_count as usize] {
                vertex.position = shift(vertex.position);
            }
            Some(RibbonDraw {
                center: shift(draw.center),
                ..*draw
            })
        };
        draws.push(view.draws.iter().filter_map(place).collect());
    }
    PackedRibbons {
        vertices,
        indices,
        bases,
        draws,
    }
}

/// Ленты группы от дальних к ближним.
fn group_order(draws: &[RibbonDraw], group: RibbonGroup, camera: [f32; 3]) -> Vec<&RibbonDraw> {
    let distance = |draw: &RibbonDraw| -> f32 {
        (0..3)
            .map(|axis| (draw.center[axis] - camera[axis]).powi(2))
            .sum()
    };
    let mut ordered = draws
        .iter()
        .filter(|draw| draw.group == group && draw.index_count > 0)
        .collect::<Vec<_>>();
    ordered.sort_by(|left, right| distance(right).total_cmp(&distance(left)));
    ordered
}

/// Собственный шейдер материала пишет в свои атрибуты вершин, которых у ленты нет.
fn supported(material: &GpuMaterial) -> bool {
    material.shader.is_none()
}

fn push_bytes(material: u32) -> [u8; PUSH_CONSTANTS_SIZE] {
    let mut bytes = push_constant_bytes(0, 0);
    bytes[8..12].copy_from_slice(&material.to_ne_bytes());
    bytes
}

impl FrameResources {
    /// Копирует ленты видов в буферы слота. Вызывается после ожидания fence слота, когда GPU уже
    /// не читает прежние данные.
    pub(crate) fn write_ribbons<'a>(
        &mut self,
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        views: impl IntoIterator<Item = (ViewOrigin, RibbonFrame<'a>)>,
    ) -> Result<WrittenRibbons, RenderError> {
        let PackedRibbons {
            vertices,
            indices,
            bases,
            draws,
        } = pack_ribbons(views);
        if indices.is_empty() {
            return Ok(WrittenRibbons {
                bases,
                draws,
                ..WrittenRibbons::default()
            });
        }
        self.ribbon_vertices.write(
            instance,
            device,
            physical_device,
            vk::BufferUsageFlags::VERTEX_BUFFER,
            ribbon_vertex_bytes(&vertices),
        )?;
        self.ribbon_indices.write(
            instance,
            device,
            physical_device,
            vk::BufferUsageFlags::INDEX_BUFFER,
            index_bytes(&indices),
        )?;
        let handle = |buffer: &GrowingBuffer| {
            buffer
                .buffer
                .as_ref()
                .map(|buffer| buffer.buffer)
                .ok_or(RenderError::InvalidState("буфер лент кадра отсутствует"))
        };
        Ok(WrittenRibbons {
            vertex_buffer: handle(&self.ribbon_vertices)?,
            index_buffer: handle(&self.ribbon_indices)?,
            bases,
            draws,
        })
    }
}

fn ribbon_vertex_bytes(vertices: &[RibbonVertex]) -> &[u8] {
    // SAFETY: RibbonVertex is repr(C) and consists only of f32 fields without padding.
    unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast(), size_of_val(vertices)) }
}

impl Renderer {
    /// Пайплайн создаётся с первой лентой, а не при запуске.
    pub(crate) fn prepare_ribbons<'a>(
        &mut self,
        views: impl IntoIterator<Item = RibbonFrame<'a>>,
    ) -> Result<(), RenderError> {
        static WARNED: AtomicBool = AtomicBool::new(false);
        let mut used = false;
        for draw in views.into_iter().flat_map(|view| view.draws) {
            used = true;
            let skipped = draw
                .material
                .and_then(|id| self.materials.get(id.0)?.as_ref())
                .is_some_and(|material| !supported(material));
            if skipped && !WARNED.swap(true, Ordering::Relaxed) {
                log::warn!(
                    "лента не рисуется: материал с собственным шейдером поверхности не поддерживается"
                );
            }
        }
        if !used || self.ribbon_pipeline.is_some() {
            return Ok(());
        }
        let layout = self
            .pipeline_layout
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        let bindless = self.bindless.is_some();
        self.ribbon_pipeline = Some(create_pipeline(
            self.device()?,
            self.pipeline_cache()?,
            layout,
            VERTEX_SHADER.select(bindless),
            FRAGMENT_SHADER.select(bindless),
        )?);
        Ok(())
    }
}

/// Раскладка [`RibbonVertex`] для `ribbon.vert`.
fn vertex_input() -> (
    vk::VertexInputBindingDescription,
    [vk::VertexInputAttributeDescription; 5],
) {
    let attribute = |location, format, offset: usize| {
        vk::VertexInputAttributeDescription::default()
            .location(location)
            .binding(0)
            .format(format)
            .offset(offset as u32)
    };
    use std::mem::offset_of;
    (
        vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(size_of::<RibbonVertex>() as u32)
            .input_rate(vk::VertexInputRate::VERTEX),
        [
            attribute(
                0,
                vk::Format::R32G32B32_SFLOAT,
                offset_of!(RibbonVertex, position),
            ),
            attribute(
                1,
                vk::Format::R32G32B32_SFLOAT,
                offset_of!(RibbonVertex, normal),
            ),
            attribute(2, vk::Format::R32G32_SFLOAT, offset_of!(RibbonVertex, uv)),
            attribute(
                3,
                vk::Format::R32G32B32A32_SFLOAT,
                offset_of!(RibbonVertex, tangent),
            ),
            attribute(
                4,
                vk::Format::R32G32B32A32_SFLOAT,
                offset_of!(RibbonVertex, color),
            ),
        ],
    )
}

fn create_pipeline(
    device: &ash::Device,
    cache: vk::PipelineCache,
    layout: vk::PipelineLayout,
    vertex: &[u8],
    fragment: &[u8],
) -> Result<vk::Pipeline, RenderError> {
    let vertex = ShaderModule::new(device, vertex)?;
    let fragment = ShaderModule::new(device, fragment)?;
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vertex.handle)
            .name(c"main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(fragment.handle)
            .name(c"main"),
    ];
    let (binding, attributes) = vertex_input();
    let bindings = [binding];
    let input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(&attributes);
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0)
        .depth_bias_enable(true);
    let samples = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let depth = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(true)
        .depth_write_enable(false)
        .depth_compare_op(vk::CompareOp::LESS);
    let attachments = [vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(true)
        .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_blend_op(vk::BlendOp::ADD)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .alpha_blend_op(vk::BlendOp::ADD)
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
    let states = [
        vk::DynamicState::VIEWPORT,
        vk::DynamicState::SCISSOR,
        vk::DynamicState::DEPTH_BIAS,
    ];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
    let formats = [OFFSCREEN_FORMAT];
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&formats)
        .depth_attachment_format(DEPTH_FORMAT);
    let infos = [vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&input)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&samples)
        .depth_stencil_state(&depth)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering)];
    // SAFETY: live shader modules, layout and rendering formats describe a valid pipeline.
    match unsafe { device.create_graphics_pipelines(cache, &infos, None) } {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((pipelines, error)) => {
            for pipeline in pipelines {
                // SAFETY: the failed call returned these handles and nothing used them.
                unsafe { device.destroy_pipeline(pipeline, None) };
            }
            Err(error.into())
        }
    }
}

/// Рисует ленты группы в собственном проходе без velocity. Возвращает, записан ли проход.
/// Цвет и depth остаются в attachment layout.
pub(crate) fn record_ribbons(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    target: &OffscreenTarget,
    render_extent: vk::Extent2D,
    scene: &ScenePass<'_>,
    group: RibbonGroup,
) -> bool {
    let Some(pass) = &scene.ribbons else {
        return false;
    };
    let draws = group_order(pass.draws, group, scene.camera_position)
        .into_iter()
        .filter_map(|draw| {
            let material = scene
                .materials
                .get(draw.material.map_or(DEFAULT_MATERIAL, |id| id.0))?
                .as_ref()
                .filter(|material| supported(material))?;
            Some((draw, material))
        })
        .collect::<Vec<_>>();
    if draws.is_empty() {
        return false;
    }
    pipeline_barrier(
        device,
        command_buffer,
        image_layout_barrier(
            target.color.image,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            color_subresource_range(),
        ),
    );
    let depth_stages = vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
        | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS;
    pipeline_barrier(
        device,
        command_buffer,
        image_layout_barrier(
            target.depth.image,
            vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
            depth_stages,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            depth_stages,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            depth_subresource_range(),
        ),
    );
    let load = |view, layout| {
        vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(layout)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
    };
    let color = [load(
        target.color.view,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    )];
    let depth = load(target.depth.view, vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL);
    let area = vk::Rect2D {
        offset: vk::Offset2D { x: 0, y: 0 },
        extent: render_extent,
    };
    let rendering_info = vk::RenderingInfo::default()
        .render_area(area)
        .layer_count(1)
        .color_attachments(&color)
        .depth_attachment(&depth);
    let (constant, slope) = match group {
        RibbonGroup::Surface => SURFACE_DEPTH_BIAS,
        RibbonGroup::Blade => (0.0, 0.0),
    };
    // SAFETY: the attachments match the pipeline formats and are in their attachment layouts;
    // sets, buffers and the push range match the pipeline layout and stay alive until this
    // frame's fence completes.
    unsafe {
        device.cmd_begin_rendering(command_buffer, &rendering_info);
        device.cmd_set_viewport(command_buffer, 0, &[scene_viewport(render_extent)]);
        device.cmd_set_scissor(command_buffer, 0, &[area]);
        device.cmd_set_depth_bias(command_buffer, constant, 0.0, slope);
        device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            pass.pipeline,
        );
        device.cmd_bind_vertex_buffers(command_buffer, 0, &[pass.vertex_buffer], &[0]);
        device.cmd_bind_index_buffer(command_buffer, pass.index_buffer, 0, vk::IndexType::UINT32);
        for (draw, material) in draws {
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                scene.pipeline_layout,
                0,
                &[scene.frame_set, material.set(), scene.environment_set],
                &[],
            );
            device.cmd_push_constants(
                command_buffer,
                scene.pipeline_layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                &push_bytes(material.index()),
            );
            device.cmd_draw_indexed(
                command_buffer,
                draw.index_count,
                1,
                pass.base.index + draw.first_index,
                pass.base.vertex,
                0,
            );
            update_stats(scene.stats, |stats| stats.scene_draw_calls += 1);
        }
        device.cmd_end_rendering(command_buffer);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(x: f32) -> RibbonVertex {
        RibbonVertex {
            position: [x, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            tangent: [1.0, 0.0, 0.0, 1.0],
            color: [1.0; 4],
        }
    }

    fn draw(group: RibbonGroup, x: f32) -> RibbonDraw {
        RibbonDraw {
            material: None,
            first_index: 0,
            index_count: 3,
            first_vertex: 0,
            vertex_count: 3,
            position: WorldPoint::default(),
            group,
            center: [x, 0.0, 0.0],
        }
    }

    #[test]
    fn vertex_layout_covers_the_whole_vertex() {
        let (binding, attributes) = vertex_input();
        assert_eq!(binding.stride, 64);
        assert_eq!(
            attributes.map(|attribute| (attribute.location, attribute.offset)),
            [(0, 0), (1, 12), (2, 24), (3, 32), (4, 48)]
        );
        let bytes = [vertex(2.0), vertex(3.0)];
        assert_eq!(ribbon_vertex_bytes(&bytes).len(), 128);
        assert_eq!(ribbon_vertex_bytes(&bytes)[64..68], 3.0_f32.to_ne_bytes());
    }

    #[test]
    fn both_shader_variants_are_spirv() {
        for shader in [VERTEX_SHADER, FRAGMENT_SHADER] {
            for bindless in [false, true] {
                let mut bytes = std::io::Cursor::new(shader.select(bindless));
                assert_eq!(ash::util::read_spv(&mut bytes).unwrap()[0], 0x0723_0203);
            }
        }
        assert_eq!(push_bytes(7)[8..12], 7_u32.to_ne_bytes());
    }

    #[test]
    fn validation_rejects_bad_ranges_indices_materials_and_sizes() {
        let materials = [Some(()), None];
        let vertices = [vertex(0.0), vertex(1.0), vertex(2.0)];
        let good = [draw(RibbonGroup::Surface, 0.0)];
        let check = |vertices: &[RibbonVertex], indices: &[u32], draws: &[RibbonDraw]| {
            validate_ribbons(
                RibbonFrame {
                    vertices,
                    indices,
                    draws,
                },
                &materials,
            )
            .is_ok()
        };
        assert!(check(&vertices, &[0, 1, 2], &good));
        assert!(check(&[], &[], &[]));
        assert!(!check(&vertices, &[0, 1, 3], &good));
        assert!(!check(&vertices, &[0, 1], &good));
        for broken in [
            RibbonDraw {
                index_count: 2,
                ..good[0]
            },
            RibbonDraw {
                first_index: u32::MAX,
                ..good[0]
            },
            RibbonDraw {
                first_vertex: 1,
                ..good[0]
            },
            RibbonDraw {
                material: Some(MaterialId(1)),
                ..good[0]
            },
        ] {
            assert!(!check(&vertices, &[0, 1, 2], &[broken]));
        }
        let many = vec![vertex(0.0); MAX_RIBBON_VERTICES + 1];
        assert!(!check(&many, &[0, 1, 2], &good));
        assert!(check(&many[1..], &[0, 1, 2], &good));
    }

    #[test]
    fn groups_are_drawn_far_to_near_and_never_mix() {
        let draws = [
            draw(RibbonGroup::Surface, 1.0),
            draw(RibbonGroup::Blade, 9.0),
            draw(RibbonGroup::Surface, 5.0),
            RibbonDraw {
                index_count: 0,
                ..draw(RibbonGroup::Surface, 7.0)
            },
        ];
        let centers = |group| {
            group_order(&draws, group, [0.0; 3])
                .iter()
                .map(|draw| draw.center[0])
                .collect::<Vec<_>>()
        };
        assert_eq!(centers(RibbonGroup::Surface), [5.0, 1.0]);
        assert_eq!(centers(RibbonGroup::Blade), [9.0]);
    }

    /// Кадр без мешей всё равно получает проход лент, а вид без лент — нет.
    #[test]
    fn views_share_buffers_with_their_own_bases() {
        let vertices = [vertex(0.0), vertex(1.0), vertex(2.0)];
        let draws = [draw(RibbonGroup::Blade, 0.0)];
        let ribbons = RibbonFrame {
            vertices: &vertices,
            indices: &[0, 1, 2],
            draws: &draws,
        };
        let views = [ribbons, RibbonFrame::default(), ribbons];
        let PackedRibbons {
            vertices: packed,
            indices,
            bases,
            draws,
        } = pack_ribbons(views.map(|view| (ViewOrigin::Absolute, view)));
        assert_eq!((packed.len(), indices.len()), (6, 6));
        let base = |vertex, index| RibbonBase { vertex, index };
        assert_eq!(bases, [base(0, 0), base(3, 3), base(3, 3)]);
        let written = WrittenRibbons {
            bases,
            draws,
            ..WrittenRibbons::default()
        };
        let pipeline = Some(vk::Pipeline::null());
        assert_eq!(written.pass(2, pipeline).unwrap().base, base(3, 3));
        assert!(written.pass(1, pipeline).is_none());
    }

    /// Одна лента в двух удалённых видах: вершины у глаза точные, а исходная геометрия общая.
    #[test]
    fn ribbons_move_to_each_view_and_skip_exact_views_without_a_position() {
        let far = |meters: f64| {
            engine_core::position::WorldPosition::from_meters([meters, 0.0, 0.0]).unwrap()
        };
        let vertices = [vertex(0.0), vertex(0.01), vertex(1.0)];
        let draws = [RibbonDraw {
            position: WorldPoint::Exact(far(1e7)),
            ..draw(RibbonGroup::Surface, 0.5)
        }];
        let ribbons = RibbonFrame {
            vertices: &vertices,
            indices: &[0, 1, 2],
            draws: &draws,
        };
        let origins = [1e7, 1e7 - 1024.0].map(|eye| ViewOrigin::around(far(eye)));
        let packed = pack_ribbons(origins.map(|origin| (origin, ribbons)));
        let x = |index: usize| packed.vertices[index].position[0];
        assert!((x(1) - x(0) - 0.01).abs() < 1e-4);
        assert_eq!(x(3) - x(0), 1024.0);
        assert_eq!(packed.draws[0][0].center[0], x(0) + 0.5);

        let lost = [RibbonDraw {
            position: WorldPoint::from_meters([1e20, 0.0, 0.0]),
            ..draws[0]
        }];
        let ribbons = RibbonFrame {
            draws: &lost,
            ..ribbons
        };
        let packed = pack_ribbons([(origins[0], ribbons), (ViewOrigin::Absolute, ribbons)]);
        assert_eq!(
            packed.draws.iter().map(Vec::len).collect::<Vec<_>>(),
            [0, 1]
        );
    }
}
