//! Scatter resources only; dispatch is connected separately.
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
    _pool: OwnedDescriptorPool,
    pub(crate) set: vk::DescriptorSet,
    _buffers: Vec<DeviceBuffer>,
    _types: HostBuffer,
}
impl ScatterBuffers {
    pub(crate) fn new(renderer: &Renderer, terrain: &TerrainResource) -> Result<Self, RenderError> {
        let device = renderer.device()?;
        let instance = renderer.instance()?;
        let physical = renderer.physical_device;
        let sizes = [TILE_BYTES, RANGE_BYTES, CANDIDATE_BYTES, 16];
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
        for (binding, view) in [
            (0, terrain.chunk_foliage.view),
            (1, terrain.chunk_heights.view),
        ] {
            let info = [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            // SAFETY: images and pool outlive the set.
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(binding)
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
            (7, buffers[3].buffer, 16),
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
        Ok(Self {
            _pool: pool,
            set,
            _buffers: buffers,
            _types: types,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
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
