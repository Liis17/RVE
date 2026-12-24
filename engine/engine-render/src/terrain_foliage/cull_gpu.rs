//! Per-slot cull resources and command recording.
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
    set: vk::DescriptorSet,
    pub(crate) buffers: Vec<DeviceBuffer>,
    counters: HostBuffer,
}
impl CullBuffers {
    pub(crate) fn new(
        renderer: &Renderer,
        candidates: vk::Buffer,
        ranges: vk::Buffer,
        parts: usize,
        billboards: bool,
    ) -> Result<Self, RenderError> {
        let device = renderer.device()?;
        let sizes = buffer_sizes(parts, billboards);
        let counters = HostBuffer::new(
            renderer.instance()?,
            device,
            renderer.physical_device,
            vk::BufferUsageFlags::TRANSFER_DST,
            &[0; 16],
        )?;
        let buffers = sizes
            .into_iter()
            .enumerate()
            .map(|(index, size)| {
                let mut usage = vk::BufferUsageFlags::STORAGE_BUFFER
                    | vk::BufferUsageFlags::TRANSFER_DST
                    | vk::BufferUsageFlags::TRANSFER_SRC;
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
            set,
            buffers,
            counters,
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

pub(crate) struct CullPass {
    set: vk::DescriptorSet,
    uploads: Vec<(vk::Buffer, Vec<u8>)>,
    counts: vk::Buffer,
    readback: vk::Buffer,
    groups: Option<[u32; 4]>,
    push: PushConstants,
    layout: vk::PipelineLayout,
    pipelines: [vk::Pipeline; 3],
    pub(crate) completed: u32,
}
fn bytes<T: Copy>(values: &[T]) -> Vec<u8> {
    // SAFETY: used only with the fully initialized, padding-free cull ABI records.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)).to_vec() }
}
/// Main remains first; non-casters have no shadow tile ranges or shader work.
pub(crate) fn dispatch_groups(
    tile_count: usize,
    pass_count: usize,
    type_count: usize,
    billboards: bool,
) -> Option<[u32; 4]> {
    (tile_count > 0 && pass_count > 0).then(|| {
        let pairs = (pass_count * type_count * (1 + usize::from(billboards))) as u32;
        [pairs * 64, pairs, 1, pairs * 64]
    })
}
impl CullPipelines {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pass(
        &self,
        buffers: &CullBuffers,
        tiles: &[super::Tile],
        types: &[super::FoliageType],
        parts: &[[u32; 4]],
        passes: &[super::Pass],
        wind: super::Wind,
        eye: [f32; 3],
    ) -> Result<CullPass, RenderError> {
        assert!(passes.len() <= MAX_PASSES);
        let selected = select_pass_tiles(tiles, types, passes);
        let type_count = types
            .iter()
            .map(|ty| usize::from(ty.id) + 1)
            .max()
            .unwrap_or(1);
        let mut params = Vec::new();
        for (index, pass) in passes.iter().enumerate() {
            let planes = Frustum::from_view_projection(pass.view_projection).planes;
            let (position, radius) = pass.light.unwrap_or(([0.; 3], 0.));
            params.push(PassGpu {
                planes: planes.unwrap_or_default(),
                light: [position[0], position[1], position[2], radius],
                flags: [
                    u32::from(pass.shadow),
                    u32::from(pass.light.is_some()),
                    u32::from(planes.is_some()),
                    selected.offsets[index],
                ],
            });
        }
        params.push(PassGpu {
            flags: [0, 0, 0, *selected.offsets.last().unwrap()],
            ..PassGpu::default()
        });
        let mut type_params = [TypeGpu::default(); TYPE_COUNT];
        for ty in types {
            type_params[ty.id as usize] = TypeGpu::new(ty, wind);
        }
        let billboards = super::has_billboards(types);
        let counts = buffers.counters.read_bytes(16)?;
        let completed = u32::from_ne_bytes(counts[..4].try_into().unwrap());
        Ok(CullPass {
            set: buffers.set,
            groups: dispatch_groups(tiles.len(), passes.len(), type_count, billboards),
            uploads: vec![
                (buffers.buffers[0].buffer, bytes(&selected.indices)),
                (buffers.buffers[1].buffer, bytes(&params)),
                (buffers.buffers[2].buffer, bytes(&type_params)),
                (buffers.buffers[6].buffer, bytes(parts)),
            ],
            counts: buffers.buffers[3].buffer,
            readback: buffers.counters.buffer,
            push: PushConstants {
                eye: [eye[0], eye[1], eye[2], 0.],
                counts: [
                    passes.len() as u32,
                    parts.len() as u32,
                    type_count as u32,
                    u32::from(billboards) << 1,
                ],
            },
            layout: self
                .layout
                .ok_or(RenderError::InvalidState("cull pipeline missing"))?,
            pipelines: self
                .pipelines
                .as_slice()
                .try_into()
                .map_err(|_| RenderError::InvalidState("cull pipelines missing"))?,
            completed,
        })
    }
}
pub(crate) fn record(device: &ash::Device, command: vk::CommandBuffer, pass: &CullPass) {
    let Some(groups) = pass.groups else {
        return;
    };
    // SAFETY: outside rendering, live per-slot buffers after fence; aligned updates <= 64 KiB.
    unsafe {
        for (buffer, data) in &pass.uploads {
            for (index, bytes) in data.chunks(65536).enumerate() {
                device.cmd_update_buffer(command, *buffer, (index * 65536) as u64, bytes);
            }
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
                pass.pipelines[[0, 1, 1, 2][index]],
            );
            let mode = pass.push.counts[3] | u32::from(index == 2);
            device.cmd_push_constants(
                command,
                pass.layout,
                vk::ShaderStageFlags::COMPUTE,
                28,
                &mode.to_ne_bytes(),
            );
            if index == 0 || index == 3 {
                device.cmd_dispatch(command, 64, groups / 64, 1);
            } else {
                device.cmd_dispatch(command, groups, 1, 1);
            }
            let last = index == 3;
            let barriers = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .dst_stage_mask(if last {
                    vk::PipelineStageFlags2::COMPUTE_SHADER
                        | vk::PipelineStageFlags2::VERTEX_SHADER
                        | vk::PipelineStageFlags2::DRAW_INDIRECT
                        | vk::PipelineStageFlags2::TRANSFER
                } else {
                    vk::PipelineStageFlags2::COMPUTE_SHADER
                })
                .dst_access_mask(if last {
                    vk::AccessFlags2::SHADER_STORAGE_READ
                        | vk::AccessFlags2::INDIRECT_COMMAND_READ
                        | vk::AccessFlags2::TRANSFER_READ
                } else {
                    vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE
                })];
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().memory_barriers(&barriers),
            );
        }
        let copy = [vk::BufferCopy::default()
            .src_offset((RANGE_COUNT * 16) as u64)
            .size(16)];
        device.cmd_copy_buffer(command, pass.counts, pass.readback, &copy);
        let host = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&host),
        );
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    #[test]
    fn stages_and_shadow_pass_tiles() {
        assert_eq!(dispatch_groups(0, 5, 256, false), None);
        assert_eq!(dispatch_groups(1, 0, 256, true), None);
        assert_eq!(dispatch_groups(1, 5, 2, false), Some([640, 10, 1, 640]));
        assert_eq!(dispatch_groups(1, 5, 2, true), Some([1280, 20, 1, 1280]));
        let mut ty = super::super::FoliageType {
            texture: None,
            mesh_parts: Vec::new(),
            id: 0,
            kind: Some(super::super::FoliageKind::Card),
            density: 1.,
            scale: [1.; 2],
            random_yaw: false,
            align_to_normal: 0.,
            max_distance: 100.,
            fade_distance: 10.,
            casts_shadow: false,
            wind_bend: 0.,
            width: 1.,
            height: 1.,
            alpha_cutoff: 0.5,
            local_bounds: [[0.; 3], [1.; 3]],
            billboard_distance: 0.,
            billboard: None,
            shadow_parts: Vec::new(),
        };
        ty.id = 0;
        let tile = super::super::Tile {
            coord: [0, 0],
            index: 0,
            types: [1, 0, 0, 0],
            bounds: [[0.; 3], [1.; 3]],
            distance_squared: 0.,
        };
        let main = super::super::Pass {
            view_projection: [[f32::NAN; 4]; 4],
            shadow: false,
            light: None,
        };
        let passes = [
            main,
            super::super::Pass {
                shadow: true,
                ..main
            },
        ];
        ty.casts_shadow = false;
        assert_eq!(
            select_pass_tiles(
                std::slice::from_ref(&tile),
                std::slice::from_ref(&ty),
                &passes
            )
            .offsets,
            [0, 1, 1]
        );
        ty.casts_shadow = true;
        assert_eq!(
            select_pass_tiles(&[tile], &[ty], &passes).offsets,
            [0, 1, 2]
        );
    }
}
