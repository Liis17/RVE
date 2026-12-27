//! Отрисовка частиц-мешей: пайплайны, запись в проход сцены и в проходы теней.
//!
//! Все эмиттеры вида симулируются до отрисовки любого из них: частицы сталкиваются с глубиной
//! непрозрачной сцены, в которой их самих ещё нет.

use crate::culling::Frustum;
use crate::particle_gpu::{
    ParticleWork, draws, offset_row, particle_stages, pod_bytes, publish_particles,
    record_simulation, transition_depth_read_only,
};
use crate::terrain_foliage::mesh_gpu::vertex_input;
use crate::*;

const VERTEX_SHADER: MaterialShader = material_shader!("particle_mesh.vert");
const SHADOW_SHADER: MaterialShader = material_shader!("particle_mesh.shadow.vert");
const LOCAL_SHADOW_SHADER: MaterialShader = material_shader!("particle_mesh.shadow.local.vert");
const OPAQUE_SHADER: MaterialShader = material_shader!("mesh.frag.opaque.no_ao");
const MASK_SHADER: MaterialShader = material_shader!("mesh.frag.mask");
const SHADOW_MASK_SHADER: MaterialShader = material_shader!("shadow.frag");
const PUSH_STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
    vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw(),
);

/// Push constants `particle_mesh.vert`, 64 байта. `mesh.frag` читает только `params[0]`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct MeshPushGpu {
    /// (0 — уровень LOD, каскад или слой тени, первый слот, ёмкость).
    params: [u32; 4],
    /// (центр модели, шаг симуляции кадра).
    center_step: [f32; 4],
    /// (wetness, ripple_strength, индекс материала bindless, 0).
    film_material: [f32; 4],
    /// Сдвиг базы эмиттера в координаты вида, xyz.
    view_offset: [f32; 4],
}

const _: () = assert!(size_of::<MeshPushGpu>() == 64);

#[derive(Clone, Copy)]
pub(crate) struct MeshParticlePipelines {
    layout: vk::PipelineLayout,
    opaque: vk::Pipeline,
    mask: vk::Pipeline,
    shadow: vk::Pipeline,
    local_shadow: vk::Pipeline,
}

impl MeshParticlePipelines {
    pub(crate) fn destroy(self, device: &ash::Device) {
        // SAFETY: teardown waits for device idle, so nothing uses the pipelines and their layout.
        unsafe {
            for pipeline in [self.opaque, self.mask, self.shadow, self.local_shadow] {
                device.destroy_pipeline(pipeline, None);
            }
            device.destroy_pipeline_layout(self.layout, None);
        }
    }
}

/// Частицы рисуют только Lit без альфа-смешивания: для Blend нужна сортировка отдельных мешей,
/// а у custom shader и дерева собственный vertex shader.
fn supported(material: &GpuMaterial) -> bool {
    material.shader.is_none() && !material.tree && material.alpha_mode != AlphaMode::Blend
}

impl Renderer {
    /// Рисуют ли частицы-меши части с этим материалом. Часть с неподдерживаемым материалом
    /// пропускается, кадр при этом не падает.
    pub fn supports_particle_mesh(&self, material: MaterialId) -> bool {
        self.materials
            .get(material.0)
            .and_then(Option::as_ref)
            .is_some_and(supported)
    }

