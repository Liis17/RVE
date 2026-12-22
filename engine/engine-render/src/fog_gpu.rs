//! Объёмный туман на GPU: пайплайны, уменьшенная цель вида и запись проходов.
//!
//! Проходы: raymarching объёмов в уменьшенную цель от дальних к ближним, размытие паттерна шагов с
//! учётом глубины и увеличение со смешиванием поверх цвета сцены. Цель живёт в `OffscreenTarget`,
//! создаётся при первом видимом объёме и всегда имеет половинный размер: качество Low использует её часть.

use crate::fog::{FOG_UNIFORM_SIZE, FogPlan, FogRect, fog_extent, plan_fog};
use crate::*;

const FOG_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fog.frag.spv"));
const FOG_BLUR_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fog_blur.frag.spv"));
const FOG_COMPOSITE_SHADER: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/fog_composite.frag.spv"));
/// `uvec4`: индекс объёма (у увеличения — их число), делитель и размер уменьшенной цели.
const FOG_PUSH_CONSTANTS_SIZE: usize = 16;
/// Делитель выделенной цели: наибольшее разрешение среди уровней качества.
const FOG_TARGET_DIVISOR: u32 = 2;

/// Пайплайны тумана; набор 0 — кадр, 1 — ресурсы тумана, 2 — окружение.
#[derive(Clone, Copy)]
pub(crate) struct FogPipelines {
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    march: vk::Pipeline,
    blur: vk::Pipeline,
    composite: vk::Pipeline,
}

impl FogPipelines {
    pub(crate) fn new(
        device: &ash::Device,
        cache: vk::PipelineCache,
        frame_layout: vk::DescriptorSetLayout,
        environment_layout: vk::DescriptorSetLayout,
    ) -> Result<Self, RenderError> {
        let binding = |index: u32, ty: vk::DescriptorType| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(index)
                .descriptor_type(ty)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)
        };
        let bindings = [
            binding(0, vk::DescriptorType::UNIFORM_BUFFER),
            binding(1, vk::DescriptorType::SAMPLED_IMAGE),
            binding(2, vk::DescriptorType::SAMPLED_IMAGE),
            binding(3, vk::DescriptorType::SAMPLED_IMAGE),
            binding(4, vk::DescriptorType::SAMPLER),
        ];
        let set_layout_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        // SAFETY: the bindings match fog.frag and fog_resolve.frag.
        let set_layout = unsafe { device.create_descriptor_set_layout(&set_layout_info, None) }?;
        let set_layouts = [frame_layout, set_layout, environment_layout];
        let push_constant_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(FOG_PUSH_CONSTANTS_SIZE as u32)];
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_constant_ranges);
        // SAFETY: all set layouts are alive and the fragment range matches the fog shaders.
        let layout = match unsafe { device.create_pipeline_layout(&layout_info, None) } {
            Ok(layout) => layout,
            Err(error) => {
                // SAFETY: the set layout was created above and nothing references it.
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(error.into());
            }
        };
        // Источник хранит (рассеянный свет, пропускание): итог = свет + пропускание × фон.
        let over = |source_alpha: vk::BlendFactor, destination_alpha: vk::BlendFactor| {
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA)
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(source_alpha)
                .dst_alpha_blend_factor(destination_alpha)
                .alpha_blend_op(vk::BlendOp::ADD)
        };
        let replace = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let shaders = [
            // Пропускания объёмов перемножаются.
            (
                FOG_SHADER,
                over(vk::BlendFactor::ZERO, vk::BlendFactor::SRC_ALPHA),
            ),
            (FOG_BLUR_SHADER, replace),
            // Альфа цели сцены не меняется.
            (
                FOG_COMPOSITE_SHADER,
                over(vk::BlendFactor::ZERO, vk::BlendFactor::ONE),
            ),
        ];
        let mut created = Vec::with_capacity(shaders.len());
        for (shader, blend) in shaders {
            match create_fullscreen_pipeline(device, cache, layout, OFFSCREEN_FORMAT, shader, blend)
            {
                Ok(pipeline) => created.push(pipeline),
                Err(error) => {
                    // SAFETY: the partially created objects belong to this device and are unused.
                    unsafe {
                        for pipeline in created {
                            device.destroy_pipeline(pipeline, None);
                        }
                        device.destroy_pipeline_layout(layout, None);
                        device.destroy_descriptor_set_layout(set_layout, None);
                    }
                    return Err(error);
                }
            }
        }
        Ok(Self {
            set_layout,
            layout,
            march: created[0],
            blur: created[1],
            composite: created[2],
        })
    }

    /// Освобождает пайплайны и layout; вызывается после ожидания простоя устройства.
    pub(crate) fn destroy(self, device: &ash::Device) {
        // SAFETY: the renderer waits for device idle before destroying fog resources.
        unsafe {
            for pipeline in [self.march, self.blur, self.composite] {
                device.destroy_pipeline(pipeline, None);
            }
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

/// Общие ресурсы тумана renderer: пайплайны, 3D-шум и его sampler.
#[derive(Clone, Copy)]
pub(crate) struct FogShared {
    pub(crate) pipelines: FogPipelines,
    pub(crate) noise: vk::ImageView,
    pub(crate) sampler: vk::Sampler,
}

/// Цель тумана одного кадрового слота вида.
pub(crate) struct FogTarget {
    raw: DeviceImage,
    blurred: DeviceImage,
    uniforms: HostBuffer,
    _pool: OwnedDescriptorPool,
    /// Набор с `raw` как входом: raymarching и размытие.
    raw_set: vk::DescriptorSet,
    /// Набор с `blurred` как входом: увеличение.
    blurred_set: vk::DescriptorSet,
    /// План текущего кадра; `None` — видимых объёмов нет.
    plan: Option<FogPlan>,
}

impl FogTarget {
    fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        render_extent: vk::Extent2D,
        depth: vk::ImageView,
        shared: FogShared,
    ) -> Result<Self, RenderError> {
        let image = || {
            DeviceImage::new(
                instance,
                device,
                physical_device,
                fog_extent(render_extent, FOG_TARGET_DIVISOR),
                OFFSCREEN_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                color_subresource_range(),
            )
        };
        let raw = image()?;
        let blurred = image()?;
        let uniforms = HostBuffer::new_empty(
            instance,
            device,
            physical_device,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            FOG_UNIFORM_SIZE,
        )?;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(2),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(6),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(2),
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(2)
            .pool_sizes(&pool_sizes);
        let pool = OwnedDescriptorPool::new(device, &pool_info)?;
        let layouts = [shared.pipelines.set_layout; 2];
        let allocate_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool.handle)
            .set_layouts(&layouts);
        // SAFETY: the pool was sized for exactly two sets of this layout.
        let sets = unsafe { device.allocate_descriptor_sets(&allocate_info) }?;
        for (set, source) in [(sets[0], raw.view), (sets[1], blurred.view)] {
            write_fog_set(device, set, &uniforms, depth, source, shared);
        }
        Ok(Self {
            raw,
            blurred,
            uniforms,
            _pool: pool,
            raw_set: sets[0],
            blurred_set: sets[1],
            plan: None,
        })
    }
}

