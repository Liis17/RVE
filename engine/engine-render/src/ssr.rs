//! Optional opaque MRT, final-depth min pyramid and additive specular replacement.
use crate::*;
mod history;
pub(crate) use history::{History, Request};
use std::collections::HashMap;
use vk::{AccessFlags2 as A, DescriptorType as D, ImageLayout as L, PipelineStageFlags2 as Stage};

pub(crate) const FORMATS: [vk::Format; 5] = [
    OFFSCREEN_FORMAT,
    VELOCITY_FORMAT,
    OFFSCREEN_FORMAT,
    OFFSCREEN_FORMAT,
    OFFSCREEN_FORMAT,
];

/// Only the opaque color outputs change. The original vertex, depth and raster state
/// are still borrowed from the builder until create_graphics_pipelines returns.
pub(crate) fn variants(
    device: &ash::Device,
    cache: vk::PipelineCache,
    infos: &[vk::GraphicsPipelineCreateInfo<'_>],
) -> Result<Vec<vk::Pipeline>, RenderError> {
    let masks = [vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::RGBA); 5];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&masks);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&FORMATS)
        .depth_attachment_format(DEPTH_FORMAT);
    let mut batch = infos.to_vec();
    for info in &mut batch {
        info.p_next = std::ptr::from_mut(&mut rendering).cast();
        info.p_color_blend_state = &blend;
    }
    // SAFETY: the replacement states live through this synchronous creation.
    unsafe { device.create_graphics_pipelines(cache, &batch, None) }.map_err(|(partial, error)| {
        for pipeline in partial {
            // SAFETY: partial results were never submitted.
            unsafe { device.destroy_pipeline(pipeline, None) };
        }
        error.into()
    })
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) variants: HashMap<vk::Pipeline, vk::Pipeline>,
    disabled: bool,
    pub(crate) variants_ready: bool,
    allocation_warned: bool,
    hiz: Option<OcclusionPipelines>,
    trace: Pass,
    resolve: Pass,
    compose: Pass,
}

#[derive(Default)]
struct Pass {
    set: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
}