    /// Пайплайны создаются с первым эмиттером, который рисует меши, а не при запуске.
    pub(crate) fn ensure_particle_mesh_pipelines(&mut self) -> Result<(), RenderError> {
        if self.particles.mesh_pipelines.is_some() {
            return Ok(());
        }
        let device = self.device()?.clone();
        let sets = [
            self.frame_set_layout()?,
            self.material_set_layout()?,
            self.environment_set_layout
                .ok_or(RenderError::InvalidState("environment layout missing"))?,
            self.particle_set_layout()?,
        ];
        let ranges = [vk::PushConstantRange::default()
            .size(size_of::<MeshPushGpu>() as u32)
            .stage_flags(PUSH_STAGES)];
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&sets)
            .push_constant_ranges(&ranges);
        // SAFETY: set layouts and the push range match particle_mesh.vert and mesh.frag.
        let layout = unsafe { device.create_pipeline_layout(&info, None) }?;
        let bindless = self.bindless.is_some();
        let variants = [
            (VERTEX_SHADER, OPAQUE_SHADER, false),
            (VERTEX_SHADER, MASK_SHADER, false),
            (SHADOW_SHADER, SHADOW_MASK_SHADER, true),
            (LOCAL_SHADOW_SHADER, SHADOW_MASK_SHADER, true),
        ];
        let mut created = Vec::with_capacity(variants.len());
        for (vertex, fragment, shadow) in variants {
            let pipeline = self.pipeline_cache().and_then(|cache| {
                create_pipeline(
                    &device,
                    cache,
                    layout,
                    vertex.select(bindless),
                    fragment.select(bindless),
                    shadow,
                )
            });
            match pipeline {
                Ok(pipeline) => created.push(pipeline),
                Err(error) => {
                    // SAFETY: these objects were just created and were never used.
                    unsafe {
                        for pipeline in created {
                            device.destroy_pipeline(pipeline, None);
                        }
                        device.destroy_pipeline_layout(layout, None);
                    }
                    return Err(error);
                }
            }
        }
        self.particles.mesh_pipelines = Some(MeshParticlePipelines {
            layout,
            opaque: created[0],
            mask: created[1],
            shadow: created[2],
            local_shadow: created[3],
        });
        Ok(())
    }
}

fn create_pipeline(
    device: &ash::Device,
    cache: vk::PipelineCache,
    layout: vk::PipelineLayout,
    vertex: &[u8],
    fragment: &[u8],
    shadow: bool,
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
    let (bindings, mut attributes) = vertex_input(false);
    if shadow {
        // Теням нужны только позиция и UV.
        attributes.retain(|attribute| matches!(attribute.location, 0 | 2));
    }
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
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0)
        .depth_bias_enable(shadow)
        .depth_bias_constant_factor(1.25)
        .depth_bias_slope_factor(1.75);
    let samples = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let depth = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(true)
        .depth_write_enable(true)
        .depth_compare_op(vk::CompareOp::LESS);
    let formats: &[vk::Format] = if shadow {
        &[]
    } else {
        &[OFFSCREEN_FORMAT, VELOCITY_FORMAT]
    };
    // Состояния одинаковы: без `independentBlend` они не могут различаться.
    let attachments = [vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::RGBA); 2];
    let blend =
        vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments[..formats.len()]);
    let states = [
        vk::DynamicState::VIEWPORT,
        vk::DynamicState::SCISSOR,
        vk::DynamicState::CULL_MODE,
    ];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(formats)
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

