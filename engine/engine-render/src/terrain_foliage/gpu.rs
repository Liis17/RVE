//! Per-slot scatter resources and command recording.
use super::scatter::{CANDIDATE_BYTES, PushConstants, RANGE_BYTES, TILE_BYTES, TypeGpu};
use crate::*;

#[derive(Default)]
pub(crate) struct ScatterPipelines {
    set_layout: Option<vk::DescriptorSetLayout>,
    layout: Option<vk::PipelineLayout>,
    pipelines: Vec<vk::Pipeline>,
}
impl ScatterPipelines {
    pub(crate) fn new(device: &ash::Device, cache: vk::PipelineCache) -> Result<Self, RenderError> {
        let mut result = Self::default();
        if let Err(error) = result.build(device, cache) {
            result.destroy(device);
            return Err(error);
        }
        Ok(result)
    }
    fn build(&mut self, device: &ash::Device, cache: vk::PipelineCache) -> Result<(), RenderError> {
        let bindings: Vec<_> = (0..8)
            .map(|index| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(index)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
                    .descriptor_type(match index {
                        0 | 1 => vk::DescriptorType::SAMPLED_IMAGE,
                        2 => vk::DescriptorType::SAMPLER,
                        _ => vk::DescriptorType::STORAGE_BUFFER,
                    })
            })
            .collect();
        // SAFETY: bindings match the shared scatter shader ABI.
        let set = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
        }?;
        self.set_layout = Some(set);
        let sets = [set];
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(size_of::<PushConstants>() as u32)];
        // SAFETY: the descriptor layout is live and the push range is 48 bytes.
        let layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&sets)
                    .push_constant_ranges(&ranges),
                None,
            )
        }?;
        self.layout = Some(layout);
        for shader in [
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_count.comp.spv")).as_slice(),
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_prefix.comp.spv")).as_slice(),
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_emit.comp.spv")).as_slice(),
        ] {
            self.pipelines
                .push(create_compute_pipeline(device, cache, layout, shader)?);
        }
        Ok(())
    }
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: creation failed or teardown has waited for device idle; sets are freed first.
        unsafe {
            for pipeline in self.pipelines.drain(..) {
                device.destroy_pipeline(pipeline, None);
            }
            if let Some(layout) = self.layout.take() {
                device.destroy_pipeline_layout(layout, None);
            }
            if let Some(layout) = self.set_layout.take() {
                device.destroy_descriptor_set_layout(layout, None);
            }
        }
    }
    pub(crate) fn set_layout(&self) -> Result<vk::DescriptorSetLayout, RenderError> {
        self.set_layout
            .ok_or(RenderError::InvalidState("scatter layout missing"))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResourceAction {
    Create,
    Reuse,
    Retire,
    None,
}
pub(crate) fn resource_action(drawable: bool, exists: bool) -> ResourceAction {
    match (drawable, exists) {
        (true, false) => ResourceAction::Create,
        (true, true) => ResourceAction::Reuse,
        (false, true) => ResourceAction::Retire,
        (false, false) => ResourceAction::None,
    }
}

// Pool drops before all buffers referenced by its sets.
pub(crate) struct ScatterBuffers {
    pub(crate) _card: super::card_gpu::CardSet,
    pub(crate) cull: super::cull_gpu::CullBuffers,
    _pool: OwnedDescriptorPool,
    pub(crate) set: vk::DescriptorSet,
    _buffers: Vec<DeviceBuffer>,
    _types: HostBuffer,
    counters: HostBuffer,
}
// Both arrays stay in GENERAL from clear through incremental uploads and sampling.
fn scatter_images(foliage: vk::ImageView, heights: vk::ImageView) -> [vk::DescriptorImageInfo; 2] {
    [foliage, heights].map(|view| {
        vk::DescriptorImageInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::GENERAL)
    })
}

