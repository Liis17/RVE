//! GPU storage, upload publication and per-frame tables for terrain resources.

use crate::terrain::{
    MAX_TERRAIN_LAYERS, TERRAIN_BORDERED_VERTICES, TERRAIN_CHUNK_CELLS, TERRAIN_PALETTE_SLOTS,
    validate_terrain_desc,
};
use crate::*;
use std::collections::BTreeMap;

const TERRAIN_CHUNK_EXTENT: u32 = 257;
const TERRAIN_CHUNK_TABLE_ENTRY_SIZE: usize = size_of::<terrain::TerrainChunkGpu>();
const TERRAIN_PATCH_ENTRY_SIZE: usize = 32;
const TERRAIN_LAYER_PARAMS_HEADER_SIZE: usize = 16;
type TerrainPatchGroups = [Vec<terrain::TerrainPatch>; 5];
type TerrainPatchRanges = [(u32, u32); 5];

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct TerrainParamsHeader {
    values: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub(crate) struct TerrainPatchGpu {
    pub(crate) range: [i32; 4],
    pub(crate) draw: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct TerrainPushConstants {
    pub(crate) origin_cell_size: [f32; 4],
    pub(crate) height_lod_camera_shadow: [f32; 4],
}

impl TerrainPushConstants {
    pub(crate) fn bytes(&self) -> &[u8] {
        debug_assert_eq!(size_of::<Self>(), 32);
        unsafe { std::slice::from_raw_parts((self as *const Self).cast(), size_of::<Self>()) }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TerrainIndexRange {
    pub(crate) first_index: u32,
    pub(crate) index_count: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct TerrainDrawBatch {
    pub(crate) descriptor_set: vk::DescriptorSet,
    pub(crate) first_index: u32,
    pub(crate) index_count: u32,
    pub(crate) first_instance: u32,
    pub(crate) instance_count: u32,
    pub(crate) push_constants: TerrainPushConstants,
}

pub(crate) struct TerrainViewDraws {
    pub(crate) scene: Vec<TerrainDrawBatch>,
    pub(crate) directional_shadows: Vec<Vec<TerrainDrawBatch>>,
    pub(crate) local_shadows: Vec<Vec<TerrainDrawBatch>>,
    pub(crate) pipeline_layout: vk::PipelineLayout,
    pub(crate) pipelines: TerrainPipelines,
    pub(crate) patch_vertices: vk::Buffer,
    pub(crate) patch_indices: vk::Buffer,
}

pub(crate) struct TerrainFrameSource<'frame, 'data> {
    pub(crate) frame: &'frame Frame<'data>,
    pub(crate) local_shadow_matrices: &'frame [[[f32; 4]; 4]],
    pub(crate) culling_padding: [f32; 2],
}

impl TerrainViewDraws {
    fn new(renderer: &Renderer) -> Result<Self, RenderError> {
        Ok(Self {
            scene: Vec::new(),
            directional_shadows: Vec::new(),
            local_shadows: Vec::new(),
            pipeline_layout: renderer
                .terrains
                .pipeline_layout
                .ok_or(RenderError::InvalidState(
                    "terrain pipeline layout отсутствует",
                ))?,
            pipelines: renderer
                .terrains
                .pipelines
                .ok_or(RenderError::InvalidState("terrain pipelines отсутствуют"))?,
            patch_vertices: renderer
                .terrains
                .patch_vertices
                .as_ref()
                .ok_or(RenderError::InvalidState(
                    "terrain patch vertex buffer отсутствует",
                ))?
                .buffer,
            patch_indices: renderer
                .terrains
                .patch_indices
                .as_ref()
                .ok_or(RenderError::InvalidState(
                    "terrain patch index buffer отсутствует",
                ))?
                .buffer,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TerrainPipelines {
    pub(crate) prepass: vk::Pipeline,
    pub(crate) opaque: vk::Pipeline,
    pub(crate) equal: vk::Pipeline,
    pub(crate) overdraw: vk::Pipeline,
    pub(crate) wireframe: Option<vk::Pipeline>,
    pub(crate) shadow: vk::Pipeline,
    pub(crate) local_shadow: vk::Pipeline,
}

pub(crate) struct TerrainSystem {
    pub(crate) resources: Vec<Option<TerrainResource>>,
    pub(crate) set_layout: Option<vk::DescriptorSetLayout>,
    pub(crate) pipeline_layout: Option<vk::PipelineLayout>,
    pub(crate) pipelines: Option<TerrainPipelines>,
    pub(crate) patch_vertices: Option<HostBuffer>,
    pub(crate) patch_indices: Option<HostBuffer>,
    pub(crate) index_ranges: [TerrainIndexRange; 5],
}

impl TerrainSystem {
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        self.pipelines.take().inspect(|pipelines| {
            for pipeline in [
                pipelines.prepass,
                pipelines.opaque,
                pipelines.equal,
                pipelines.overdraw,
                pipelines.shadow,
                pipelines.local_shadow,
            ] {
                unsafe { device.destroy_pipeline(pipeline, None) };
            }
            if let Some(pipeline) = pipelines.wireframe {
                unsafe { device.destroy_pipeline(pipeline, None) };
            }
        });
        if let Some(layout) = self.pipeline_layout.take() {
            unsafe { device.destroy_pipeline_layout(layout, None) };
        }
        if let Some(layout) = self.set_layout.take() {
            unsafe { device.destroy_descriptor_set_layout(layout, None) };
        }
        self.patch_vertices.take();
        self.patch_indices.take();
    }
}

impl Default for TerrainSystem {
    fn default() -> Self {
        Self {
            resources: Vec::new(),
            set_layout: None,
            pipeline_layout: None,
            pipelines: None,
            patch_vertices: None,
            patch_indices: None,
            index_ranges: [TerrainIndexRange {
                first_index: 0,
                index_count: 0,
            }; 5],
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TerrainLayerInfo {
    tiling: f32,
    roughness: f32,
    variation: TerrainTileVariation,
    height: bool,
    mean_albedo: [f32; 4],
}

pub(crate) struct TerrainChunk {
    heights_q: Vec<i32>,
    palette: [u8; TERRAIN_PALETTE_SLOTS],
    base: i32,
    table: terrain::TerrainChunkGpu,
}

pub(crate) struct TerrainResource {
    // Descriptor sets must be freed before the images, samplers or buffers they reference.
    pub(crate) descriptor_pool: OwnedDescriptorPool,
    pub(crate) descriptor_sets: Vec<vk::DescriptorSet>,
    pub(crate) chunk_heights: DeviceImage,
    pub(crate) chunk_normals: DeviceImage,
    pub(crate) chunk_weights_0: DeviceImage,
    pub(crate) chunk_weights_1: DeviceImage,
    pub(crate) layer_albedo: DeviceImage,
    pub(crate) layer_normals: DeviceImage,
    pub(crate) layer_heights: DeviceImage,
    pub(crate) material_sampler: OwnedTerrainSampler,
    pub(crate) chunk_sampler: OwnedTerrainSampler,
    pub(crate) layer_params: HostBuffer,
    pub(crate) chunk_tables: Vec<HostBuffer>,
    pub(crate) patch_tables: Vec<GrowingBuffer>,
    pub(crate) chunk_capacity: u32,
    pub(crate) cell_size: f32,
    pub(crate) height_step: f32,
    pub(crate) lod_base_distance: f32,
    pub(crate) height_blend_depth: f32,
    pub(crate) triplanar_threshold: f32,
    pub(crate) layers: Vec<TerrainLayerInfo>,
    pub(crate) chunks: BTreeMap<[i32; 2], TerrainChunk>,
    pub(crate) slots: terrain::TerrainSlotPool,
    pub(crate) max_upload_serial: u64,
    pub(crate) last_read_frame_serial: u64,
}

pub(crate) struct OwnedTerrainSampler {
    device: ash::Device,
    pub(crate) handle: vk::Sampler,
}

impl OwnedTerrainSampler {
    fn new(device: &ash::Device, info: &vk::SamplerCreateInfo<'_>) -> Result<Self, RenderError> {
        Ok(Self {
            device: device.clone(),
            handle: unsafe { device.create_sampler(info, None) }?,
        })
    }
}

impl Drop for OwnedTerrainSampler {
    fn drop(&mut self) {
        unsafe { self.device.destroy_sampler(self.handle, None) };
    }
}

impl TerrainResource {
    pub(crate) fn descriptor_set(&self, frame_slot: usize) -> vk::DescriptorSet {
        self.descriptor_sets[frame_slot]
    }

    pub(crate) fn record_table(
        &self,
        coord: [i32; 2],
        chunk: &TerrainChunk,
    ) -> Result<terrain::TerrainChunkGpu, RenderError> {
        let layer = self
            .slots
            .active_slot(coord)
            .ok_or(RenderError::InvalidState("terrain chunk slot отсутствует"))?;
        let mut record = chunk.table;
        record.layer = layer;
        Ok(record)
    }

    fn record_table_at_slot(
        &self,
        coord: [i32; 2],
        chunk: &TerrainChunk,
        layer: u32,
    ) -> Result<terrain::TerrainChunkGpu, RenderError> {
        let mut record = terrain::TerrainChunkGpu {
            layer,
            base: chunk.base,
            palette: chunk.palette.map(u32::from),
            global_vertex_origin: [
                coord[0] * TERRAIN_CHUNK_CELLS as i32,
                coord[1] * TERRAIN_CHUNK_CELLS as i32,
            ],
            ..terrain::TerrainChunkGpu::default()
        };
        for (slot, layer_index) in chunk.palette.iter().copied().enumerate() {
            if layer_index == u8::MAX {
                continue;
            }
            let layer = self.layers[layer_index as usize];
            let origin = terrain::terrain_tile_origin(
                coord,
                chunk.base,
                self.cell_size,
                f64::from(self.height_step),
                layer.tiling,
            )
            .ok_or_else(|| {
                RenderError::InvalidTerrain("terrain tile origin exceeds shader range".to_owned())
            })?;
            let max_height = chunk.heights_q.iter().copied().max().unwrap_or(chunk.base);
            terrain::terrain_tile_coordinate(
                origin,
                [
                    TERRAIN_CHUNK_CELLS as f32 * self.cell_size,
                    (max_height - chunk.base) as f32 * self.height_step,
                    TERRAIN_CHUNK_CELLS as f32 * self.cell_size,
                ],
                layer.tiling,
            )
            .ok_or_else(|| {
                RenderError::InvalidTerrain(
                    "terrain tile coordinate exceeds shader range".to_owned(),
                )
            })?;
            record.tile_cell_origin[slot] = [
                i32::from(origin.cell[0]),
                i32::from(origin.cell[1]),
                i32::from(origin.cell[2]),
                0,
            ];
            record.tile_fraction[slot] = [
                origin.fraction[0],
                origin.fraction[1],
                origin.fraction[2],
                0.0,
            ];
        }
        Ok(record)
    }
}

fn patch_range_index(patch: terrain::TerrainPatch) -> usize {
    match patch.kind {
        terrain::TerrainPatchKind::Full => 0,
        terrain::TerrainPatchKind::Quarter(quadrant) => 1 + quadrant as usize,
    }
}

fn append_terrain_patch_records(
    resource: &TerrainResource,
    patches: &[terrain::TerrainPatch],
    records: &mut Vec<TerrainPatchGpu>,
) -> Result<(TerrainPatchRanges, TerrainPatchGroups), RenderError> {
    let mut grouped: TerrainPatchGroups = std::array::from_fn(|_| Vec::new());
    for patch in patches.iter().copied() {
        grouped[patch_range_index(patch)].push(patch);
    }
    let mut ranges = [(0, 0); 5];
    for (index, group) in grouped.iter().enumerate() {
        let first = u32::try_from(records.len()).map_err(|_| {
            RenderError::InvalidConfig("terrain patch table exceeds u32 instance indexing")
        })?;
        for patch in group {
            let chunk_slot = resource
                .slots
                .active_slot(patch.coord)
                .ok_or(RenderError::InvalidState("terrain chunk slot отсутствует"))?;
            let (level, offset_x, offset_z) = match patch.kind {
                terrain::TerrainPatchKind::Full => (i32::from(patch.level), 0, 0),
                terrain::TerrainPatchKind::Quarter(quadrant) => (
                    i32::from(patch.level) | 256,
                    i32::from(quadrant & 1) * 8,
                    i32::from(quadrant >> 1) * 8,
                ),
            };
            records.push(TerrainPatchGpu {
                range: [patch.x0, patch.z0, patch.side as i32, level],
                draw: [
                    chunk_slot,
                    patch.edge_modes,
                    offset_x as u32,
                    offset_z as u32,
                ],
            });
        }
        ranges[index] = (
            first,
            u32::try_from(group.len())
                .map_err(|_| RenderError::InvalidConfig("terrain patch draw count exceeds u32"))?,
        );
    }
    Ok((ranges, grouped))
}

fn append_visible_terrain_batches(
    draws: &mut Vec<TerrainDrawBatch>,
    descriptor_set: vk::DescriptorSet,
    index_ranges: &[TerrainIndexRange; 5],
    table_ranges: &[(u32, u32); 5],
    grouped_patches: &[Vec<terrain::TerrainPatch>; 5],
    visible_patches: &[terrain::TerrainPatch],
    push_constants: TerrainPushConstants,
) {
    let visible = visible_patches
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    for group_index in 0..grouped_patches.len() {
        let group = &grouped_patches[group_index];
        let mut run_start = None;
        for index in 0..=group.len() {
            let is_visible = group
                .get(index)
                .is_some_and(|patch| visible.contains(patch));
            match (run_start, is_visible) {
                (None, true) => run_start = Some(index),
                (Some(start), false) => {
                    let count = index - start;
                    draws.push(TerrainDrawBatch {
                        descriptor_set,
                        first_index: index_ranges[group_index].first_index,
                        index_count: index_ranges[group_index].index_count,
                        first_instance: table_ranges[group_index].0 + start as u32,
                        instance_count: count as u32,
                        push_constants,
                    });
                    run_start = None;
                }
                _ => {}
            }
        }
    }
}

fn terrain_push_constants(
    origin: [f32; 3],
    resource: &TerrainResource,
    height_above_terrain: f32,
    shadow_index: usize,
) -> TerrainPushConstants {
    TerrainPushConstants {
        origin_cell_size: [origin[0], origin[1], origin[2], resource.cell_size],
        height_lod_camera_shadow: [
            resource.height_step,
            resource.lod_base_distance,
            height_above_terrain,
            shadow_index as f32,
        ],
    }
}

fn write_terrain_patch_table_descriptor(
    device: &ash::Device,
    set: vk::DescriptorSet,
    buffer: &HostBuffer,
) {
    let buffer_info = [vk::DescriptorBufferInfo::default()
        .buffer(buffer.buffer)
        .offset(0)
        .range(buffer.size as u64)];
    let writes = [vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(11)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .buffer_info(&buffer_info)];
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}

impl Renderer {
    pub(crate) fn prepare_terrain_views(
        &mut self,
        sources: &[TerrainFrameSource<'_, '_>],
        frame_slot: usize,
    ) -> Result<Vec<TerrainViewDraws>, RenderError> {
        let mut patch_records = vec![Vec::<TerrainPatchGpu>::new(); self.terrains.resources.len()];
        let mut used_resources = vec![false; self.terrains.resources.len()];
        let index_ranges = self.terrains.index_ranges;
        let mut output = Vec::with_capacity(sources.len());
        for source in sources {
            let mut view_draws = TerrainViewDraws::new(self)?;
            for terrain_frame in source.frame.terrains {
                let resource = self.terrain_resource(terrain_frame.id)?;
                used_resources[terrain_frame.id.0] = true;
                view_draws
                    .directional_shadows
                    .resize_with(source.frame.shadow_cascades.len(), Vec::new);
                view_draws
                    .local_shadows
                    .resize_with(source.local_shadow_matrices.len(), Vec::new);
                if resource.chunks.is_empty() {
                    continue;
                }

                let height_chunks = resource
                    .chunks
                    .iter()
                    .map(|(coord, chunk)| (*coord, chunk.heights_q.as_slice()))
                    .collect::<Vec<_>>();
                let height_above_terrain = terrain::terrain_height_under_camera_from_heights(
                    &height_chunks,
                    source.frame.camera.position,
                    terrain_frame.origin,
                    resource.cell_size,
                    resource.height_step,
                )
                .map_or(0.0, |height| {
                    (source.frame.camera.position[1] - height).max(0.0)
                });
                let terrain_view = terrain::TerrainView {
                    camera: source.frame.camera.position,
                    origin: terrain_frame.origin,
                    cell_size: resource.cell_size,
                    lod_base_distance: resource.lod_base_distance,
                    height_step: resource.height_step,
                    height_above_terrain,
                };
                let selected =
                    terrain::prepare_terrain_patches_from_heights(&height_chunks, terrain_view);
                if selected.is_empty() {
                    continue;
                }
                let record_table = &mut patch_records[terrain_frame.id.0];
                let (table_ranges, grouped) =
                    append_terrain_patch_records(resource, &selected, record_table)?;
                let descriptor_set = resource.descriptor_set(frame_slot);
                let view_projection =
                    multiply_4x4(source.frame.camera.projection, source.frame.camera.view);
                let visible = terrain::cull_terrain_patches_from_heights(
                    &height_chunks,
                    &selected,
                    terrain_view,
                    Frustum::from_view_projection_with_padding(
                        view_projection,
                        source.culling_padding,
                    ),
                );
                append_visible_terrain_batches(
                    &mut view_draws.scene,
                    descriptor_set,
                    &index_ranges,
                    &table_ranges,
                    &grouped,
                    &visible,
                    terrain_push_constants(terrain_frame.origin, resource, height_above_terrain, 0),
                );

                if terrain_frame.casts_shadow {
                    for (cascade, matrix) in source.frame.shadow_cascades.iter().enumerate() {
                        let visible = terrain::cull_terrain_patches_from_heights(
                            &height_chunks,
                            &selected,
                            terrain_view,
                            Frustum::from_view_projection(*matrix),
                        );
                        append_visible_terrain_batches(
                            &mut view_draws.directional_shadows[cascade],
                            descriptor_set,
                            &index_ranges,
                            &table_ranges,
                            &grouped,
                            &visible,
                            terrain_push_constants(
                                terrain_frame.origin,
                                resource,
                                height_above_terrain,
                                cascade,
                            ),
                        );
                    }
                    for (layer, matrix) in source.local_shadow_matrices.iter().enumerate() {
                        let visible = terrain::cull_terrain_patches_from_heights(
                            &height_chunks,
                            &selected,
                            terrain_view,
                            Frustum::from_view_projection(*matrix),
                        );
                        append_visible_terrain_batches(
                            &mut view_draws.local_shadows[layer],
                            descriptor_set,
                            &index_ranges,
                            &table_ranges,
                            &grouped,
                            &visible,
                            terrain_push_constants(
                                terrain_frame.origin,
                                resource,
                                height_above_terrain,
                                layer,
                            ),
                        );
                    }
                }
            }
            output.push(view_draws);
        }

        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        let physical_device = self.physical_device;
        let max_storage_buffer_range = unsafe {
            instance
                .get_physical_device_properties(self.physical_device)
                .limits
                .max_storage_buffer_range as usize
        };
        for (resource_index, used) in used_resources.into_iter().enumerate() {
            if !used {
                continue;
            }
            let resource = self.terrain_resource_mut(TerrainId(resource_index))?;
            let mut chunk_table =
                vec![0; resource.chunk_capacity as usize * TERRAIN_CHUNK_TABLE_ENTRY_SIZE];
            for (coord, chunk) in &resource.chunks {
                let record = resource.record_table(*coord, chunk)?;
                let offset = record.layer as usize * TERRAIN_CHUNK_TABLE_ENTRY_SIZE;
                chunk_table[offset..offset + TERRAIN_CHUNK_TABLE_ENTRY_SIZE]
                    .copy_from_slice(bytemuck_bytes(std::slice::from_ref(&record)));
            }
            resource.chunk_tables[frame_slot].write(&chunk_table)?;

            let records = &patch_records[resource_index];
            if records.is_empty() {
                continue;
            }
            let bytes = bytemuck_bytes(records);
            let capacity =
                bytes
                    .len()
                    .checked_next_power_of_two()
                    .ok_or(RenderError::InvalidConfig(
                        "terrain patch table size exceeds addressable range",
                    ))?;
            if capacity > max_storage_buffer_range {
                return Err(RenderError::InvalidConfig(
                    "terrain patch table exceeds maxStorageBufferRange",
                ));
            }
            let previous = resource.patch_tables[frame_slot].write_keep_old(
                &instance,
                &device,
                physical_device,
                vk::BufferUsageFlags::STORAGE_BUFFER,
                bytes,
            )?;
            if let Some(previous) = previous {
                let buffer = resource.patch_tables[frame_slot].buffer.as_ref().ok_or(
                    RenderError::InvalidState("terrain patch table buffer отсутствует"),
                )?;
                write_terrain_patch_table_descriptor(
                    &device,
                    resource.descriptor_set(frame_slot),
                    buffer,
                );
                drop(previous);
            }
        }
        Ok(output)
    }

    pub(crate) fn create_terrain_set_layout(&mut self) -> Result<(), RenderError> {
        let bindings = [
            terrain_image_binding(0),
            terrain_image_binding(1),
            terrain_image_binding(2),
            terrain_image_binding(3),
            terrain_image_binding(4),
            terrain_image_binding(5),
            terrain_image_binding(6),
            terrain_sampler_binding(7),
            terrain_sampler_binding(8),
            vk::DescriptorSetLayoutBinding::default()
                .binding(9)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            terrain_storage_binding(
                10,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            ),
            terrain_storage_binding(11, vk::ShaderStageFlags::VERTEX),
        ];
        let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        self.terrains.set_layout =
            Some(unsafe { self.device()?.create_descriptor_set_layout(&info, None) }?);
        Ok(())
    }

    pub(crate) fn create_terrain_patch_buffers(&mut self) -> Result<(), RenderError> {
        let (vertices, indices, ranges) = terrain_patch_mesh();
        self.terrains.patch_vertices = Some(HostBuffer::new(
            self.instance()?,
            self.device()?,
            self.physical_device,
            vk::BufferUsageFlags::VERTEX_BUFFER,
            bytemuck_bytes(&vertices),
        )?);
        self.terrains.patch_indices = Some(HostBuffer::new(
            self.instance()?,
            self.device()?,
            self.physical_device,
            vk::BufferUsageFlags::INDEX_BUFFER,
            bytemuck_bytes(&indices),
        )?);
        self.terrains.index_ranges = ranges;
        Ok(())
    }

    pub fn create_terrain(&mut self, desc: &TerrainDesc<'_>) -> Result<TerrainId, RenderError> {
        validate_terrain_desc(desc)?;
        let layer_size = desc.layers[0].size;
        if layer_size[0] > self.max_texture_size || layer_size[1] > self.max_texture_size {
            return Err(RenderError::Unsupported(
                "terrain layer size exceeds maxImageDimension2D".to_owned(),
            ));
        }
        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        validate_terrain_device_support(&instance, self.physical_device, desc)?;

        let chunk_usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        let chunk_range = color_mip_subresource_range(0, 1);
        let extent = vk::Extent2D {
            width: TERRAIN_CHUNK_EXTENT,
            height: TERRAIN_CHUNK_EXTENT,
        };
        let chunk_heights = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            extent,
            vk::Format::R16_UINT,
            chunk_usage,
            chunk_range,
            desc.chunk_capacity,
        )?;
        let chunk_normals = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            extent,
            vk::Format::R8G8_SNORM,
            chunk_usage,
            chunk_range,
            desc.chunk_capacity,
        )?;
        let chunk_weights_0 = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            extent,
            vk::Format::R8G8B8A8_UNORM,
            chunk_usage,
            chunk_range,
            desc.chunk_capacity,
        )?;
        let chunk_weights_1 = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            extent,
            vk::Format::R8G8B8A8_UNORM,
            chunk_usage,
            chunk_range,
            desc.chunk_capacity,
        )?;
        self.clear_terrain_chunk_images(
            [
                chunk_heights.image,
                chunk_normals.image,
                chunk_weights_0.image,
                chunk_weights_1.image,
            ],
            desc.chunk_capacity,
        )?;

        let layer_extent = vk::Extent2D {
            width: layer_size[0],
            height: layer_size[1],
        };
        let layer_count = desc.layers.len() as u32;
        let mip_levels = mip_level_count(layer_size[0], layer_size[1]);
        let layer_usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        let layer_range = color_mip_subresource_range(0, mip_levels);
        let mut layer_albedo = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            layer_extent,
            vk::Format::R8G8B8A8_SRGB,
            layer_usage,
            layer_range,
            layer_count,
        )?;
        let mut layer_normals = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            layer_extent,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            layer_range,
            layer_count,
        )?;
        let mut layer_heights = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            layer_extent,
            vk::Format::R8_UNORM,
            layer_usage,
            layer_range,
            layer_count,
        )?;
        let mut layer_infos = Vec::with_capacity(desc.layers.len());
        for (index, layer) in desc.layers.iter().enumerate() {
            let fallback_normal;
            let normal = if let Some(normal) = layer.normal {
                normal
            } else {
                fallback_normal =
                    [128, 128, 255, 255].repeat(layer_size[0] as usize * layer_size[1] as usize);
                &fallback_normal
            };
            let fallback_height;
            let height = if let Some(height) = layer.height {
                height
            } else {
                fallback_height = vec![128; layer_size[0] as usize * layer_size[1] as usize];
                &fallback_height
            };
            let normal_chain = NormalMipChain::build(layer_size[0], layer_size[1], normal)?;
            self.upload_terrain_layer(
                &mut layer_albedo,
                index as u32,
                layer_size,
                layer.albedo,
                TerrainArrayRole::Color,
            )?;
            self.upload_terrain_layer(
                &mut layer_normals,
                index as u32,
                layer_size,
                normal_chain.data(),
                TerrainArrayRole::MipChain,
            )?;
            self.upload_terrain_layer(
                &mut layer_heights,
                index as u32,
                layer_size,
                height,
                TerrainArrayRole::Height,
            )?;
            layer_infos.push(TerrainLayerInfo {
                tiling: layer.tiling,
                roughness: layer.roughness,
                variation: layer.variation,
                height: layer.height.is_some(),
                mean_albedo: terrain::average_srgb_rgba8(layer.albedo)?,
            });
        }

        let header = TerrainParamsHeader {
            values: [
                desc.height_blend_depth,
                desc.triplanar_threshold,
                layer_count as f32,
                0.0,
            ],
        };
        let mut params = Vec::with_capacity(
            TERRAIN_LAYER_PARAMS_HEADER_SIZE
                + MAX_TERRAIN_LAYERS * size_of::<terrain::TerrainLayerGpu>(),
        );
        append_pod(&mut params, &header);
        for layer in &layer_infos {
            append_pod(
                &mut params,
                &terrain::TerrainLayerGpu {
                    tiling: layer.tiling,
                    roughness: layer.roughness,
                    variation: terrain_variation_code(layer.variation),
                    padding: u32::from(layer.height),
                    mean_albedo: layer.mean_albedo,
                },
            );
        }
        for _ in desc.layers.len()..MAX_TERRAIN_LAYERS {
            append_pod(&mut params, &terrain::TerrainLayerGpu::default());
        }
        let layer_params = HostBuffer::new(
            &instance,
            &device,
            self.physical_device,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            &params,
        )?;
        let material_sampler = OwnedTerrainSampler::new(
            &device,
            &material_sampler_info(self.texture_sampler_anisotropy),
        )?;
        let chunk_sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .max_lod(0.0);
        let chunk_sampler = OwnedTerrainSampler::new(&device, &chunk_sampler_info)?;

        let mut chunk_tables = Vec::with_capacity(FRAMES_IN_FLIGHT);
        let mut patch_tables = Vec::with_capacity(FRAMES_IN_FLIGHT);
        for _ in 0..FRAMES_IN_FLIGHT {
            chunk_tables.push(HostBuffer::new(
                &instance,
                &device,
                self.physical_device,
                vk::BufferUsageFlags::STORAGE_BUFFER,
                &vec![0; desc.chunk_capacity as usize * TERRAIN_CHUNK_TABLE_ENTRY_SIZE],
            )?);
            patch_tables.push(GrowingBuffer::default());
            patch_tables.last_mut().expect("just pushed").write(
                &instance,
                &device,
                self.physical_device,
                vk::BufferUsageFlags::STORAGE_BUFFER,
                &[0; TERRAIN_PATCH_ENTRY_SIZE],
            )?;
        }
        let set_layout = self.terrains.set_layout.ok_or(RenderError::InvalidState(
            "terrain descriptor layout отсутствует",
        ))?;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(7 * FRAMES_IN_FLIGHT as u32),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(2 * FRAMES_IN_FLIGHT as u32),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(FRAMES_IN_FLIGHT as u32),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(2 * FRAMES_IN_FLIGHT as u32),
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(FRAMES_IN_FLIGHT as u32)
            .pool_sizes(&pool_sizes);
        let descriptor_pool = OwnedDescriptorPool::new(&device, &pool_info)?;
        let layouts = [set_layout; FRAMES_IN_FLIGHT];
        let allocate = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool.handle)
            .set_layouts(&layouts);
        let descriptor_sets = unsafe { device.allocate_descriptor_sets(&allocate) }?;
        let images = [
            (&chunk_heights, vk::ImageLayout::GENERAL),
            (&chunk_normals, vk::ImageLayout::GENERAL),
            (&chunk_weights_0, vk::ImageLayout::GENERAL),
            (&chunk_weights_1, vk::ImageLayout::GENERAL),
            (&layer_albedo, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
            (&layer_normals, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
            (&layer_heights, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
        ];
        for (frame_slot, set) in descriptor_sets.iter().copied().enumerate() {
            self.write_terrain_set(
                set,
                &images,
                material_sampler.handle,
                chunk_sampler.handle,
                &layer_params,
                &chunk_tables[frame_slot],
                patch_tables[frame_slot]
                    .buffer
                    .as_ref()
                    .expect("patch table initialized"),
            )?;
        }
        let resource = TerrainResource {
            descriptor_pool,
            descriptor_sets,
            chunk_heights,
            chunk_normals,
            chunk_weights_0,
            chunk_weights_1,
            layer_albedo,
            layer_normals,
            layer_heights,
            material_sampler,
            chunk_sampler,
            layer_params,
            chunk_tables,
            patch_tables,
            chunk_capacity: desc.chunk_capacity,
            cell_size: desc.cell_size,
            height_step: desc.height_step as f32,
            lod_base_distance: desc.lod_base_distance,
            height_blend_depth: desc.height_blend_depth,
            triplanar_threshold: desc.triplanar_threshold,
            layers: layer_infos,
            chunks: BTreeMap::new(),
            slots: terrain::TerrainSlotPool::new(desc.chunk_capacity),
            max_upload_serial: 0,
            last_read_frame_serial: 0,
        };
        self.terrains.resources.push(Some(resource));
        Ok(TerrainId(self.terrains.resources.len() - 1))
    }

    pub fn destroy_terrain(&mut self, id: TerrainId) -> Result<(), RenderError> {
        let serial = self
            .terrains
            .resources
            .get(id.0)
            .and_then(Option::as_ref)
            .ok_or(RenderError::InvalidTerrain(
                "TerrainId does not belong to renderer".to_owned(),
            ))?
            .max_upload_serial;
        let terrain = self.terrains.resources[id.0]
            .take()
            .expect("validated terrain");
        self.retired
            .retire(RetiredResource::Terrain(Box::new(terrain)), serial);
        Ok(())
    }

    pub fn set_terrain_chunks(
        &mut self,
        id: TerrainId,
        chunks: &[([i32; 2], TerrainChunkData<'_>)],
    ) -> Result<(), RenderError> {
        let terrain = self.terrain_resource(id)?;
        validate_terrain_chunk_inputs(terrain, chunks)?;
        self.upload_terrain_chunk_group(id, chunks, &[])
    }

    pub fn remove_terrain_chunks(
        &mut self,
        id: TerrainId,
        coordinates: &[[i32; 2]],
        replacements: &[([i32; 2], TerrainChunkData<'_>)],
    ) -> Result<(), RenderError> {
        let terrain = self.terrain_resource(id)?;
        validate_terrain_chunk_inputs(terrain, replacements)?;
        self.upload_terrain_chunk_group(id, replacements, coordinates)
    }

    fn upload_terrain_chunk_group(
        &mut self,
        id: TerrainId,
        chunks: &[([i32; 2], TerrainChunkData<'_>)],
        removals: &[[i32; 2]],
    ) -> Result<(), RenderError> {
        let coordinates = chunks.iter().map(|(coord, _)| *coord).collect::<Vec<_>>();
        terrain::validate_unique_coordinates(&coordinates)?;
        terrain::validate_unique_coordinates(removals)?;
        {
            let terrain = self.terrain_resource(id)?;
            if removals
                .iter()
                .any(|coord| !terrain.chunks.contains_key(coord))
            {
                return Err(RenderError::InvalidTerrain(
                    "remove group references a missing chunk".to_owned(),
                ));
            }
        }
        {
            let completed_frame = self.completed_frame_generation;
            let completed_upload = self.completed_upload_serial;
            let terrain = self.terrain_resource_mut(id)?;
            terrain.slots.reclaim(completed_frame, completed_upload);
            if terrain.slots.free_count() < coordinates.len() {
                return Err(RenderError::InvalidTerrain(
                    "terrain chunk capacity exhausted".to_owned(),
                ));
            }
        }
        let layout = terrain::terrain_staging_layout();
        let packed_bytes = layout
            .chunk_stride
            .checked_mul(chunks.len())
            .ok_or_else(|| {
                RenderError::InvalidTerrain("terrain group staging size overflows".to_owned())
            })?;
        if chunks.is_empty() {
            return self.publish_terrain_removals(id, removals);
        }
        let capacity =
            upload_batch_capacity(packed_bytes, self.upload_alignment).ok_or_else(|| {
                RenderError::InvalidTerrain("terrain group staging size overflows".to_owned())
            })?;
        let must_flush = self.pending_upload.as_ref().is_some_and(|batch| {
            upload_flush_required(
                batch.oversized,
                batch.cursor,
                batch.capacity,
                packed_bytes,
                self.upload_alignment,
            )
        });
        if must_flush {
            self.flush_uploads()?;
        }
        if self.pending_upload.is_none() {
            self.poll_uploads()?;
            let serial = self.next_upload_serial;
            let next = serial
                .checked_add(1)
                .ok_or(RenderError::InvalidState("upload serial исчерпан"))?;
            self.pending_upload = Some(UploadBatch::new(
                self.instance()?,
                self.device()?,
                self.physical_device,
                self.upload_queues(),
                capacity,
                capacity > DEFAULT_UPLOAD_BATCH_CAPACITY,
                serial,
            )?);
            self.next_upload_serial = next;
        }
        let (base_offset, end, serial) = {
            let batch = self
                .pending_upload
                .as_ref()
                .ok_or(RenderError::InvalidState("upload batch отсутствует"))?;
            let (base_offset, end) = upload_data_layout(
                batch.cursor,
                packed_bytes,
                self.upload_alignment,
            )
            .ok_or_else(|| {
                RenderError::InvalidTerrain("terrain group staging size overflows".to_owned())
            })?;
            (base_offset, end, batch.serial)
        };
        let mut packed = Vec::new();
        packed.try_reserve_exact(packed_bytes).map_err(|_| {
            RenderError::InvalidTerrain("terrain staging allocation failed".to_owned())
        })?;
        packed.resize(packed_bytes, 0);
        let mut records = Vec::with_capacity(chunks.len());
        let (cell_size, height_step) = {
            let terrain = self.terrain_resource(id)?;
            (terrain.cell_size, terrain.height_step)
        };
        for (index, (coord, chunk)) in chunks.iter().enumerate() {
            let base = terrain::chunk_base(chunk.heights_q).ok_or_else(|| {
                RenderError::InvalidTerrain("terrain chunk has no heights".to_owned())
            })?;
            let normals =
                terrain::terrain_normals(chunk.heights_q, cell_size, f64::from(height_step))?;
            pack_terrain_chunk(
                &mut packed[index * layout.chunk_stride..(index + 1) * layout.chunk_stride],
                layout,
                chunk,
                base,
                &normals,
            );
            records.push((
                *coord,
                TerrainChunk {
                    heights_q: chunk.heights_q.to_vec(),
                    palette: chunk.palette,
                    base,
                    table: terrain::TerrainChunkGpu::default(),
                },
            ));
        }
        let terrain = self.terrain_resource(id)?;
        // Validate all shader tile-coordinate conversions before writing or recording any GPU command.
        for (coord, chunk) in &mut records {
            chunk.table = terrain.record_table_at_slot(*coord, chunk, 0)?;
        }
        self.pending_upload
            .as_ref()
            .ok_or(RenderError::InvalidState("upload batch отсутствует"))?
            .staging
            .write_at(base_offset, &packed)?;
        let (terrains, pending_upload) = (&mut self.terrains, &mut self.pending_upload);
        let resource = terrains
            .resources
            .get_mut(id.0)
            .and_then(Option::as_mut)
            .ok_or_else(|| {
                RenderError::InvalidTerrain("TerrainId does not belong to renderer".to_owned())
            })?;
        let batch = pending_upload
            .as_mut()
            .ok_or(RenderError::InvalidState("upload batch отсутствует"))?;
        let images = [
            resource.chunk_heights.image,
            resource.chunk_normals.image,
            resource.chunk_weights_0.image,
            resource.chunk_weights_1.image,
        ];
        resource.slots.set_remove_group(
            removals,
            &coordinates,
            resource.last_read_frame_serial,
            serial,
            |slots| {
                batch.record_terrain_chunk_copies(images, slots, layout, base_offset);
                Ok(())
            },
        )?;
        batch.cursor = end;
        resource.max_upload_serial = resource.max_upload_serial.max(serial);
        for coord in removals {
            resource.chunks.remove(coord);
        }
        for (coord, chunk) in records {
            resource.chunks.insert(coord, chunk);
        }
        Ok(())
    }

    fn publish_terrain_removals(
        &mut self,
        id: TerrainId,
        removals: &[[i32; 2]],
    ) -> Result<(), RenderError> {
        let terrain = self.terrain_resource_mut(id)?;
        terrain
            .slots
            .remove_group(removals, terrain.last_read_frame_serial)?;
        for coord in removals {
            terrain.chunks.remove(coord);
        }
        Ok(())
    }

    pub(crate) fn terrain_resource(&self, id: TerrainId) -> Result<&TerrainResource, RenderError> {
        self.terrains
            .resources
            .get(id.0)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                RenderError::InvalidTerrain("TerrainId does not belong to renderer".to_owned())
            })
    }

    pub(crate) fn terrain_resource_mut(
        &mut self,
        id: TerrainId,
    ) -> Result<&mut TerrainResource, RenderError> {
        self.terrains
            .resources
            .get_mut(id.0)
            .and_then(Option::as_mut)
            .ok_or_else(|| {
                RenderError::InvalidTerrain("TerrainId does not belong to renderer".to_owned())
            })
    }

    fn clear_terrain_chunk_images(
        &self,
        images: [vk::Image; 4],
        layers: u32,
    ) -> Result<(), RenderError> {
        let device = self.device()?;
        self.submit_once(|command_buffer| {
            let barriers = images.map(|image| {
                texture_image_barrier(
                    image,
                    color_mip_subresource_range(0, 1).layer_count(layers),
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::GENERAL,
                    vk::PipelineStageFlags2::NONE,
                    vk::AccessFlags2::NONE,
                    vk::PipelineStageFlags2::CLEAR,
                    vk::AccessFlags2::TRANSFER_WRITE,
                )
            });
            let dependency = vk::DependencyInfo::default().image_memory_barriers(&barriers);
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
            let zero = vk::ClearColorValue {
                uint32: [0, 0, 0, 0],
            };
            let range = color_mip_subresource_range(0, 1).layer_count(layers);
            for image in images {
                unsafe {
                    device.cmd_clear_color_image(
                        command_buffer,
                        image,
                        vk::ImageLayout::GENERAL,
                        &zero,
                        &[range],
                    )
                };
            }
        })
    }

    fn upload_terrain_layer(
        &self,
        image: &mut DeviceImage,
        layer: u32,
        size: [u32; 2],
        data: &[u8],
        role: TerrainArrayRole,
    ) -> Result<(), RenderError> {
        let device = self.device()?;
        let staging = HostBuffer::new(
            self.instance()?,
            device,
            self.physical_device,
            vk::BufferUsageFlags::TRANSFER_SRC,
            data,
        )?;
        let mip_levels = mip_level_count(size[0], size[1]);
        self.submit_once(|command_buffer| {
            let range = color_mip_subresource_range(0, mip_levels)
                .base_array_layer(layer)
                .layer_count(1);
            pipeline_barrier(
                device,
                command_buffer,
                texture_image_barrier(
                    image.image,
                    range,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::PipelineStageFlags2::NONE,
                    vk::AccessFlags2::NONE,
                    vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
                    vk::AccessFlags2::TRANSFER_WRITE,
                ),
            );
            let regions = match role {
                TerrainArrayRole::MipChain => mip_chain_layout(size[0], size[1], mip_levels)
                    .into_iter()
                    .map(|(level, offset, extent)| {
                        vk::BufferImageCopy::default()
                            .buffer_offset(offset as u64)
                            .image_subresource(
                                color_subresource_layers()
                                    .mip_level(level)
                                    .base_array_layer(layer),
                            )
                            .image_extent(vk::Extent3D {
                                width: extent.width,
                                height: extent.height,
                                depth: 1,
                            })
                    })
                    .collect::<Vec<_>>(),
                TerrainArrayRole::Color | TerrainArrayRole::Height => vec![
                    vk::BufferImageCopy::default()
                        .image_subresource(color_subresource_layers().base_array_layer(layer))
                        .image_extent(vk::Extent3D {
                            width: size[0],
                            height: size[1],
                            depth: 1,
                        }),
                ],
            };
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command_buffer,
                    staging.buffer,
                    image.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &regions,
                )
            };
            if matches!(role, TerrainArrayRole::Color | TerrainArrayRole::Height) {
                let mut source_extent = vk::Extent2D {
                    width: size[0],
                    height: size[1],
                };
                for mip in 1..mip_levels {
                    let source_range = color_mip_subresource_range(mip - 1, 1)
                        .base_array_layer(layer)
                        .layer_count(1);
                    pipeline_barrier(
                        device,
                        command_buffer,
                        texture_mip_source_barrier(image.image, source_range),
                    );
                    let dest = mip_extent(size[0], size[1], mip);
                    let region = [terrain_mip_blit_region(mip - 1, source_extent, dest, layer)];
                    unsafe {
                        device.cmd_blit_image(
                            command_buffer,
                            image.image,
                            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                            image.image,
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            &region,
                            vk::Filter::LINEAR,
                        )
                    };
                    pipeline_barrier(
                        device,
                        command_buffer,
                        texture_mip_shader_barrier(image.image, source_range),
                    );
                    source_extent = dest;
                }
                pipeline_barrier(
                    device,
                    command_buffer,
                    texture_image_barrier(
                        image.image,
                        color_mip_subresource_range(mip_levels - 1, 1)
                            .base_array_layer(layer)
                            .layer_count(1),
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        vk::PipelineStageFlags2::BLIT | vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_WRITE,
                        vk::PipelineStageFlags2::FRAGMENT_SHADER,
                        vk::AccessFlags2::SHADER_SAMPLED_READ,
                    ),
                );
            } else {
                pipeline_barrier(
                    device,
                    command_buffer,
                    texture_image_barrier(
                        image.image,
                        range,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_WRITE,
                        vk::PipelineStageFlags2::FRAGMENT_SHADER,
                        vk::AccessFlags2::SHADER_SAMPLED_READ,
                    ),
                );
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn write_terrain_set(
        &self,
        set: vk::DescriptorSet,
        images: &[(&DeviceImage, vk::ImageLayout); 7],
        material_sampler: vk::Sampler,
        chunk_sampler: vk::Sampler,
        params: &HostBuffer,
        chunk_table: &HostBuffer,
        patch_table: &HostBuffer,
    ) -> Result<(), RenderError> {
        let device = self.device()?;
        let image_infos = images.map(|(image, layout)| {
            vk::DescriptorImageInfo::default()
                .image_view(image.view)
                .image_layout(layout)
        });
        let material_sampler_info = [vk::DescriptorImageInfo::default().sampler(material_sampler)];
        let chunk_sampler_info = [vk::DescriptorImageInfo::default().sampler(chunk_sampler)];
        let params_info = [vk::DescriptorBufferInfo::default()
            .buffer(params.buffer)
            .offset(0)
            .range(params.size as u64)];
        let chunk_info = [vk::DescriptorBufferInfo::default()
            .buffer(chunk_table.buffer)
            .offset(0)
            .range(chunk_table.size as u64)];
        let patch_info = [vk::DescriptorBufferInfo::default()
            .buffer(patch_table.buffer)
            .offset(0)
            .range(patch_table.size as u64)];
        let image_writes = (0..7)
            .map(|binding| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&image_infos[binding as usize..binding as usize + 1])
            })
            .collect::<Vec<_>>();
        let extra_writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(7)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&material_sampler_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(8)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&chunk_sampler_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(9)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&params_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(10)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&chunk_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(11)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&patch_info),
        ];
        let mut all = image_writes;
        all.extend(extra_writes);
        unsafe { device.update_descriptor_sets(&all, &[]) };
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum TerrainArrayRole {
    Color,
    MipChain,
    Height,
}

fn terrain_image_binding(binding: u32) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
        .descriptor_count(1)
        .stage_flags(
            vk::ShaderStageFlags::FRAGMENT
                | if binding < 4 {
                    vk::ShaderStageFlags::VERTEX
                } else {
                    vk::ShaderStageFlags::empty()
                },
        )
}

fn terrain_sampler_binding(binding: u32) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::SAMPLER)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::FRAGMENT)
}

fn terrain_storage_binding(
    binding: u32,
    stages: vk::ShaderStageFlags,
) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .stage_flags(stages)
}

fn validate_terrain_chunk_inputs(
    terrain: &TerrainResource,
    chunks: &[([i32; 2], TerrainChunkData<'_>)],
) -> Result<(), RenderError> {
    terrain::validate_chunk_group_parts(terrain.layers.len(), terrain.height_step, chunks)?;
    let mut coordinates = Vec::with_capacity(chunks.len());
    for (coord, _) in chunks {
        coordinates.push(*coord);
    }
    terrain::validate_unique_coordinates(&coordinates)
}

fn validate_terrain_device_support(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    desc: &TerrainDesc<'_>,
) -> Result<(), RenderError> {
    let requirements = [
        (
            vk::Format::R16_UINT,
            vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST,
        ),
        (
            vk::Format::R8G8_SNORM,
            vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
                | vk::FormatFeatureFlags::TRANSFER_DST,
        ),
        (
            vk::Format::R8G8B8A8_UNORM,
            vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
                | vk::FormatFeatureFlags::TRANSFER_DST,
        ),
        (
            vk::Format::R8G8B8A8_SRGB,
            vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::TRANSFER_DST
                | vk::FormatFeatureFlags::TRANSFER_SRC
                | vk::FormatFeatureFlags::BLIT_SRC
                | vk::FormatFeatureFlags::BLIT_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ),
        (
            vk::Format::R8_UNORM,
            vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::TRANSFER_DST
                | vk::FormatFeatureFlags::TRANSFER_SRC
                | vk::FormatFeatureFlags::BLIT_SRC
                | vk::FormatFeatureFlags::BLIT_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ),
    ];
    for (format, required) in requirements {
        let properties =
            unsafe { instance.get_physical_device_format_properties(physical_device, format) };
        validate_terrain_format_features(properties.optimal_tiling_features, required, format)?;
    }
    for (format, usage, layers, is_chunk) in [
        (
            vk::Format::R16_UINT,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            desc.chunk_capacity,
            true,
        ),
        (
            vk::Format::R8G8_SNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            desc.chunk_capacity,
            true,
        ),
        (
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            desc.chunk_capacity,
            true,
        ),
        (
            vk::Format::R8G8B8A8_SRGB,
            vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
            desc.layers.len() as u32,
            false,
        ),
        (
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            desc.layers.len() as u32,
            false,
        ),
        (
            vk::Format::R8_UNORM,
            vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
            desc.layers.len() as u32,
            false,
        ),
    ] {
        let [width, height] = if is_chunk {
            [TERRAIN_CHUNK_EXTENT; 2]
        } else {
            desc.layers[0].size
        };
        let props = unsafe {
            instance.get_physical_device_image_format_properties(
                physical_device,
                format,
                vk::ImageType::TYPE_2D,
                vk::ImageTiling::OPTIMAL,
                usage,
                vk::ImageCreateFlags::empty(),
            )
        }
        .map_err(|_| {
            RenderError::Unsupported(format!("{format:?} image usage is unsupported for terrain"))
        })?;
        if width > props.max_extent.width
            || height > props.max_extent.height
            || layers > props.max_array_layers
        {
            return Err(RenderError::Unsupported(format!(
                "{format:?} terrain image exceeds device extent or array-layer limits"
            )));
        }
        let mips = if is_chunk {
            1
        } else {
            mip_level_count(width, height)
        };
        if mips > props.max_mip_levels {
            return Err(RenderError::Unsupported(format!(
                "{format:?} terrain image does not support {mips} mip levels"
            )));
        }
    }
    Ok(())
}

fn validate_terrain_format_features(
    available: vk::FormatFeatureFlags,
    required: vk::FormatFeatureFlags,
    format: vk::Format,
) -> Result<(), RenderError> {
    if !available.contains(required) {
        return Err(RenderError::Unsupported(format!(
            "{format:?} lacks terrain image features {required:?}"
        )));
    }
    Ok(())
}

fn terrain_mip_blit_region(
    level: u32,
    source: vk::Extent2D,
    destination: vk::Extent2D,
    layer: u32,
) -> vk::ImageBlit {
    texture_mip_blit_region(level, source, destination)
        .src_subresource(
            color_subresource_layers()
                .mip_level(level)
                .base_array_layer(layer),
        )
        .dst_subresource(
            color_subresource_layers()
                .mip_level(level + 1)
                .base_array_layer(layer),
        )
}

fn terrain_variation_code(variation: TerrainTileVariation) -> u32 {
    match variation {
        TerrainTileVariation::Off => 0,
        TerrainTileVariation::Offset => 1,
        TerrainTileVariation::QuarterTurns => 2,
        TerrainTileVariation::Free => 3,
    }
}

fn terrain_patch_mesh() -> (Vec<[f32; 2]>, Vec<u16>, [TerrainIndexRange; 5]) {
    let vertices = (0..=16)
        .flat_map(|z| (0..=16).map(move |x| [x as f32, z as f32]))
        .collect::<Vec<_>>();
    let mut indices = Vec::with_capacity(16 * 16 * 6 * 5);
    let mut ranges = [TerrainIndexRange {
        first_index: 0,
        index_count: 0,
    }; 5];
    for (range_index, range) in ranges.iter_mut().enumerate() {
        range.first_index = indices.len() as u32;
        let (x0, z0, side) = if range_index == 0 {
            (0, 0, 16)
        } else {
            (((range_index - 1) % 2) * 8, ((range_index - 1) / 2) * 8, 8)
        };
        for z in z0..z0 + side {
            for x in x0..x0 + side {
                let tl = (z * 17 + x) as u16;
                let tr = tl + 1;
                let bl = tl + 17;
                let br = bl + 1;
                indices.extend_from_slice(&[tl, bl, br, tl, br, tr]);
            }
        }
        range.index_count = indices.len() as u32 - range.first_index;
    }
    (vertices, indices, ranges)
}

fn pack_terrain_chunk(
    target: &mut [u8],
    layout: terrain::TerrainStagingLayout,
    chunk: &TerrainChunkData<'_>,
    base: i32,
    normals: &[[f32; 3]],
) {
    let vertices = TERRAIN_CHUNK_EXTENT as usize * TERRAIN_CHUNK_EXTENT as usize;
    for z in 0..TERRAIN_CHUNK_EXTENT as usize {
        for x in 0..TERRAIN_CHUNK_EXTENT as usize {
            let index = z * TERRAIN_CHUNK_EXTENT as usize + x;
            let height =
                (chunk.heights_q[(z + 1) * TERRAIN_BORDERED_VERTICES + x + 1] - base) as u16;
            target[layout.heights + index * 2..layout.heights + index * 2 + 2]
                .copy_from_slice(&height.to_ne_bytes());
            let normal = normals[index];
            target[layout.normals + index * 2] =
                (normal[0].clamp(-1.0, 1.0) * 127.0).round() as i8 as u8;
            target[layout.normals + index * 2 + 1] =
                (normal[2].clamp(-1.0, 1.0) * 127.0).round() as i8 as u8;
        }
    }
    target[layout.weights_0..layout.weights_0 + vertices * 4].copy_from_slice(chunk.weights[0]);
    target[layout.weights_1..layout.weights_1 + vertices * 4].copy_from_slice(chunk.weights[1]);
}

fn append_pod<T>(bytes: &mut Vec<u8>, value: &T) {
    let src = std::slice::from_ref(value);
    bytes.extend_from_slice(bytemuck_bytes(src));
}

fn bytemuck_bytes<T>(values: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

#[cfg(test)]
fn validate_terrain_image_feature_helper_for_test(
    available: vk::FormatFeatureFlags,
    required: vk::FormatFeatureFlags,
) -> Result<(), RenderError> {
    validate_terrain_format_features(available, required, vk::Format::R8G8B8A8_UNORM)
}

impl UploadBatch {
    fn record_terrain_chunk_copies(
        &self,
        images: [vk::Image; 4],
        slots: &[u32],
        layout: terrain::TerrainStagingLayout,
        group_offset: usize,
    ) {
        for (index, slot) in slots.iter().enumerate() {
            let offset = group_offset + index * layout.chunk_stride;
            let offsets = [
                layout.heights,
                layout.normals,
                layout.weights_0,
                layout.weights_1,
            ];
            for index in 0..4 {
                let region = [vk::BufferImageCopy::default()
                    .buffer_offset((offset + offsets[index]) as u64)
                    .image_subresource(color_subresource_layers().base_array_layer(*slot))
                    .image_extent(vk::Extent3D {
                        width: TERRAIN_CHUNK_EXTENT,
                        height: TERRAIN_CHUNK_EXTENT,
                        depth: 1,
                    })];
                unsafe {
                    self.device.cmd_copy_buffer_to_image(
                        self.command_buffer,
                        self.staging.buffer,
                        images[index],
                        vk::ImageLayout::GENERAL,
                        &region,
                    )
                };
            }
            let barriers = images.map(|image| {
                texture_image_barrier(
                    image,
                    color_mip_subresource_range(0, 1)
                        .base_array_layer(*slot)
                        .layer_count(1),
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::GENERAL,
                    vk::PipelineStageFlags2::COPY,
                    vk::AccessFlags2::TRANSFER_WRITE,
                    vk::PipelineStageFlags2::VERTEX_SHADER
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER,
                    vk::AccessFlags2::SHADER_SAMPLED_READ,
                )
            });
            let dependency = vk::DependencyInfo::default().image_memory_barriers(&barriers);
            unsafe {
                self.device
                    .cmd_pipeline_barrier2(self.command_buffer, &dependency)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_format_feature_check_reports_unsupported_before_gpu_creation() {
        let required = vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST;
        assert!(
            validate_terrain_image_feature_helper_for_test(
                vk::FormatFeatureFlags::SAMPLED_IMAGE,
                required
            )
            .is_err()
        );
        assert!(validate_terrain_image_feature_helper_for_test(required, required).is_ok());
    }

    #[test]
    fn patch_mesh_has_full_and_four_quarter_ranges_with_diagonal_split() {
        let (vertices, indices, ranges) = terrain_patch_mesh();
        assert_eq!(vertices.len(), 17 * 17);
        assert_eq!(ranges[0].index_count, 16 * 16 * 6);
        assert!(
            ranges[1..]
                .iter()
                .all(|range| range.index_count == 8 * 8 * 6)
        );
        assert_eq!(indices[0..6], [0, 17, 18, 0, 18, 1]);
    }
}
