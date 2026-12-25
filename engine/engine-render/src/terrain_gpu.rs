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
    pub(crate) foliage: Vec<terrain_foliage::card_gpu::Draw>,
    pub(crate) scatter: Vec<terrain_foliage::gpu::ScatterPass>,
    pub(crate) cull: Vec<terrain_foliage::cull_gpu::CullPass>,
    pub(crate) scene: Vec<TerrainDrawBatch>,
    pub(crate) directional_shadows: Vec<Vec<TerrainDrawBatch>>,
    pub(crate) local_shadows: Vec<Vec<TerrainDrawBatch>>,
    pub(crate) pipeline_layout: vk::PipelineLayout,
    pub(crate) pipelines: TerrainPipelines,
    pub(crate) patch_vertices: vk::Buffer,
    pub(crate) patch_indices: vk::Buffer,
}

pub(crate) struct TerrainFrameSource<'frame, 'data> {
    pub(crate) view: TemporalViewId,
    pub(crate) previous_foliage: FoliageSnapshot,
    pub(crate) frame: &'frame Frame<'data>,
    pub(crate) local_shadow_matrices: &'frame [[[f32; 4]; 4]],
    pub(crate) local_shadow_spheres: &'frame [([f32; 3], f32)],
    pub(crate) culling_padding: [f32; 2],
}