/// Записывает шаг и отрисовку частиц-мешей сразу после непрозрачной геометрии. Без таких
/// эмиттеров не пишет ничего. Depth остаётся в `DEPTH_ATTACHMENT_OPTIMAL`.
pub(crate) fn record_mesh_particles(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    target: &mut OffscreenTarget,
    render_extent: vk::Extent2D,
    scene: &ScenePass<'_>,
) {
    let Some(pass) = scene
        .mesh_particles
        .as_ref()
        .filter(|pass| !pass.works.is_empty())
    else {
        return;
    };
    let stages = particle_stages(pass.works);
    if stages.simulation {
        transition_depth_read_only(
            device,
            command_buffer,
            target.depth.image,
            &mut target.depth_layout,
        );
        record_simulation(
            device,
            command_buffer,
            target.depth_set,
            render_extent,
            pass,
            scene.timestamps,
            GpuPass::MeshParticleSimulation,
        );
        publish_particles(device, command_buffer);
    }
    if stages.simulation || stages.draw {
        let (source_stage, source_access) = particle_depth_source_masks(target.depth_layout);
        pipeline_barrier(
            device,
            command_buffer,
            image_layout_barrier(
                target.depth.image,
                target.depth_layout,
                vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                source_stage,
                source_access,
                vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                    | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
                depth_subresource_range(),
            ),
        );
        target.depth_layout = vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL;
    }
    if !stages.draw {
        return;
    }
    for image in [&target.color, &target.velocity] {
        pipeline_barrier(
            device,
            command_buffer,
            image_layout_barrier(
                image.image,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                color_subresource_range(),
            ),
        );
    }
    let load = |view, layout| {
        vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(layout)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
    };
    let color = [&target.color, &target.velocity]
        .map(|image| load(image.view, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL));
    let depth = load(target.depth.view, vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL);
    let rendering_info = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: render_extent,
        })
        .layer_count(1)
        .color_attachments(&color)
        .depth_attachment(&depth);
    // SAFETY: the attachments match the pipeline formats and are in their attachment layouts.
    unsafe { device.cmd_begin_rendering(command_buffer, &rendering_info) };
    record_work_draws(
        device,
        command_buffer,
        render_extent,
        pass,
        scene.environment_set,
        scene.meshes,
        scene.materials,
        pass.works.iter().filter(|work| draws(work)),
        None,
        || update_stats(scene.stats, |stats| stats.scene_draw_calls += 1),
    );
    // SAFETY: this matches the preceding cmd_begin_rendering call.
    unsafe { device.cmd_end_rendering(command_buffer) };
    mark_pass(
        device,
        command_buffer,
        scene.timestamps,
        GpuPass::MeshParticleDraw,
    );
}

/// Тени частиц-мешей в открытом depth-only проходе каскада или локального слоя. Проход теней идёт до
/// симуляции вида, поэтому тень отстаёт от частицы на один шаг.
pub(crate) fn record_mesh_particle_shadows(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    extent: vk::Extent2D,
    index: u32,
    light_view_projection: [[f32; 4]; 4],
    shadow: &ShadowPass<'_>,
    local: bool,
) {
    let Some(pass) = shadow.mesh_particles.as_ref() else {
        return;
    };
    let frustum = Frustum::from_view_projection(light_view_projection);
    let casters = pass.works.iter().filter(|work| {
        let Some(mesh) = work.mesh.as_ref().filter(|mesh| mesh.shadow_count > 0) else {
            return false;
        };
        let visible = mesh.bounds.is_none_or(|bounds| {
            let (center, radius) = bounds.bounding_sphere();
            frustum.intersects_sphere(center, radius)
        });
        if !visible {
            update_stats(shadow.stats, |stats| stats.shadow_culled += 1);
        }
        visible
    });
    record_work_draws(
        device,
        command_buffer,
        extent,
        pass,
        shadow.environment_set,
        shadow.meshes,
        shadow.materials,
        casters,
        Some((index, local)),
        || update_stats(shadow.stats, |stats| stats.shadow_draw_calls += 1),
    );
}