impl Pass {
    fn create(
        &mut self,
        device: &ash::Device,
        cache: vk::PipelineCache,
        inputs: u32,
        outputs: u32,
        shader: &[u8],
        push: u32,
    ) -> Result<(), RenderError> {
        let compute = outputs > 0;
        let stage = if compute {
            vk::ShaderStageFlags::COMPUTE
        } else {
            vk::ShaderStageFlags::FRAGMENT
        };
        let bindings: Vec<_> = (0..inputs + outputs)
            .map(|i| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i)
                    .descriptor_type(if i < inputs {
                        D::SAMPLED_IMAGE
                    } else {
                        D::STORAGE_IMAGE
                    })
                    .descriptor_count(1)
                    .stage_flags(stage)
            })
            .collect();
        // SAFETY: layouts match the contiguous bindings and push range in the shader.
        unsafe {
            self.set = device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let range = [vk::PushConstantRange::default()
                .stage_flags(stage)
                .size(push)];
            self.layout = device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[self.set])
                    .push_constant_ranges(&range[..usize::from(push > 0)]),
                None,
            )?;
        }
        self.pipeline = if compute {
            create_compute_pipeline(device, cache, self.layout, shader)?
        } else {
            create_fullscreen_pipeline(
                device,
                cache,
                self.layout,
                OFFSCREEN_FORMAT,
                shader,
                vk::PipelineColorBlendAttachmentState::default()
                    .blend_enable(true)
                    .src_color_blend_factor(vk::BlendFactor::ONE)
                    .dst_color_blend_factor(vk::BlendFactor::ONE)
                    .color_blend_op(vk::BlendOp::ADD)
                    .color_write_mask(
                        vk::ColorComponentFlags::R
                            | vk::ColorComponentFlags::G
                            | vk::ColorComponentFlags::B,
                    ),
            )?
        };
        Ok(())
    }
    fn dispatch(
        &self,
        d: &ash::Device,
        c: vk::CommandBuffer,
        set: vk::DescriptorSet,
        size: vk::Extent2D,
        params: &[f32],
    ) {
        let bytes: Vec<_> = params.iter().flat_map(|v| v.to_ne_bytes()).collect();
        // SAFETY: descriptors and push data match the active pass; writes are bounded by size.
        unsafe {
            d.cmd_bind_pipeline(c, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            d.cmd_bind_descriptor_sets(
                c,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[set],
                &[],
            );
            d.cmd_push_constants(c, self.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
            d.cmd_dispatch(c, size.width.div_ceil(8), size.height.div_ceil(8), 1);
        }
    }
}
impl Renderer {
    pub(crate) fn ensure_ssr(&mut self) -> Result<(), RenderError> {
        // Completed variants may still be used by other slots. Keep them and
        // retry missing variants on the next frame, never bind an incomplete set.
        self.ssr.variants_ready = false;
        match self.prepare_ssr_pipelines() {
            Ok(()) => self.ssr.variants_ready = self.ssr.hiz.is_some(),
            Err(error) => self.ssr.allocation_failure(error)?,
        }
        Ok(())
    }

    fn prepare_ssr_pipelines(&mut self) -> Result<(), RenderError> {
        if self.ssr.disabled {
            return Ok(());
        }
        if self.ssr.hiz.is_none() {
            let instance = self.instance()?;
            // SAFETY: the selected adapter belongs to this instance.
            let limits =
                unsafe { instance.get_physical_device_properties(self.physical_device) }.limits;
            let features = |format| {
                // SAFETY: queries the same live adapter as the limits above.
                unsafe {
                    instance.get_physical_device_format_properties(self.physical_device, format)
                }
                .optimal_tiling_features
            };
            use vk::FormatFeatureFlags as F;
            if limits.max_color_attachments < 5
                || limits.max_fragment_output_attachments < 5
                || !features(OFFSCREEN_FORMAT)
                    .contains(F::COLOR_ATTACHMENT_BLEND | F::STORAGE_IMAGE | F::SAMPLED_IMAGE)
                || !features(vk::Format::R32_SFLOAT).contains(F::STORAGE_IMAGE | F::SAMPLED_IMAGE)
            {
                self.ssr.disabled = true;
                eprintln!(
                    "SSR disabled: five color outputs, HDR blending/storage and R32F storage required"
                );
                return Ok(());
            }
            let device = self.device()?.clone();
            let cache = self.pipeline_cache()?;
            let result = self.ssr.initialize(&device, cache);
            if let Err(error) = result {
                self.ssr.destroy(&device);
                return Err(error);
            }
        }
        self.ensure_ssr_variants()
    }
}
impl State {
    fn initialize(
        &mut self,
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<(), RenderError> {
        self.hiz = Some(OcclusionPipelines::new(device, cache)?);
        self.trace.create(
            device,
            cache,
            4,
            1,
            include_bytes!(concat!(env!("OUT_DIR"), "/ssr.comp.spv")),
            48,
        )?;
        self.resolve.create(
            device,
            cache,
            5,
            2,
            include_bytes!(concat!(env!("OUT_DIR"), "/ssr_temporal.comp.spv")),
            96,
        )?;
        self.compose.create(
            device,
            cache,
            3,
            0,
            include_bytes!(concat!(env!("OUT_DIR"), "/ssr.frag.spv")),
            0,
        )
    }
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        if let Some(p) = self.hiz.take() {
            p.destroy(device)
        }
        // SAFETY: either initialization failed before use or teardown waited for all submissions.
        unsafe {
            for (_, pipeline) in self.variants.drain() {
                device.destroy_pipeline(pipeline, None)
            }
            for pass in [&mut self.trace, &mut self.resolve, &mut self.compose] {
                device.destroy_pipeline(pass.pipeline, None);
                device.destroy_pipeline_layout(pass.layout, None);
                device.destroy_descriptor_set_layout(pass.set, None);
                *pass = Pass::default();
            }
        }
    }
    fn allocation_failure(&mut self, error: RenderError) -> Result<(), RenderError> {
        if !matches!(
            error,
            RenderError::Vulkan(
                vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
                    | vk::Result::ERROR_OUT_OF_HOST_MEMORY
                    | vk::Result::ERROR_TOO_MANY_OBJECTS
                    | vk::Result::ERROR_OUT_OF_POOL_MEMORY
                    | vk::Result::ERROR_FRAGMENTED_POOL
                    | vk::Result::ERROR_FRAGMENTATION
            )
        ) {
            return Err(error);
        }
        if !self.allocation_warned {
            eprintln!("SSR allocation failed, using probes and environment lighting: {error}");
            self.allocation_warned = true;
        }
        Ok(())
    }

    pub(crate) fn prepare(
        &mut self,
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        target: &mut OffscreenTarget,
        history: &mut History,
        request: Request<'_>,
    ) -> Result<bool, RenderError> {
        let frame = request.frame;
        if self.variants_ready && frame.view.post.ssr_requested(frame.debug_view) {
            let extent = request.plan.key.render_extent;
            let size = vk::Extent2D {
                width: extent.width,
                height: extent.height,
            };
            let result = self
                .ensure_target(instance, device, physical, target, size)
                .and_then(|()| history.prepare(instance, device, physical, target, request));
            match result {
                Ok(()) => return Ok(true),
                Err(error) => self.allocation_failure(error)?,
            }
        }
        // Frame preparation follows the slot fence. Other slots retain their
        // own Arc to the previous history until their submissions complete.
        history.discard(&mut target.ssr);
        Ok(false)
    }

    fn ensure_target(
        &self,
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        target: &mut OffscreenTarget,
        size: vk::Extent2D,
    ) -> Result<(), RenderError> {
        let pipelines = self.hiz.expect("ready SSR pipelines");
        if target.ssr.is_some() {
            return Ok(());
        }
        let image = |usage| {
            DeviceImage::new(
                instance,
                device,
                physical,
                size,
                OFFSCREEN_FORMAT,
                vk::ImageUsageFlags::SAMPLED | usage,
                color_subresource_range(),
            )
        };
        let attachment = || image(vk::ImageUsageFlags::COLOR_ATTACHMENT);
        let mrt = [attachment()?, attachment()?, attachment()?];
        let trace = image(vk::ImageUsageFlags::STORAGE)?;
        let hiz = occlusion::OcclusionTarget::new(
            instance,
            device,
            physical,
            size,
            target.depth.view,
            pipelines,
        )?;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(D::SAMPLED_IMAGE)
                .descriptor_count(12),
            vk::DescriptorPoolSize::default()
                .ty(D::STORAGE_IMAGE)
                .descriptor_count(3),
        ];
        let pool = OwnedDescriptorPool::new(
            device,
            &vk::DescriptorPoolCreateInfo::default()
                .pool_sizes(&pool_sizes)
                .max_sets(3),
        )?;
        // SAFETY: one set per pipeline; pool owned by this fence slot.
        let sets = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool.handle)
                    .set_layouts(&[self.trace.set, self.compose.set, self.resolve.set]),
            )
        }?;
        write_set(
            device,
            sets[0],
            &[
                target.color.view,
                target.depth.view,
                mrt[0].view,
                hiz.hiz.view,
                trace.view,
            ],
            4,
            3,
        );
        write_set(
            device,
            sets[1],
            &[trace.view, mrt[1].view, mrt[2].view],
            3,
            3,
        );
        target.ssr = Some(Target {
            mrt,
            trace,
            hiz,
            _pool: pool,
            trace_set: sets[0],
            compose_set: sets[1],
            resolve_set: sets[2],
            resolve: None,
        });
        Ok(())
    }
}
fn write_set(
    device: &ash::Device,
    set: vk::DescriptorSet,
    views: &[vk::ImageView],
    inputs: usize,
    general_start: usize,
) {
    for (index, &view) in views.iter().enumerate() {
        let image = [vk::DescriptorImageInfo::default()
            .image_view(view)
            .image_layout(if index >= general_start {
                L::GENERAL
            } else {
                L::SHADER_READ_ONLY_OPTIMAL
            })];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(index as u32)
            .descriptor_type(if index < inputs {
                D::SAMPLED_IMAGE
            } else {
                D::STORAGE_IMAGE
            })
            .image_info(&image)];
        // SAFETY: set is idle and all views outlive its submitted uses.
        unsafe { device.update_descriptor_sets(&writes, &[]) };
    }
}