impl ScatterBuffers {
    pub(crate) fn new(renderer: &Renderer, terrain: &TerrainResource) -> Result<Self, RenderError> {
        let device = renderer.device()?;
        let instance = renderer.instance()?;
        let physical = renderer.physical_device;
        let sizes = [TILE_BYTES, RANGE_BYTES, CANDIDATE_BYTES];
        let buffers = sizes
            .into_iter()
            .map(|size| {
                DeviceBuffer::new(
                    instance,
                    device,
                    physical,
                    vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
                    size,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut types = vec![0u8; 256 * size_of::<TypeGpu>()];
        for ty in &terrain.foliage_types {
            let value = TypeGpu::from(ty);
            let offset = usize::from(ty.id) * size_of::<TypeGpu>();
            for (dst, word) in types[offset..offset + 32]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(
                    value
                        .density_scale_distance
                        .map(f32::to_bits)
                        .into_iter()
                        .chain(value.flags),
                )
            {
                dst.copy_from_slice(&word.to_ne_bytes());
            }
        }
        let types = HostBuffer::new(
            instance,
            device,
            physical,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &types,
        )?;
        let counters = HostBuffer::new(
            instance,
            device,
            physical,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &[0; 16],
        )?;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(2),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(1),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(5),
        ];
        let pool = OwnedDescriptorPool::new(
            device,
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&pool_sizes),
        )?;
        let layouts = [renderer.scatter_pipelines.set_layout()?];
        // SAFETY: pool has capacity for this layout.
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool.handle)
                    .set_layouts(&layouts),
            )
        }?[0];
        for (binding, image) in
            scatter_images(terrain.chunk_foliage.view, terrain.chunk_heights.view)
                .into_iter()
                .enumerate()
        {
            let info = [image];
            // SAFETY: images and pool outlive the set.
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(binding as u32)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&info)],
                    &[],
                )
            };
        }
        let sampler = [vk::DescriptorImageInfo::default().sampler(terrain._chunk_sampler.handle)];
        // SAFETY: terrain owns the sampler for the entire lifetime of this set.
        unsafe {
            device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(2)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&sampler)],
                &[],
            )
        };
        for (binding, buffer, size) in [
            (3, buffers[0].buffer, TILE_BYTES),
            (4, types.buffer, types.size),
            (5, buffers[1].buffer, RANGE_BYTES),
            (6, buffers[2].buffer, CANDIDATE_BYTES),
            (7, counters.buffer, 16),
        ] {
            let info = [vk::DescriptorBufferInfo::default()
                .buffer(buffer)
                .range(size as u64)];
            // SAFETY: each range fits its live buffer, owned with the pool.
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(binding)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&info)],
                    &[],
                )
            };
        }
        let cull = super::cull_gpu::CullBuffers::new(
            renderer,
            buffers[2].buffer,
            buffers[1].buffer,
            terrain.foliage_parts.len(),
            super::has_billboards(&terrain.foliage_types),
        )?;
        let card = super::card_gpu::CardSet::new(
            renderer,
            terrain,
            buffers[2].buffer,
            cull.buffers[4].buffer,
            cull.buffers[3].buffer,
        )?;
        Ok(Self {
            _card: card,
            cull,
            _pool: pool,
            set,
            _buffers: buffers,
            _types: types,
            counters,
        })
    }
}