fn write_fog_set(
    device: &ash::Device,
    set: vk::DescriptorSet,
    uniforms: &HostBuffer,
    depth: vk::ImageView,
    source: vk::ImageView,
    shared: FogShared,
) {
    let buffer_info = [vk::DescriptorBufferInfo::default()
        .buffer(uniforms.buffer)
        .offset(0)
        .range(FOG_UNIFORM_SIZE as u64)];
    let image = |view: vk::ImageView, layout: vk::ImageLayout| {
        [vk::DescriptorImageInfo::default()
            .image_view(view)
            .image_layout(layout)]
    };
    let depth_info = image(depth, vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL);
    let source_info = image(source, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    let noise_info = image(shared.noise, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    let sampler_info = [vk::DescriptorImageInfo::default().sampler(shared.sampler)];
    let write = |binding: u32, ty: vk::DescriptorType| {
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(binding)
            .descriptor_type(ty)
    };
    let writes = [
        write(0, vk::DescriptorType::UNIFORM_BUFFER).buffer_info(&buffer_info),
        write(1, vk::DescriptorType::SAMPLED_IMAGE).image_info(&depth_info),
        write(2, vk::DescriptorType::SAMPLED_IMAGE).image_info(&source_info),
        write(3, vk::DescriptorType::SAMPLED_IMAGE).image_info(&noise_info),
        write(4, vk::DescriptorType::SAMPLER).image_info(&sampler_info),
    ];
    // SAFETY: the set and resources are alive; the set is written before any command uses it.
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}

/// Готовит туман вида: план кадра, цель при первом использовании и uniform-данные.
/// Вызывается после ожидания fence слота цели.
pub(crate) fn prepare_fog(
    instance: &ash::Instance,
    device: &ash::Device,
    physical_device: vk::PhysicalDevice,
    scene: &mut OffscreenTarget,
    render_extent: vk::Extent2D,
    frame: &Frame<'_>,
    shared: Option<FogShared>,
) -> Result<(), RenderError> {
    let planned = shared.and_then(|shared| Some((shared, plan_fog(frame, render_extent)?)));
    let Some((shared, plan)) = planned else {
        if let Some(fog) = scene.fog.as_mut() {
            fog.plan = None;
        }
        return Ok(());
    };
    if scene.fog.is_none() {
        scene.fog = Some(FogTarget::new(
            instance,
            device,
            physical_device,
            render_extent,
            scene.depth.view,
            shared,
        )?);
    }
    let fog = scene
        .fog
        .as_mut()
        .ok_or(RenderError::InvalidState("цель тумана отсутствует"))?;
    fog.uniforms.write(&plan.uniforms)?;
    fog.plan = Some(plan);
    Ok(())
}

/// Записывает туман поверх цвета сцены. Цвет остаётся в `COLOR_ATTACHMENT_OPTIMAL`, depth переходит
/// в read-only layout, общий с частицами.
pub(crate) fn record_fog(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    target: &mut OffscreenTarget,
    render_extent: vk::Extent2D,
    scene: &ScenePass<'_>,
) {
    let (Some(pipelines), Some(fog)) = (scene.fog, target.fog.as_ref()) else {
        return;
    };
    let Some(plan) = fog.plan.as_ref() else {
        return;
    };
    particle_gpu::transition_depth_read_only(
        device,
        command_buffer,
        target.depth.image,
        &mut target.depth_layout,
    );
    let bind = |set: vk::DescriptorSet| {
        // SAFETY: the pipeline layout matches these live frame, fog and environment sets.
        unsafe {
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipelines.layout,
                0,
                &[scene.frame_set, set, scene.environment_set],
                &[],
            );
        }
    };
    let draw = |pipeline: vk::Pipeline, index: usize, rect: FogRect| {
        let push = [
            index as u32,
            plan.divisor,
            plan.extent.width,
            plan.extent.height,
        ];
        let scissor = [rect.vk()];
        // SAFETY: called inside dynamic rendering with a compatible color attachment; the
        // fragment range covers the pushed 16 bytes.
        unsafe {
            device.cmd_bind_pipeline(command_buffer, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_set_scissor(command_buffer, 0, &scissor);
            device.cmd_push_constants(
                command_buffer,
                pipelines.layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &push.map(u32::to_ne_bytes).concat(),
            );
            device.cmd_draw(command_buffer, 3, 1, 0, 0);
        }
    };
    // Размытие читает соседей на 2 пикселя, увеличение — ещё на один.
    let covered = plan.bounds.expanded(3, plan.extent);
    let composite = plan
        .bounds
        .expanded(1, plan.extent)
        .scaled(plan.divisor, render_extent);

    begin_fog_image(device, command_buffer, &fog.raw, plan.extent);
    bind(fog.raw_set);
    for (index, rect) in plan.rects.iter().enumerate() {
        draw(pipelines.march, index, *rect);
    }
    end_fog_image(device, command_buffer, &fog.raw);

    begin_fog_image(device, command_buffer, &fog.blurred, plan.extent);
    bind(fog.raw_set);
    draw(pipelines.blur, 0, covered);
    end_fog_image(device, command_buffer, &fog.blurred);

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
    begin_color_rendering(
        device,
        command_buffer,
        target.color.view,
        render_extent,
        vk::AttachmentLoadOp::LOAD,
    );
    bind(fog.blurred_set);
    draw(pipelines.composite, plan.rects.len(), composite);
    // SAFETY: this matches the composite cmd_begin_rendering call.
    unsafe { device.cmd_end_rendering(command_buffer) };
    mark_pass(
        device,
        command_buffer,
        scene.timestamps,
        GpuPass::VolumetricFog,
    );
}

/// Начинает рисование в очищенную часть уменьшенной цели: света нет, фон пропускается полностью.
fn begin_fog_image(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    image: &DeviceImage,
    extent: vk::Extent2D,
) {
    pipeline_barrier(
        device,
        command_buffer,
        image_layout_barrier(
            image.image,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::NONE,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            color_subresource_range(),
        ),
    );
    begin_color_rendering(
        device,
        command_buffer,
        image.view,
        extent,
        vk::AttachmentLoadOp::CLEAR,
    );
}

fn end_fog_image(device: &ash::Device, command_buffer: vk::CommandBuffer, image: &DeviceImage) {
    // SAFETY: this matches the cmd_begin_rendering call of begin_fog_image.
    unsafe { device.cmd_end_rendering(command_buffer) };
    pipeline_barrier(
        device,
        command_buffer,
        image_layout_barrier(
            image.image,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
            color_subresource_range(),
        ),
    );
}

fn begin_color_rendering(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    view: vk::ImageView,
    extent: vk::Extent2D,
    load_op: vk::AttachmentLoadOp,
) {
    let attachments = [vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(load_op)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 1.0],
            },
        })];
    let rendering_info = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent,
        })
        .layer_count(1)
        .color_attachments(&attachments);
    let viewport = [vk::Viewport {
        x: 0.0,
        y: 0.0,
        width: extent.width as f32,
        height: extent.height as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    }];
    // SAFETY: the attachment covers the extent and is in COLOR_ATTACHMENT_OPTIMAL.
    unsafe {
        device.cmd_begin_rendering(command_buffer, &rendering_info);
        device.cmd_set_viewport(command_buffer, 0, &viewport);
    }
}

impl Renderer {
    /// Ресурсы тумана для вызова render. Шум создаётся при первом кадре, который содержит объёмы.
    pub(crate) fn fog_shared(&mut self, needed: bool) -> Result<Option<FogShared>, RenderError> {
        if needed && self.fog_noise.is_none() {
            let image =
                self.upload_color_lut(fog::FOG_NOISE_SIZE, &color_lut_bytes(&fog::fog_noise()))?;
            self.fog_noise = Some(image);
        }
        Ok(
            match (self.fog_pipelines, self.fog_noise.as_ref(), self.sampler) {
                (Some(pipelines), Some(noise), Some(sampler)) => Some(FogShared {
                    pipelines,
                    noise: noise.view,
                    sampler,
                }),
                _ => None,
            },
        )
    }
}
