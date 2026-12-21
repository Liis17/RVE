//! Cull resources; command recording is added separately.
use super::cull::*;
use crate::*;
#[derive(Default)]
pub(crate) struct CullPipelines {
    set_layout: Option<vk::DescriptorSetLayout>,
    layout: Option<vk::PipelineLayout>,
    pipelines: Vec<vk::Pipeline>,
}
impl CullPipelines {
    pub(crate) fn new(device: &ash::Device, cache: vk::PipelineCache) -> Result<Self, RenderError> {
        let mut result = Self::default();
        if let Err(error) = result.build(device, cache) {
            result.destroy(device);
            return Err(error);
        }
        Ok(result)
    }
    fn build(&mut self, device: &ash::Device, cache: vk::PipelineCache) -> Result<(), RenderError> {
        let bindings: Vec<_> = (0..9)
            .map(|index| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(index)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            })
            .collect();
        // SAFETY: bindings match the shared cull shader ABI.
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
        // SAFETY: the descriptor layout is live and the push range is 32 bytes.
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
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_cull_count.comp.spv")).as_slice(),
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_cull_prefix.comp.spv")).as_slice(),
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_cull_emit.comp.spv")).as_slice(),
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
            .ok_or(RenderError::InvalidState("cull layout missing"))
    }
}

// Owned as a child of ScatterBuffers: same slot/view reuse and retire fence.
// Pool must drop before its buffers and before the borrowed scatter buffers.
pub(crate) struct CullBuffers {
    _pool: OwnedDescriptorPool,
    _set: vk::DescriptorSet,
    _buffers: Vec<DeviceBuffer>,
}
impl CullBuffers {
    pub(crate) fn new(
        renderer: &Renderer,
        candidates: vk::Buffer,
        ranges: vk::Buffer,
        parts: usize,
    ) -> Result<Self, RenderError> {
        let device = renderer.device()?;
        let sizes = buffer_sizes(parts);
        let buffers = sizes
            .into_iter()
            .enumerate()
            .map(|(index, size)| {
                let mut usage =
                    vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST;
                if index == 5 {
                    usage |= vk::BufferUsageFlags::INDIRECT_BUFFER;
                }
                DeviceBuffer::new(
                    renderer.instance()?,
                    device,
                    renderer.physical_device,
                    usage,
                    size,
                )
            })
            .collect::<Result<Vec<_>, RenderError>>()?;
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(9)];
        let pool = OwnedDescriptorPool::new(
            device,
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&pool_sizes),
        )?;
        let layouts = [renderer.cull_pipelines.set_layout()?];
        // SAFETY: the pool has nine storage descriptors and one set.
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool.handle)
                    .set_layouts(&layouts),
            )
        }?[0];
        let borrowed = [
            (candidates, super::scatter::CANDIDATE_BYTES),
            (ranges, super::scatter::RANGE_BYTES),
        ];
        for (binding, (buffer, size)) in borrowed
            .into_iter()
            .chain(buffers.iter().zip(sizes).map(|(b, s)| (b.buffer, s)))
            .enumerate()
        {
            let info = [vk::DescriptorBufferInfo::default()
                .buffer(buffer)
                .range(size as u64)];
            // SAFETY: all ranges fit their buffers; scatter owns the borrowed buffers.
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(binding as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&info)],
                    &[],
                )
            };
        }
        Ok(Self {
            _pool: pool,
            _set: set,
            _buffers: buffers,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::super::gpu::{ResourceAction, resource_action};
    #[test]
    fn cull_follows_scatter_slot_view_lifetime() {
        assert_eq!(resource_action(false, false), ResourceAction::None);
        assert_eq!(resource_action(true, false), ResourceAction::Create);
        assert_eq!(resource_action(true, true), ResourceAction::Reuse);
        assert_eq!(resource_action(false, true), ResourceAction::Retire);
    }
}