impl TerrainViewDraws {
    fn new(renderer: &Renderer) -> Result<Self, RenderError> {
        Ok(Self {
            foliage: Vec::new(),
            scatter: Vec::new(),
            cull: Vec::new(),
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
    pub(crate) cards: terrain_foliage::card_gpu::CardPipelines,
    pub(crate) meshes: terrain_foliage::mesh_gpu::MeshPipelines,
    pub(crate) resources: Vec<Option<TerrainResource>>,
    pub(crate) set_layout: Option<vk::DescriptorSetLayout>,
    pub(crate) pipeline_layout: Option<vk::PipelineLayout>,
    pub(crate) pipelines: Option<TerrainPipelines>,
    pub(crate) patch_vertices: Option<HostBuffer>,
    pub(crate) patch_indices: Option<HostBuffer>,
    pub(crate) index_ranges: [TerrainIndexRange; 5],
    patch_records: Vec<Vec<TerrainPatchGpu>>,
    used_resources: Vec<bool>,
    selected_patches: Vec<terrain::TerrainPatch>,
    visible_chunks: Vec<[i32; 2]>,
    visible_patches: Vec<terrain::TerrainPatch>,
}

impl TerrainSystem {
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        self.cards.destroy(device);
        self.meshes.destroy(device);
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
            cards: Default::default(),
            meshes: Default::default(),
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
            patch_records: Vec::new(),
            used_resources: Vec::new(),
            selected_patches: Vec::new(),
            visible_chunks: Vec::new(),
            visible_patches: Vec::new(),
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
    pub(crate) leaf_sources: Vec<terrain_foliage::Instance>,
    _foliage_masks: [[u64; 4]; 64],
    height_ranges: terrain::TerrainHeightPyramid,
    palette: [u8; TERRAIN_PALETTE_SLOTS],
    base: i32,
    table: terrain::TerrainChunkGpu,
}

pub(crate) struct TerrainResource {
    _card_materials: Vec<(u8, GpuMaterial)>,
    scatter: BTreeMap<(usize, TemporalViewId), terrain_foliage::gpu::ScatterBuffers>,
    // Descriptor sets must be freed before the images, samplers or buffers they reference.
    _descriptor_pool: OwnedDescriptorPool,
    pub(crate) descriptor_sets: Vec<vk::DescriptorSet>,
    pub(crate) chunk_heights: DeviceImage,
    pub(crate) chunk_normals: DeviceImage,
    pub(crate) chunk_weights_0: DeviceImage,
    pub(crate) chunk_weights_1: DeviceImage,
    pub(crate) chunk_foliage: DeviceImage,
    pub(crate) foliage_types: Vec<terrain_foliage::FoliageType>,
    pub(crate) foliage_parts: Vec<[u32; 4]>,
    _layer_albedo: DeviceImage,
    _layer_normals: DeviceImage,
    _layer_heights: DeviceImage,
    _material_sampler: OwnedTerrainSampler,
    pub(crate) _chunk_sampler: OwnedTerrainSampler,
    _layer_params: HostBuffer,
    pub(crate) chunk_tables: Vec<HostBuffer>,
    pub(crate) patch_tables: Vec<GrowingBuffer>,
    chunk_table_bytes: Vec<u8>,
    pub(crate) cell_size: f32,
    pub(crate) height_step: f32,
    pub(crate) lod_base_distance: f32,
    pub(crate) layers: Vec<TerrainLayerInfo>,
    pub(crate) chunks: BTreeMap<[i32; 2], TerrainChunk>,
    pub(crate) slots: terrain::TerrainSlotPool,
    pub(crate) max_upload_serial: u64,
    pub(crate) foliage_revision: u64,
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

fn terrain_patch_record(
    resource: &TerrainResource,
    patch: terrain::TerrainPatch,
) -> Result<TerrainPatchGpu, RenderError> {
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
    Ok(TerrainPatchGpu {
        range: [patch.x0, patch.z0, patch.side as i32, level],
        draw: [
            chunk_slot,
            patch.edge_modes,
            offset_x as u32,
            offset_z as u32,
        ],
    })
}

fn visible_patch_group_ranges(
    visible_patches: &[terrain::TerrainPatch],
    first_instance: usize,
) -> Option<[(u32, u32); 5]> {
    let mut ranges = [(0, 0); 5];
    let mut next_instance = u32::try_from(first_instance).ok()?;
    for (group, range) in ranges.iter_mut().enumerate() {
        let count = u32::try_from(
            visible_patches
                .iter()
                .filter(|patch| patch_range_index(**patch) == group)
                .count(),
        )
        .ok()?;
        *range = (next_instance, count);
        next_instance = next_instance.checked_add(count)?;
    }
    Some(ranges)
}

fn append_visible_terrain_batches(
    draws: &mut Vec<TerrainDrawBatch>,
    descriptor_set: vk::DescriptorSet,
    index_ranges: &[TerrainIndexRange; 5],
    visible_patches: &[terrain::TerrainPatch],
    records: &mut Vec<TerrainPatchGpu>,
    mut record: impl FnMut(terrain::TerrainPatch) -> Result<TerrainPatchGpu, RenderError>,
    push_constants: TerrainPushConstants,
) -> Result<(), RenderError> {
    let ranges = visible_patch_group_ranges(visible_patches, records.len()).ok_or(
        RenderError::InvalidConfig("terrain patch table exceeds u32 instance indexing"),
    )?;
    for group_index in 0..ranges.len() {
        let (first_instance, instance_count) = ranges[group_index];
        for patch in visible_patches.iter().copied() {
            if patch_range_index(patch) == group_index {
                records.push(record(patch)?);
            }
        }
        if instance_count > 0 {
            draws.push(TerrainDrawBatch {
                descriptor_set,
                first_index: index_ranges[group_index].first_index,
                index_count: index_ranges[group_index].index_count,
                first_instance,
                instance_count,
                push_constants,
            });
        }
    }
    Ok(())
}

/// Parameters of one pass (view, shadow cascade or local light) that are constant across patches.
#[derive(Clone, Copy)]
struct TerrainCullPass {
    view: terrain::TerrainView,
    frustum: Frustum,
    descriptor_set: vk::DescriptorSet,
    push_constants: TerrainPushConstants,
}

/// Scratch buffers reused by every pass of one terrain in one frame.
struct TerrainCullScratch<'a> {
    visible_chunks: &'a mut Vec<[i32; 2]>,
    visible_patches: &'a mut Vec<terrain::TerrainPatch>,
    records: &'a mut Vec<TerrainPatchGpu>,
}

fn append_culled_terrain_batches(
    draws: &mut Vec<TerrainDrawBatch>,
    pass: TerrainCullPass,
    index_ranges: &[TerrainIndexRange; 5],
    resource: &TerrainResource,
    selected_patches: &[terrain::TerrainPatch],
    scratch: &mut TerrainCullScratch<'_>,
) -> Result<(), RenderError> {
    terrain::cull_terrain_patches(
        resource.chunks.keys().copied(),
        selected_patches,
        pass.frustum,
        scratch.visible_chunks,
        scratch.visible_patches,
        |coord, patch| {
            resource.chunks.get(&coord).and_then(|chunk| {
                terrain::terrain_patch_bounds(&chunk.height_ranges, coord, patch, pass.view)
            })
        },
    );
    append_visible_terrain_batches(
        draws,
        pass.descriptor_set,
        index_ranges,
        scratch.visible_patches,
        scratch.records,
        |patch| terrain_patch_record(resource, patch),
        pass.push_constants,
    )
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

// Plan against stable view identities, including missing views so their buffers retire.
fn scatter_resource_actions<T>(
    buffers: &BTreeMap<(usize, TemporalViewId), T>,
    slot: usize,
    active: impl IntoIterator<Item = (TemporalViewId, bool)>,
) -> Vec<(TemporalViewId, terrain_foliage::gpu::ResourceAction)> {
    let mut views: BTreeMap<_, _> = buffers
        .keys()
        .filter(|key| key.0 == slot)
        .map(|key| (key.1, false))
        .collect();
    views.extend(active);
    views
        .into_iter()
        .map(|(view, drawable)| {
            (
                view,
                terrain_foliage::gpu::resource_action(
                    drawable,
                    buffers.contains_key(&(slot, view)),
                ),
            )
        })
        .collect()
}

impl Renderer {
    fn prepare_scatter_resources(
        &mut self,
        sources: &[TerrainFrameSource<'_, '_>],
        slot: usize,
    ) -> Result<(), RenderError> {
        use terrain_foliage::gpu::{ResourceAction, ScatterBuffers};
        for index in 0..self.terrains.resources.len() {
            let Some(resource) = self.terrains.resources[index].as_ref() else {
                continue;
            };
            let active = sources.iter().map(|source| {
                (
                    source.view,
                    source.frame.terrains.iter().any(|t| t.id.0 == index)
                        && !resource.chunks.is_empty()
                        && resource
                            .foliage_types
                            .iter()
                            .any(|t| t.kind.is_some() && t.density > 0.),
                )
            });
            let actions = scatter_resource_actions(&resource.scatter, slot, active);
            for (view, action) in actions {
                let resource = self.terrains.resources[index]
                    .as_ref()
                    .expect("live terrain");
                match action {
                    ResourceAction::Create => {
                        let buffers = ScatterBuffers::new(self, resource)?;
                        self.terrains.resources[index]
                            .as_mut()
                            .expect("live terrain")
                            .scatter
                            .insert((slot, view), buffers);
                    }
                    ResourceAction::Retire => {
                        let buffers = self.terrains.resources[index]
                            .as_mut()
                            .expect("live terrain")
                            .scatter
                            .remove(&(slot, view))
                            .expect("existing scatter");
                        self.retired
                            .retire(RetiredResource::Scatter(Box::new(buffers)), 0);
                    }
                    ResourceAction::Reuse => {
                        let _ = resource.scatter[&(slot, view)].set;
                    }
                    ResourceAction::None => {}
                }
            }
        }
        Ok(())
    }

    pub(crate) fn prepare_terrain_views(
        &mut self,
        sources: &[TerrainFrameSource<'_, '_>],
        frame_slot: usize,
    ) -> Result<Vec<TerrainViewDraws>, RenderError> {
        self.prepare_scatter_resources(sources, frame_slot)?;
        let resource_count = self.terrains.resources.len();
        self.terrains
            .patch_records
            .resize_with(resource_count, Vec::new);
        for records in &mut self.terrains.patch_records {
            records.clear();
        }
        self.terrains.used_resources.resize(resource_count, false);
        self.terrains.used_resources.fill(false);
        let index_ranges = self.terrains.index_ranges;
        let mut output = Vec::with_capacity(sources.len());
        for source in sources {
            let mut view_draws = TerrainViewDraws::new(self)?;
            view_draws
                .directional_shadows
                .resize_with(source.frame.shadow_cascades.len(), Vec::new);
            view_draws
                .local_shadows
                .resize_with(source.local_shadow_matrices.len(), Vec::new);
            for terrain_frame in source.frame.terrains {
                let TerrainSystem {
                    resources,
                    patch_records,
                    used_resources,
                    selected_patches,
                    visible_chunks,
                    visible_patches,
                    cards,
                    meshes,
                    ..
                } = &mut self.terrains;
                let resource_index = terrain_frame.id.0;
                let resource = resources
                    .get(resource_index)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| {
                        RenderError::InvalidTerrain(
                            "TerrainId does not belong to renderer".to_owned(),
                        )
                    })?;
                used_resources[resource_index] = true;
                if let Some(buffers) = resource.scatter.get(&(frame_slot, source.view)) {
                    buffers._card.update_wind(
                        &resource.foliage_types,
                        source.frame.wind,
                        source.frame.scene_time,
                        source.previous_foliage,
                    )?;
                    let chunks: Vec<_> = resource
                        .chunks
                        .iter()
                        .map(|(coord, chunk)| terrain_foliage::TileSource {
                            coord: *coord,
                            masks: &chunk._foliage_masks,
                            height_ranges: chunk.height_ranges.tile_ranges(),
                        })
                        .collect();
                    let tiles = terrain_foliage::select_tiles_from_masks(
                        &chunks,
                        &resource.foliage_types,
                        resource.cell_size,
                        resource.height_step,
                        terrain_frame.origin,
                        source.frame.camera.position,
                        source.frame.wind,
                    );
                    if !tiles.is_empty() {
                        let mut bytes = Vec::with_capacity(tiles.len() * 32);
                        for tile in &tiles {
                            let chunk = &resource.chunks[&tile.coord];
                            for word in [
                                tile.coord[0] as u32,
                                tile.coord[1] as u32,
                                u32::from(tile.index),
                                resource.record_table(tile.coord, chunk)?.layer,
                                chunk.base as u32,
                                0,
                                0,
                                0,
                            ] {
                                bytes.extend_from_slice(&word.to_ne_bytes());
                            }
                        }
                        let origin = terrain_frame.origin;
                        let eye = source.frame.camera.position;
                        let push = terrain_foliage::scatter::PushConstants {
                            origin_cell: [origin[0], origin[1], origin[2], resource.cell_size],
                            eye_step: [eye[0], eye[1], eye[2], resource.height_step],
                            counts: [tiles.len() as u32, 0, 0, 0],
                        };
                        view_draws
                            .scatter
                            .push(self.scatter_pipelines.pass(buffers, bytes, push)?);
                        let main = terrain_foliage::Pass {
                            view_projection: multiply_4x4(
                                source.frame.camera.projection,
                                source.frame.camera.view,
                            ),
                            shadow: false,
                            light: None,
                        };
                        let mut passes = vec![main];
                        for matrix in source.frame.shadow_cascades {
                            passes.push(terrain_foliage::Pass {
                                view_projection: *matrix,
                                shadow: true,
                                light: None,
                            });
                        }
                        for (matrix, sphere) in source
                            .local_shadow_matrices
                            .iter()
                            .zip(source.local_shadow_spheres)
                        {
                            passes.push(terrain_foliage::Pass {
                                view_projection: *matrix,
                                shadow: true,
                                light: Some(*sphere),
                            });
                        }
                        for ty in &resource.foliage_types {
                            if ty.kind != Some(terrain_foliage::FoliageKind::Card) {
                                continue;
                            }
                            let Some((_, material)) =
                                resource._card_materials.iter().find(|(id, _)| *id == ty.id)
                            else {
                                continue;
                            };
                            view_draws.foliage.push(terrain_foliage::card_gpu::Draw {
                                type_id: ty.id,
                                casts_shadow: ty.casts_shadow,
                                sun_count: source.frame.shadow_cascades.len(),
                                local_count: source.local_shadow_matrices.len(),
                                set: buffers._card._set,
                                material: material.set(),
                                material_index: material.index(),
                                indirect: buffers.cull.buffers[5].buffer,
                                part_count: resource.foliage_parts.len(),
                                command_index: ty.id as usize,
                                layout: cards.layout.unwrap(),
                                pipelines: cards.pipelines.as_slice().try_into().unwrap(),
                                vertices: cards.geometry[0].buffer,
                                tree: None,
                                cull_mode: None,
                                cascades: 0..usize::MAX,
                                far: false,
                                indices: cards.geometry[1].buffer,
                            });
                        }
                        let mut command_index = 256;
                        for ty in &resource.foliage_types {
                            if ty.kind != Some(terrain_foliage::FoliageKind::Mesh) {
                                continue;
                            }
                            let billboards = ty.billboard_distance > 0.0;
                            let bound = |(mesh, material)| (Some(mesh), Some(material));
                            let all = usize::MAX;
                            let fine = if ty.shadow_parts.is_empty() { all } else { 1 };
                            let mesh = ty.mesh_parts.iter().map(|part| (*part, 0..fine, false));
                            let shadow = ty.shadow_parts.iter();
                            let shadow = shadow.map(|part| (bound(*part), 1..all, false));
                            let far = ty.billboard.map(|part| (bound(part), 0..all, true));
                            for ((mesh, material), cascades, far) in mesh.chain(shadow).chain(far) {
                                let (mesh, material) = terrain_foliage::mesh::draw_part(
                                    &self.meshes,
                                    &self.materials,
                                    mesh,
                                    material,
                                )?;
                                let tree = tree_stream(material, mesh);
                                let pipelines = match (billboards, tree.is_some()) {
                                    (true, tree) => &meshes.transition[usize::from(tree)],
                                    (false, true) => &meshes.tree_pipelines,
                                    (false, false) => &meshes.pipelines,
                                };
                                let mut pipelines: [_; 5] = std::array::from_fn(|i| pipelines[i]);
                                if cascades.start > 0 {
                                    pipelines[3] = meshes.transition[1]
                                        [terrain_foliage::mesh_gpu::SHADOW_PART_PIPELINE];
                                }
                                let cull_mode = if tree.is_some() || far {
                                    let double_sided = material.double_sided;
                                    Some(draw_rasterization_state(double_sided, &IDENTITY_MATRIX).0)
                                } else {
                                    billboards.then_some(vk::CullModeFlags::NONE)
                                };
                                view_draws.foliage.push(terrain_foliage::card_gpu::Draw {
                                    type_id: ty.id,
                                    casts_shadow: ty.casts_shadow,
                                    sun_count: source.frame.shadow_cascades.len(),
                                    local_count: source.local_shadow_matrices.len(),
                                    set: buffers._card._set,
                                    material: material.set(),
                                    material_index: material.index(),
                                    indirect: buffers.cull.buffers[5].buffer,
                                    part_count: resource.foliage_parts.len(),
                                    command_index,
                                    layout: meshes.layout.unwrap(),
                                    pipelines,
                                    vertices: mesh.vertex_buffer.buffer,
                                    tree,
                                    cull_mode,
                                    cascades,
                                    far,
                                    indices: mesh.index_buffer.buffer,
                                });
                                command_index += 1;
                            }
                        }
                        view_draws.cull.push(self.cull_pipelines.pass(
                            &buffers.cull,
                            &tiles,
                            &resource.foliage_types,
                            &resource.foliage_parts,
                            &passes,
                            source.frame.wind,
                            eye,
                        )?);
                    }
                }

                if resource.chunks.is_empty() {
                    continue;
                }

                let height_above_terrain = terrain::terrain_height_under_camera(
                    resource
                        .chunks
                        .iter()
                        .map(|(coord, chunk)| (*coord, chunk.heights_q.as_slice())),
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
                terrain::prepare_terrain_patches(
                    resource.chunks.keys().copied(),
                    terrain_view,
                    selected_patches,
                );
                if selected_patches.is_empty() {
                    continue;
                }
                let descriptor_set = resource.descriptor_set(frame_slot);
                let view_projection =
                    multiply_4x4(source.frame.camera.projection, source.frame.camera.view);
                let pass =
                    |frustum: Frustum, push_constants: TerrainPushConstants| TerrainCullPass {
                        view: terrain_view,
                        frustum,
                        descriptor_set,
                        push_constants,
                    };
                let mut scratch = TerrainCullScratch {
                    visible_chunks: &mut *visible_chunks,
                    visible_patches: &mut *visible_patches,
                    records: &mut patch_records[resource_index],
                };
                append_culled_terrain_batches(
                    &mut view_draws.scene,
                    pass(
                        Frustum::from_view_projection_with_padding(
                            view_projection,
                            source.culling_padding,
                        ),
                        terrain_push_constants(
                            terrain_frame.origin,
                            resource,
                            height_above_terrain,
                            0,
                        ),
                    ),
                    &index_ranges,
                    resource,
                    selected_patches,
                    &mut scratch,
                )?;

                if terrain_frame.casts_shadow {
                    for (cascade, matrix) in source.frame.shadow_cascades.iter().enumerate() {
                        append_culled_terrain_batches(
                            &mut view_draws.directional_shadows[cascade],
                            pass(
                                Frustum::from_view_projection(*matrix),
                                terrain_push_constants(
                                    terrain_frame.origin,
                                    resource,
                                    height_above_terrain,
                                    cascade,
                                ),
                            ),
                            &index_ranges,
                            resource,
                            selected_patches,
                            &mut scratch,
                        )?;
                    }
                    for (layer, matrix) in source.local_shadow_matrices.iter().enumerate() {
                        append_culled_terrain_batches(
                            &mut view_draws.local_shadows[layer],
                            pass(
                                Frustum::from_view_projection(*matrix),
                                terrain_push_constants(
                                    terrain_frame.origin,
                                    resource,
                                    height_above_terrain,
                                    layer,
                                ),
                            ),
                            &index_ranges,
                            resource,
                            selected_patches,
                            &mut scratch,
                        )?;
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
        let TerrainSystem {
            resources,
            patch_records,
            used_resources,
            ..
        } = &mut self.terrains;
        for resource_index in 0..used_resources.len() {
            if !used_resources[resource_index] {
                continue;
            }
            let resource = resources
                .get_mut(resource_index)
                .and_then(Option::as_mut)
                .ok_or_else(|| {
                    RenderError::InvalidTerrain("TerrainId does not belong to renderer".to_owned())
                })?;
            resource.chunk_table_bytes.fill(0);
            for (coord, chunk) in &resource.chunks {
                let record = resource.record_table(*coord, chunk)?;
                let offset = record.layer as usize * TERRAIN_CHUNK_TABLE_ENTRY_SIZE;
                resource.chunk_table_bytes[offset..offset + TERRAIN_CHUNK_TABLE_ENTRY_SIZE]
                    .copy_from_slice(bytemuck_bytes(std::slice::from_ref(&record)));
            }
            resource.chunk_tables[frame_slot].write(&resource.chunk_table_bytes)?;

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
        let chunk_foliage = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            self.physical_device,
            vk::Extent2D {
                width: 256,
                height: 256,
            },
            vk::Format::R8G8_UINT,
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
                chunk_foliage.image,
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
                variation_projections_flag(desc.variation_projections),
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
                    has_height: u32::from(layer.height),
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
        let mut foliage_types = desc.foliage_types.clone();
        let foliage_parts = terrain_foliage::mesh::resolve(self, &mut foliage_types);
        if terrain_foliage::mesh::has_tree_parts(self, &foliage_types) {
            self.ensure_foliage_tree_pipelines()?;
        }
        if terrain_foliage::has_billboards(&foliage_types) {
            self.ensure_foliage_transition_pipelines()?;
        }
        let resource = TerrainResource {
            _card_materials: terrain_foliage::card_gpu::materials(self, &desc.foliage_types)?,
            _descriptor_pool: descriptor_pool,
            descriptor_sets,
            chunk_heights,
            chunk_normals,
            chunk_weights_0,
            chunk_weights_1,
            chunk_foliage,
            foliage_types,
            foliage_parts,
            scatter: BTreeMap::new(),
            _layer_albedo: layer_albedo,
            _layer_normals: layer_normals,
            _layer_heights: layer_heights,
            _material_sampler: material_sampler,
            _chunk_sampler: chunk_sampler,
            _layer_params: layer_params,
            chunk_tables,
            patch_tables,
            chunk_table_bytes: vec![
                0;
                desc.chunk_capacity as usize * TERRAIN_CHUNK_TABLE_ENTRY_SIZE
            ],
            cell_size: desc.cell_size,
            height_step: desc.height_step as f32,
            lod_base_distance: desc.lod_base_distance,
            layers: layer_infos,
            chunks: BTreeMap::new(),
            slots: terrain::TerrainSlotPool::new(desc.chunk_capacity),
            max_upload_serial: 0,
            foliage_revision: 0,
            last_read_frame_serial: 0,
        };
        self.terrains.resources.push(Some(resource));
        Ok(TerrainId(self.terrains.resources.len() - 1))
    }

    /// True while this terrain is live or waiting for frame/upload completion.
    /// IDs are never reused within a renderer. Unknown IDs return false.
    pub fn terrain_resource_allocated(&self, id: TerrainId) -> bool {
        self.terrains.resources.get(id.0).is_some_and(Option::is_some)
            || self.retired.any(|resource| matches!(resource, RetiredResource::Terrain(retired, _) if *retired == id))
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
            .retire(RetiredResource::Terrain(id, Box::new(terrain)), serial);
        Ok(())
    }

    /// Returns reusable chunk slots after reclaiming completed frame/upload work.
    pub fn terrain_free_chunk_slots(&mut self, id: TerrainId) -> Result<usize, RenderError> {
        let frame = self.completed_frame_generation;
        let upload = self.completed_upload_serial;
        let terrain = self.terrain_resource_mut(id)?;
        Ok(terrain.slots.free_after_reclaim(frame, upload))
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
        if chunks.is_empty() {
            return self.publish_terrain_removals(id, removals);
        }
        let (cursor, capacity, oversized) = self
            .pending_upload
            .as_ref()
            .map_or((0, DEFAULT_UPLOAD_BATCH_CAPACITY, false), |batch| {
                (batch.cursor, batch.capacity, batch.oversized)
            });
        let reservation = terrain::terrain_staging_reservation(
            cursor,
            capacity,
            oversized,
            chunks.len(),
            self.upload_alignment,
        )
        .ok_or_else(|| {
            RenderError::InvalidTerrain("terrain group staging size overflows".to_owned())
        })?;
        let packed_bytes = reservation.bytes;
        if reservation.flush_before {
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
                reservation.capacity,
                reservation.oversized,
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
        let mut leaf_types = [None; 256];
        for ty in &self.terrain_resource(id)?.foliage_types {
            if ty
                .mesh_parts
                .iter()
                .any(|(mesh, _)| mesh.and_then(|id| self.leaf_source(id)).is_some())
            {
                leaf_types[ty.id as usize] = Some(ty);
            }
        }
        for (index, (coord, chunk)) in chunks.iter().enumerate() {
            let base = terrain::chunk_base(chunk.heights_q).ok_or_else(|| {
                RenderError::InvalidTerrain("terrain chunk has no heights".to_owned())
            })?;
            let height_ranges =
                terrain::terrain_height_pyramid(chunk.heights_q).ok_or_else(|| {
                    RenderError::InvalidTerrain("terrain chunk has no height ranges".to_owned())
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
                    leaf_sources: terrain_foliage::leaf_sources(
                        *coord,
                        *chunk,
                        &leaf_types,
                        cell_size,
                        height_step,
                    ),
                    _foliage_masks: terrain_foliage::tile_masks(chunk.foliage),
                    height_ranges,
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
            resource.chunk_foliage.image,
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
        resource.foliage_revision = resource.foliage_revision.wrapping_add(1);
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
        terrain.foliage_revision = terrain.foliage_revision.wrapping_add(1);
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
        images: [vk::Image; 5],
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
                | if binding == 0 {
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
    for (_, chunk) in chunks {
        terrain_foliage::validate_map(chunk.foliage, &terrain.foliage_types)?;
    }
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
            vk::Format::R8G8_UINT,
            vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST,
        ),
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
            vk::Format::R8G8_UINT,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            desc.chunk_capacity,
            true,
        ),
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

/// Value of `terrain_params.w`: 1 makes the shader sample only the top projection with Voronoi.
fn variation_projections_flag(projections: TerrainVariationProjections) -> f32 {
    match projections {
        TerrainVariationProjections::All => 0.0,
        TerrainVariationProjections::TopOnly => 1.0,
    }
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
    for (out, cell) in target[layout.foliage..layout.foliage + 256 * 256 * 2]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(chunk.foliage)
    {
        out.copy_from_slice(&[cell[0], if cell[0] == 255 { 0 } else { cell[1] }]);
    }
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
        images: [vk::Image; 5],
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
                layout.foliage,
            ];
            for index in 0..5 {
                let region = [vk::BufferImageCopy::default()
                    .buffer_offset((offset + offsets[index]) as u64)
                    .image_subresource(color_subresource_layers().base_array_layer(*slot))
                    .image_extent(vk::Extent3D {
                        width: if index == 4 {
                            256
                        } else {
                            TERRAIN_CHUNK_EXTENT
                        },
                        height: if index == 4 {
                            256
                        } else {
                            TERRAIN_CHUNK_EXTENT
                        },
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
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER
                        | vk::PipelineStageFlags2::COMPUTE_SHADER,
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
    #[test]
    fn scatter_reordering_preserves_allocations_and_view_statistics() {
        use super::*;
        use std::rc::Rc;
        use terrain_foliage::gpu::ResourceAction;
        let scene = TemporalViewId::Viewport(ViewportId(7));
        let preview = TemporalViewId::Viewport(ViewportId(9));
        let allocation = Rc::new([123, 45, 67]); // delayed GPU counts
        let mut buffers = BTreeMap::from([
            ((0, scene), allocation.clone()),
            ((0, preview), Rc::new([8, 9, 10])),
            ((1, scene), Rc::new([99, 0, 0])),
        ]);
        for active in [
            vec![(scene, true), (preview, true)],
            vec![(preview, true), (scene, true)],
            vec![(scene, true)],
        ] {
            for (view, action) in scatter_resource_actions(&buffers, 0, active) {
                match action {
                    ResourceAction::Reuse => {}
                    ResourceAction::Retire => {
                        buffers.remove(&(0, view));
                    }
                    _ => panic!("unexpected allocation for an existing view"),
                }
            }
            assert!(Rc::ptr_eq(&buffers[&(0, scene)], &allocation));
            assert_eq!(*buffers[&(0, scene)], [123, 45, 67]);
            assert_eq!(*buffers[&(1, scene)], [99, 0, 0]);
        }
        assert!(!buffers.contains_key(&(0, preview)));
    }

    use super::*;

    #[test]
    fn foliage_upload_normalizes_sentinel_and_keeps_rg8_order() {
        let heights = vec![0; 259 * 259];
        let weights = vec![0; 257 * 257 * 4];
        let normals = vec![[0., 1., 0.]; 257 * 257];
        let mut map = vec![[255, 200]; 256 * 256];
        map[0] = [7, 180];
        map[255] = [3, 99];
        let data = TerrainChunkData {
            heights_q: &heights,
            palette: [255; 8],
            weights: [&weights, &weights],
            foliage: &map,
        };
        let layout = terrain::terrain_staging_layout();
        let mut packed = vec![0; layout.chunk_stride];
        pack_terrain_chunk(&mut packed, layout, &data, 0, &normals);
        assert_eq!(
            &packed[layout.foliage..layout.foliage + 4],
            &[7, 180, 255, 0]
        );
        assert_eq!(
            &packed[layout.foliage + 510..layout.foliage + 512],
            &[3, 99]
        );
        assert_eq!(layout.foliage % 4, 0);
        assert_eq!(layout.chunk_stride - layout.foliage, 128 * 1024);
    }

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

    #[test]
    fn visible_terrain_instances_are_contiguous_in_at_most_five_groups() {
        let patch = |coord, level, kind, x0, z0, side| terrain::TerrainPatch {
            coord,
            level,
            kind,
            x0,
            z0,
            side,
            edge_modes: 0,
        };
        // Input order is shuffled: group 4 (quarter 3) first, full patch last.
        let visible = [
            patch(
                [0, 0],
                2,
                terrain::TerrainPatchKind::Quarter(3),
                224,
                224,
                32,
            ),
            patch(
                [0, 0],
                2,
                terrain::TerrainPatchKind::Quarter(3),
                192,
                192,
                32,
            ),
            patch([0, 0], 1, terrain::TerrainPatchKind::Quarter(0), 0, 0, 16),
            patch([1, 0], 4, terrain::TerrainPatchKind::Full, 256, 0, 256),
        ];
        let ranges = visible_patch_group_ranges(&visible, 0).unwrap();
        assert_eq!(ranges, [(0, 1), (1, 1), (2, 0), (2, 0), (2, 2)]);

        let index_ranges: [TerrainIndexRange; 5] = std::array::from_fn(|group| TerrainIndexRange {
            first_index: group as u32 * 100,
            index_count: 6,
        });
        let mut draws = Vec::new();
        let mut records = Vec::new();
        append_visible_terrain_batches(
            &mut draws,
            vk::DescriptorSet::null(),
            &index_ranges,
            &visible,
            &mut records,
            |patch| {
                Ok(TerrainPatchGpu {
                    range: [patch.x0, patch.z0, patch.side as i32, patch.level.into()],
                    draw: [0; 4],
                })
            },
            TerrainPushConstants::default(),
        )
        .unwrap();

        // Records are grouped by patch group and keep input order inside each group.
        let packed_x0 = records
            .iter()
            .map(|record| record.range[0])
            .collect::<Vec<_>>();
        assert_eq!(packed_x0, [256, 0, 224, 192]);
        let batches = draws
            .iter()
            .map(|draw| (draw.first_index, draw.first_instance, draw.instance_count))
            .collect::<Vec<_>>();
        assert_eq!(batches, [(0, 0, 1), (100, 1, 1), (400, 2, 2)]);
    }

    #[test]
    fn terrain_normal_image_is_sampled_in_the_fragment_stage_only() {
        let normal_stages = terrain_image_binding(1).stage_flags;
        assert!(normal_stages.contains(vk::ShaderStageFlags::FRAGMENT));
        assert!(!normal_stages.contains(vk::ShaderStageFlags::VERTEX));
    }

    #[test]
    fn terrain_variation_projections_flag_selects_top_only_sampling() {
        assert_eq!(
            variation_projections_flag(TerrainVariationProjections::All),
            0.0
        );
        assert_eq!(
            variation_projections_flag(TerrainVariationProjections::TopOnly),
            1.0
        );
    }
}