/// Рисует поддерживаемые части моделей эмиттеров: по одному instanced-вызову на часть. `shadow` —
/// номер каскада или слоя и признак локального источника.
#[allow(clippy::too_many_arguments)]
fn record_work_draws<'a>(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    extent: vk::Extent2D,
    pass: &ParticlePass<'_>,
    environment_set: vk::DescriptorSet,
    meshes: &[Option<MeshBuffers>],
    materials: &[Option<GpuMaterial>],
    works: impl Iterator<Item = &'a ParticleWork>,
    shadow: Option<(u32, bool)>,
    count_draw: impl Fn(),
) {
    let Some(pipelines) = pass.pipelines.mesh else {
        return;
    };
    let mut prepared = false;
    for work in works {
        let Some(mesh_work) = &work.mesh else {
            continue;
        };
        let (first, count, offset) = if shadow.is_some() {
            (
                mesh_work.shadow_first,
                mesh_work.shadow_count,
                mesh_work.shadow_offset,
            )
        } else {
            (work.draw_first, work.draw_count, work.view_offset)
        };
        let [x, y, z] = mesh_work.extents.center;
        for part in &mesh_work.frame.parts {
            let mesh = meshes.get(part.mesh.0).and_then(Option::as_ref);
            let material = materials
                .get(part.material.map_or(DEFAULT_MATERIAL, |id| id.0))
                .and_then(Option::as_ref)
                .filter(|material| supported(material));
            let (Some(mesh), Some(material)) = (mesh, material) else {
                continue;
            };
            let pipeline = match shadow {
                Some((_, true)) => pipelines.local_shadow,
                Some((_, false)) => pipelines.shadow,
                None if matches!(material.alpha_mode, AlphaMode::Mask { .. }) => pipelines.mask,
                None => pipelines.opaque,
            };
            let push = MeshPushGpu {
                params: [
                    0,
                    shadow.map_or(0, |(index, _)| index),
                    first,
                    work.capacity,
                ],
                center_step: [x, y, z, mesh_work.motion_step],
                film_material: [
                    live_factor(mesh_work.frame.wetness),
                    live_factor(mesh_work.frame.ripple_strength),
                    material.index() as f32,
                    0.0,
                ],
                view_offset: offset_row(offset),
            };
            // SAFETY: the pipeline matches the open rendering; sets, buffers and the push range
            // match its layout and stay alive until this frame's fence completes.
            unsafe {
                if !prepared {
                    device.cmd_set_viewport(command_buffer, 0, &[scene_viewport(extent)]);
                    device.cmd_set_scissor(
                        command_buffer,
                        0,
                        &[vk::Rect2D {
                            offset: vk::Offset2D { x: 0, y: 0 },
                            extent,
                        }],
                    );
                    prepared = true;
                }
                device.cmd_bind_pipeline(command_buffer, vk::PipelineBindPoint::GRAPHICS, pipeline);
                device.cmd_set_cull_mode(
                    command_buffer,
                    if material.double_sided {
                        vk::CullModeFlags::NONE
                    } else {
                        vk::CullModeFlags::BACK
                    },
                );
                device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipelines.layout,
                    0,
                    &[pass.frame_set, material.set(), environment_set, work.set],
                    &[],
                );
                device.cmd_push_constants(
                    command_buffer,
                    pipelines.layout,
                    PUSH_STAGES,
                    0,
                    pod_bytes(&push),
                );
                device.cmd_bind_vertex_buffers(
                    command_buffer,
                    0,
                    &[mesh.vertex_buffer.buffer],
                    &[0],
                );
                device.cmd_bind_index_buffer(
                    command_buffer,
                    mesh.index_buffer.buffer,
                    0,
                    vk::IndexType::UINT32,
                );
                device.cmd_draw_indexed(command_buffer, mesh.index_count, count, 0, 0, 0);
            }
            count_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_particle_shaders_are_distinct_spirv() {
        for bindless in [false, true] {
            let shaders = [
                VERTEX_SHADER,
                SHADOW_SHADER,
                LOCAL_SHADOW_SHADER,
                OPAQUE_SHADER,
                MASK_SHADER,
                SHADOW_MASK_SHADER,
            ]
            .map(|shader| shader.select(bindless));
            for (index, shader) in shaders.iter().enumerate() {
                let words = ash::util::read_spv(&mut std::io::Cursor::new(shader)).unwrap();
                assert_eq!(words[0], 0x0723_0203);
                assert!(!shaders[..index].contains(shader));
            }
        }
    }

    #[test]
    fn particle_parts_are_validated_like_draws() {
        let frame = |mesh, material: Option<usize>| ParticleEmitterFrame {
            emitter: ParticleEmitterId(0),
            transform: [[0.0; 4]; 4],
            position: WorldPoint::default(),
            emitting: true,
            mesh: Some(ParticleMeshFrame {
                parts: vec![ParticleMeshPart {
                    mesh: MeshId(mesh),
                    material: material.map(MaterialId),
                }],
                visible: true,
                wetness: None,
                ripple_strength: None,
            }),
        };
        let slots = [Some(()), None];
        let check = |mesh, material| {
            validate_particle_meshes(&[frame(mesh, material)], &slots, &slots).is_ok()
        };
        assert!(check(0, None));
        assert!(!check(1, None));
        assert!(!check(0, Some(1)));
    }
}