pub(crate) struct Target {
    mrt: [DeviceImage; 3],
    trace: DeviceImage,
    hiz: occlusion::OcclusionTarget,
    _pool: OwnedDescriptorPool,
    trace_set: vk::DescriptorSet,
    compose_set: vk::DescriptorSet,
    resolve_set: vk::DescriptorSet,
    resolve: Option<history::Resolve>,
}
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub(crate) state: &'a State,
    pub(crate) settings: post::Ssr,
    pub(crate) projection: [[f32; 4]; 4],
}
pub(crate) fn select(view: Option<View<'_>>, original: vk::Pipeline) -> vk::Pipeline {
    view.and_then(|v| v.state.variants.get(&original).copied())
        .unwrap_or(original)
}
const COLOR: L = L::COLOR_ATTACHMENT_OPTIMAL;
const READ: L = L::SHADER_READ_ONLY_OPTIMAL;
const DEPTH: L = L::DEPTH_ATTACHMENT_OPTIMAL;
fn transition(d: &ash::Device, c: vk::CommandBuffer, image: &DeviceImage, old: L, new: L) {
    let scope = |layout| match layout {
        COLOR => (
            Stage::COLOR_ATTACHMENT_OUTPUT,
            A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE,
        ),
        DEPTH => (
            Stage::EARLY_FRAGMENT_TESTS | Stage::LATE_FRAGMENT_TESTS,
            A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
        ),
        READ => (
            Stage::COMPUTE_SHADER | Stage::FRAGMENT_SHADER,
            A::SHADER_SAMPLED_READ,
        ),
        L::GENERAL => (Stage::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE),
        _ => (Stage::NONE, A::NONE),
    };
    let (src, sa) = scope(old);
    let (dst, da) = scope(new);
    let range = if old == DEPTH || new == DEPTH {
        depth_subresource_range()
    } else {
        color_subresource_range()
    };
    pipeline_barrier(
        d,
        c,
        image_layout_barrier(image.image, old, new, src, sa, dst, da, range),
    );
}
impl Target {
    pub(crate) fn attachments(
        &self,
        d: &ash::Device,
        c: vk::CommandBuffer,
    ) -> [vk::RenderingAttachmentInfo<'static>; 3] {
        self.mrt.each_ref().map(|image| {
            transition(d, c, image, L::UNDEFINED, COLOR);
            vk::RenderingAttachmentInfo::default()
                .image_view(image.view)
                .image_layout(COLOR)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue { float32: [0.; 4] },
                })
        })
    }
}
impl View<'_> {
    pub(crate) fn record(
        self,
        d: &ash::Device,
        c: vk::CommandBuffer,
        target: &mut OffscreenTarget,
        size: vk::Extent2D,
        jitter: [f32; 2],
    ) {
        let t = target.ssr.as_mut().unwrap();
        for image in [&target.color, &target.velocity].into_iter().chain(&t.mrt) {
            transition(d, c, image, COLOR, READ)
        }
        transition(d, c, &target.depth, DEPTH, READ);
        occlusion::record_hiz(d, c, self.state.hiz.unwrap(), &mut t.hiz, true);
        transition(d, c, &t.trace, L::UNDEFINED, L::GENERAL);
        let p = self.projection;
        let s = self.settings;
        let [near, far] = camera_near_far(p);
        self.state.trace.dispatch(
            d,
            c,
            t.trace_set,
            size,
            &[
                p[0][0],
                p[1][1],
                jitter[0] - p[2][0],
                jitter[1] - p[2][1],
                near,
                far,
                s.max_distance,
                s.thickness,
                s.roughness_cutoff,
                s.max_steps as f32,
                occlusion::hiz_mip_extents(size).len() as f32,
                0.,
            ],
        );
        transition(d, c, &t.trace, L::GENERAL, READ);
        if let Some(resolve) = &t.resolve {
            resolve.record(d, c, &self.state.resolve, t.resolve_set)
        }
        transition(d, c, &target.color, READ, COLOR);
        transition(d, c, &target.velocity, READ, COLOR);
        transition(d, c, &target.depth, READ, DEPTH);
        let attachments = [vk::RenderingAttachmentInfo::default()
            .image_view(target.color.view)
            .image_layout(COLOR)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let area = vk::Rect2D::default().extent(size);
        let rendering = vk::RenderingInfo::default()
            .render_area(area)
            .layer_count(1)
            .color_attachments(&attachments);
        let pass = &self.state.compose;
        // SAFETY: HDR is loaded as an attachment only. The fragment shader reads three separate images.
        unsafe {
            d.cmd_begin_rendering(c, &rendering);
            d.cmd_bind_pipeline(c, vk::PipelineBindPoint::GRAPHICS, pass.pipeline);
            d.cmd_bind_descriptor_sets(
                c,
                vk::PipelineBindPoint::GRAPHICS,
                pass.layout,
                0,
                &[t.compose_set],
                &[],
            );
            d.cmd_set_viewport(
                c,
                0,
                &[vk::Viewport::default()
                    .width(size.width as f32)
                    .height(size.height as f32)
                    .max_depth(1.)],
            );
            d.cmd_set_scissor(c, 0, &[area]);
            d.cmd_draw(c, 3, 1, 0, 0);
            d.cmd_end_rendering(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_allocation_failures_allow_ssr_fallback() {
        let mut state = State::default();
        for code in [
            vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
            vk::Result::ERROR_OUT_OF_HOST_MEMORY,
            vk::Result::ERROR_TOO_MANY_OBJECTS,
            vk::Result::ERROR_OUT_OF_POOL_MEMORY,
            vk::Result::ERROR_FRAGMENTED_POOL,
            vk::Result::ERROR_FRAGMENTATION,
        ] {
            state.allocation_failure(RenderError::Vulkan(code)).unwrap();
            assert!(state.allocation_warned);
            assert!(!state.disabled);
        }
        for code in [
            vk::Result::ERROR_DEVICE_LOST,
            vk::Result::ERROR_INITIALIZATION_FAILED,
            vk::Result::ERROR_FORMAT_NOT_SUPPORTED,
        ] {
            assert!(
                matches!(state.allocation_failure(RenderError::Vulkan(code)),Err(RenderError::Vulkan(actual)) if actual==code)
            );
        }
        assert!(
            state
                .allocation_failure(RenderError::InvalidState("layout"))
                .is_err()
        );
    }
    // One scanline of a projected ray. Independent brute force and hierarchical
    // traversal both evaluate the full reciprocal-depth interval of each cell.
    fn scan(depth: &[f32], hierarchical: bool, budget: usize) -> Option<usize> {
        let levels = occlusion::hiz_mip_extents(vk::Extent2D {
            width: 1,
            height: depth.len() as u32,
        });
        let mut pyramid = vec![depth.to_vec()];
        for level in levels {
            let prev = pyramid.last().unwrap();
            let next = (0..level.height as usize)
                .map(|i| {
                    prev[(2 * i).min(prev.len() - 1)].min(prev[(2 * i + 1).min(prev.len() - 1)])
                })
                .collect();
            pyramid.push(next);
        }
        let z = |x: usize| 1.0 / (1.0 - 0.8 * x as f32 / depth.len() as f32);
        let mut x = 0;
        let mut level = usize::from(hierarchical);
        for _ in 0..budget {
            if x == depth.len() {
                break;
            }
            let end = (((x >> level) + 1) << level).min(depth.len());
            let nearest = pyramid[level][x >> level];
            if z(end) >= nearest {
                if level > 0 {
                    level -= 1;
                    continue;
                }
                if x > 0 && z(x) <= nearest + 0.1 {
                    return Some(x);
                }
            }
            x = end;
            if hierarchical {
                level = (level + 1).min(pyramid.len() - 1)
            }
        }
        None
    }
    #[test]
    fn final_depth_preserves_thin_late_hits_and_screen_exit() {
        for n in [1, 3, 7, 12, 33] {
            let mut depth = vec![f32::INFINITY; n];
            assert_eq!(scan(&depth, true, 256), None);
            for i in 1..n {
                depth[i] = 1.0 / (1.0 - 0.8 * (i as f32 + 0.5) / n as f32);
                assert_eq!(scan(&depth, false, 256), Some(i));
                assert_eq!(scan(&depth, true, 256), Some(i));
                assert_eq!(scan(&depth, true, 1), None);
                depth[i] = 0.2;
                assert_eq!(scan(&depth, true, 256), None);
                depth[i] = f32::INFINITY;
            }
        }
    }
    #[test]
    fn replacement_preserves_fallback_on_miss_and_equal_radiance() {
        let scale = 0.25;
        let fallback = 2.0 * scale;
        let correction = |hit: f32, confidence: f32| confidence * (hit * scale - fallback);
        assert_eq!(correction(4., 0.), 0.);
        assert_eq!(correction(2., 1.), 0.);
        assert_eq!(fallback + correction(4., 1.), 1.);
    }
}