pub(crate) struct ScatterPass {
    pub(crate) set: vk::DescriptorSet,
    pub(crate) tiles: vk::Buffer,
    pub(crate) bytes: Vec<u8>,
    pub(crate) push: PushConstants,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) pipelines: [vk::Pipeline; 3],
    pub(crate) completed: [u32; 2],
}
impl ScatterPipelines {
    pub(crate) fn pass(
        &self,
        buffers: &ScatterBuffers,
        bytes: Vec<u8>,
        push: PushConstants,
    ) -> Result<ScatterPass, RenderError> {
        // Fence of this frame slot has completed, like profiler timestamp readback.
        // Report actual previous GPU counts instead of estimating from tile masks.
        let counts = buffers.counters.read_bytes(8)?;
        Ok(ScatterPass {
            set: buffers.set,
            tiles: buffers._buffers[0].buffer,
            bytes,
            push,
            layout: self
                .layout
                .ok_or(RenderError::InvalidState("scatter pipeline missing"))?,
            pipelines: self
                .pipelines
                .as_slice()
                .try_into()
                .map_err(|_| RenderError::InvalidState("scatter pipelines missing"))?,
            completed: [
                u32::from_ne_bytes(counts[..4].try_into().unwrap()),
                u32::from_ne_bytes(counts[4..].try_into().unwrap()),
            ],
        })
    }
}
/// Count and emit use one workgroup per tile in rows of `DISPATCH_ROW`; the prefix is one group.
pub(crate) fn dispatch_groups(tile_count: u32) -> Option<[[u32; 2]; 3]> {
    (tile_count > 0).then(|| {
        let row = super::scatter::DISPATCH_ROW;
        let tiles = [tile_count.min(row), tile_count.div_ceil(row)];
        [tiles, [1, 1], tiles]
    })
}
pub(crate) fn record(device: &ash::Device, command: vk::CommandBuffer, pass: &ScatterPass) {
    let Some(groups) = dispatch_groups(pass.push.counts[0]) else {
        return;
    };
    // SAFETY: outside rendering, live per-slot buffers after fence; aligned updates <= 64 KiB.
    unsafe {
        for (index, bytes) in pass.bytes.chunks(65536).enumerate() {
            device.cmd_update_buffer(command, pass.tiles, (index * 65536) as u64, bytes);
        }
        let upload = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)];
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&upload),
        );
        device.cmd_bind_descriptor_sets(
            command,
            vk::PipelineBindPoint::COMPUTE,
            pass.layout,
            0,
            &[pass.set],
            &[],
        );
        let push = std::slice::from_raw_parts(
            (&pass.push as *const PushConstants).cast::<u8>(),
            size_of::<PushConstants>(),
        );
        device.cmd_push_constants(command, pass.layout, vk::ShaderStageFlags::COMPUTE, 0, push);
        for (index, groups) in groups.into_iter().enumerate() {
            device.cmd_bind_pipeline(
                command,
                vk::PipelineBindPoint::COMPUTE,
                pass.pipelines[index],
            );
            device.cmd_dispatch(command, groups[0], groups[1], 1);
            let last = index == 2;
            let barriers = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .dst_stage_mask(if last {
                    vk::PipelineStageFlags2::COMPUTE_SHADER
                        | vk::PipelineStageFlags2::VERTEX_SHADER
                        | vk::PipelineStageFlags2::DRAW_INDIRECT
                        | vk::PipelineStageFlags2::HOST
                } else {
                    vk::PipelineStageFlags2::COMPUTE_SHADER
                })
                .dst_access_mask(if last {
                    vk::AccessFlags2::SHADER_STORAGE_READ
                        | vk::AccessFlags2::INDIRECT_COMMAND_READ
                        | vk::AccessFlags2::HOST_READ
                } else {
                    vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE
                })];
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().memory_barriers(&barriers),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    #[test]
    fn terrain_scatter_samples_both_uploaded_arrays_in_general() {
        use ash::vk::Handle;
        let views = [1, 2].map(vk::ImageView::from_raw);
        let images = scatter_images(views[0], views[1]);
        assert_eq!(images.map(|i| i.image_view), views);
        assert_eq!(
            images.map(|i| i.image_layout),
            [vk::ImageLayout::GENERAL; 2]
        );
    }
    #[test]
    fn dispatch_selection() {
        // Whole-tile truncation retains all three stages, with the prefix flag.
        let clipped = super::super::candidate_prefix(&[2, 1], 2);
        assert!(clipped.truncated);
        assert_eq!(clipped.dropped, 1);
        assert_eq!(dispatch_groups(0), None);
        for (tiles, expected) in [
            (1, [1, 1]),
            (65, [65, 1]),
            (1024, [1024, 1]),
            (1025, [1024, 2]),
            (super::super::scatter::MAX_TILES, [1024, 64]),
        ] {
            assert_eq!(dispatch_groups(tiles), Some([expected, [1, 1], expected]));
            // Every tile has a group and no dimension exceeds the Vulkan minimum limit.
            assert!(expected[0] * expected[1] >= tiles);
            assert!(expected.iter().all(|&n| n <= 65_535));
        }
    }
    #[test]
    fn lazy_creation_reuse_and_removal() {
        assert_eq!(resource_action(false, false), ResourceAction::None);
        assert_eq!(resource_action(true, false), ResourceAction::Create);
        assert_eq!(resource_action(true, true), ResourceAction::Reuse);
        assert_eq!(resource_action(false, true), ResourceAction::Retire);
    }
    #[test]
    fn retirement_waits_for_slots_and_upload_serial_and_teardown_clears() {
        let resource = Rc::new(());
        let mut retired = RetireQueue::new(2);
        retired.retire(resource.clone(), 7);
        retired.slot_completed(0);
        retired.slot_completed(1);
        retired.upload_completed(6);
        assert_eq!(Rc::strong_count(&resource), 2);
        retired.upload_completed(7);
        assert_eq!(Rc::strong_count(&resource), 1);
        retired.retire(resource.clone(), 8);
        retired.clear();
        assert_eq!(Rc::strong_count(&resource), 1);
    }
}
