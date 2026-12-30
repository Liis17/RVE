//! GPU storage, upload publication and per-frame tables for terrain resources.

mod hierarchy;
use crate::terrain::{
    MAX_TERRAIN_LAYERS, TERRAIN_BORDERED_VERTICES, TERRAIN_CHUNK_CELLS, TERRAIN_FAR_VERTICES,
    TERRAIN_PALETTE_SLOTS, TerrainOrigin, validate_terrain_desc,
};
use crate::*;
pub use hierarchy::*;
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
    /// Anchor of `terrain::TerrainOrigin`; `w` selects the hierarchical grid.
    pub(crate) anchor: [i32; 4],
}

impl TerrainPushConstants {
    pub(crate) fn bytes(&self) -> &[u8] {
        debug_assert_eq!(size_of::<Self>(), 48);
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
    pub(crate) decal_list: Option<usize>,
    pub(crate) descriptor_set: vk::DescriptorSet,
    pub(crate) first_index: u32,
    pub(crate) index_count: u32,
    pub(crate) first_instance: u32,
    pub(crate) instance_count: u32,
    pub(crate) push_constants: TerrainPushConstants,
}

pub(crate) struct TerrainViewDraws {
    pub(crate) decals: decals::View,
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
            decals: Default::default(),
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

#[derive(Debug)]
pub(crate) struct TerrainChunk {
    heights_q: Vec<i32>,
    pub(crate) leaf_sources: Vec<terrain_foliage::Instance>,
    _foliage_masks: [[u64; 4]; 64],
    height_ranges: terrain::TerrainHeightPyramid,
    base: i32,
    table: terrain::TerrainChunkGpu,
}

/// The part of a terrain description that chunk preparation depends on. It needs no renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainChunkFormat {
    hierarchy_normal_step: Option<f64>,
    cell_size: f32,
    height_step: f32,
    layer_tiling: Vec<f32>,
    foliage_types: Vec<terrain_foliage::FoliageType>,
    leaf_ids: Vec<u8>,
}

impl TerrainChunkFormat {
    /// Takes the grid, layer tiling and foliage ids of `desc`.
    pub fn new(desc: &TerrainDesc<'_>) -> Self {
        Self {
            cell_size: desc.cell_size as f32,
            height_step: desc.height_step as f32,
            hierarchy_normal_step: None,
            layer_tiling: desc.layers.iter().map(|layer| layer.tiling).collect(),
            foliage_types: desc.foliage_types.clone(),
            leaf_ids: Vec::new(),
        }
    }

    /// CPU format for the opt-in path, with i32 halo samples outside the packed grid.
    pub fn for_hierarchy(desc: &TerrainDesc<'_>) -> Self {
        Self {
            hierarchy_normal_step: Some(desc.height_step),
            ..Self::new(desc)
        }
    }

    fn validate(&self, chunks: &[([i32; 2], TerrainChunkData<'_>)]) -> Result<(), RenderError> {
        terrain::validate_chunk_group_parts(
            self.layer_tiling.len(),
            self.height_step,
            self.hierarchy_normal_step.is_some(),
            chunks,
        )?;
        for (_, chunk) in chunks {
            terrain_foliage::validate_map(chunk.foliage, &self.foliage_types)?;
        }
        Ok(())
    }

    /// Chunk-table record without its array layer. Fails when a tile coordinate leaves the range
    /// the shader represents exactly.
    fn table_record(
        &self,
        coord: [i32; 2],
        [base, max_q]: [i32; 2],
        palette: &[u8; TERRAIN_PALETTE_SLOTS],
    ) -> Result<terrain::TerrainChunkGpu, RenderError> {
        let mut record = terrain::TerrainChunkGpu {
            base,
            palette: palette.map(u32::from),
            global_vertex_origin: coord.map(|axis| axis * TERRAIN_CHUNK_CELLS as i32),
            ..terrain::TerrainChunkGpu::default()
        };
        for (slot, layer_index) in palette.iter().copied().enumerate() {
            if layer_index == u8::MAX {
                continue;
            }
            let tiling = self.layer_tiling[layer_index as usize];
            let origin = terrain::terrain_tile_origin(
                coord,
                base,
                self.cell_size,
                f64::from(self.height_step),
                tiling,
            )
            .ok_or_else(|| {
                RenderError::InvalidTerrain("terrain tile origin exceeds shader range".to_owned())
            })?;
            terrain::terrain_tile_coordinate(
                origin,
                [
                    TERRAIN_CHUNK_CELLS as f32 * self.cell_size,
                    (max_q - base) as f32 * self.height_step,
                    TERRAIN_CHUNK_CELLS as f32 * self.cell_size,
                ],
                tiling,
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

/// A full chunk with everything the CPU can compute before publication: normals, height ranges,
/// foliage masks, tile origins and staging bytes. Build it on a worker thread; it needs no
/// renderer. Publish it with [`Renderer::set_prepared_terrain_chunks`].
#[derive(Debug)]
pub struct PreparedTerrainChunk {
    format: Arc<TerrainChunkFormat>,
    coord: [i32; 2],
    chunk: TerrainChunk,
    staging: Vec<u8>,
}

impl PreparedTerrainChunk {
    /// Validates and prepares one chunk of a terrain described by `format`.
    pub fn new(
        format: &Arc<TerrainChunkFormat>,
        coord: [i32; 2],
        chunk: &TerrainChunkData<'_>,
    ) -> Result<Self, RenderError> {
        format.validate(&[(coord, *chunk)])?;
        Self::from_valid(format, coord, chunk)
    }

    fn from_valid(
        format: &Arc<TerrainChunkFormat>,
        coord: [i32; 2],
        chunk: &TerrainChunkData<'_>,
    ) -> Result<Self, RenderError> {
        let [base, max_q] =
            terrain::chunk_height_span(chunk.heights_q, format.hierarchy_normal_step.is_some());
        let height_ranges = terrain::terrain_height_pyramid(chunk.heights_q).ok_or_else(|| {
            RenderError::InvalidTerrain("terrain chunk has no height ranges".to_owned())
        })?;
        let table = format.table_record(coord, [base, max_q], &chunk.palette)?;
        let normals = terrain::terrain_normals(
            chunk.heights_q,
            format.cell_size,
            format
                .hierarchy_normal_step
                .unwrap_or(f64::from(format.height_step)),
        )?;
        let layout = terrain::terrain_staging_layout();
        let mut staging = Vec::new();
        staging
            .try_reserve_exact(layout.chunk_stride)
            .map_err(|_| {
                RenderError::InvalidTerrain("terrain staging allocation failed".to_owned())
            })?;
        staging.resize(layout.chunk_stride, 0);
        pack_terrain_chunk(&mut staging, layout, chunk, base, &normals);
        let mut leaf_types = [None; 256];
        for ty in &format.foliage_types {
            if format.leaf_ids.contains(&ty.id) {
                leaf_types[ty.id as usize] = Some(ty);
            }
        }
        Ok(Self {
            format: format.clone(),
            coord,
            chunk: TerrainChunk {
                heights_q: chunk.heights_q.to_vec(),
                leaf_sources: terrain_foliage::leaf_sources(
                    coord,
                    *chunk,
                    &leaf_types,
                    format.cell_size,
                    format.height_step,
                ),
                _foliage_masks: terrain_foliage::tile_masks(chunk.foliage),
                height_ranges,
                base,
                table,
            },
            staging,
        })
    }

    /// Chunk coordinate.
    pub fn coord(&self) -> [i32; 2] {
        self.coord
    }

    /// Heap bytes held until publication.
    pub fn memory_bytes(&self) -> usize {
        self.staging
            .capacity()
            .saturating_add(
                self.chunk
                    .heights_q
                    .capacity()
                    .saturating_mul(size_of::<i32>()),
            )
            .saturating_add(
                self.chunk
                    .leaf_sources
                    .capacity()
                    .saturating_mul(size_of::<terrain_foliage::Instance>()),
            )
            .saturating_add(self.chunk.height_ranges.memory_bytes())
    }

    /// The X and Z normal components the shader reads at a chunk vertex, or `None` outside it.
    pub fn normal(&self, vertex: [usize; 2]) -> Option<[i8; 2]> {
        let extent = TERRAIN_CHUNK_EXTENT as usize;
        if vertex.into_iter().any(|axis| axis >= extent) {
            return None;
        }
        let offset = terrain::terrain_staging_layout().normals
            + (vertex[1] * extent + vertex[0]) * size_of::<[i8; 2]>();
        Some([self.staging[offset] as i8, self.staging[offset + 1] as i8])
    }
}

/// Coarse data of one chunk kept for selection and culling.
struct TerrainFarChunk {
    /// Index in the chunk table, after the records of the full slots.
    record: u32,
    base: i32,
    heights: Vec<u16>,
    height_ranges: terrain::TerrainHeightPyramid,
}

/// Permanent 65×65 arrays with every chunk of a streamed terrain.
struct TerrainFar {
    heights: DeviceImage,
    normals: DeviceImage,
    weights_0: DeviceImage,
    weights_1: DeviceImage,
    chunks: BTreeMap<[i32; 2], TerrainFarChunk>,
}

struct LayerArrays {
    images: [Arc<DeviceImage>; 3],
    formats: [vk::Format; 3],
    direct: [bool; 3],
    params: HostBuffer,
    size: [u32; 2],
    count: usize,
}

pub(crate) struct TerrainPreview {
    hierarchy_bytes: usize,
    _pool: OwnedDescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    arrays: LayerArrays,
    cards: Vec<(Vec<u8>, GpuMaterial)>,
    next: usize,
    ready: bool,
}

pub(crate) struct TerrainResource {
    _card_materials: Vec<(u8, GpuMaterial)>,
    scatter: BTreeMap<(usize, InstanceKey), terrain_foliage::gpu::ScatterBuffers>,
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
    _material_sampler: OwnedTerrainSampler,
    pub(crate) _chunk_sampler: OwnedTerrainSampler,
    _arrays: LayerArrays,
    preview: Option<Box<TerrainPreview>>,
    pub(crate) chunk_tables: Vec<HostBuffer>,
    pub(crate) patch_tables: Vec<GrowingBuffer>,
    chunk_table_bytes: Vec<u8>,
    pub(crate) cell_size: f32,
    pub(crate) height_step: f32,
    /// `cell_size` and `height_step` of the manifest for the anchor of a distant view.
    exact_steps: [f64; 2],
    pub(crate) lod_base_distance: f32,
    format: Arc<TerrainChunkFormat>,
    hierarchy: Option<Box<Hierarchy>>,
    far: Option<TerrainFar>,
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

    fn far_chunk(&self, coord: [i32; 2]) -> Option<&TerrainFarChunk> {
        self.far.as_ref()?.chunks.get(&coord)
    }

    /// True for a chunk that is drawn from its far record because it is not published.
    fn draws_far(&self, coord: [i32; 2]) -> bool {
        !self.chunks.contains_key(&coord) && self.far_chunk(coord).is_some()
    }

    /// Every drawn chunk in ascending order. Published chunks are a subset of the far ones.
    fn drawn_coordinates(&self) -> impl Iterator<Item = [i32; 2]> + '_ {
        let far = self.far.as_ref().map(|far| far.chunks.keys());
        let full = self.far.is_none().then(|| self.chunks.keys());
        far.into_iter()
            .flatten()
            .chain(full.into_iter().flatten())
            .copied()
    }

    fn heights(&self, coord: [i32; 2]) -> Option<terrain::TerrainHeights<'_>> {
        if let Some(chunk) = self.chunks.get(&coord) {
            return Some(terrain::TerrainHeights::Full(&chunk.heights_q));
        }
        self.far_chunk(coord)
            .map(|chunk| terrain::TerrainHeights::Far {
                base: chunk.base,
                heights: &chunk.heights,
            })
    }

    fn height_ranges(&self, coord: [i32; 2]) -> Option<&terrain::TerrainHeightPyramid> {
        self.chunks
            .get(&coord)
            .map(|chunk| &chunk.height_ranges)
            .or_else(|| self.far_chunk(coord).map(|chunk| &chunk.height_ranges))
    }

    /// Index of the chunk-table record a patch of this chunk reads.
    fn table_index(&self, coord: [i32; 2]) -> Result<u32, RenderError> {
        self.slots
            .active_slot(coord)
            .or_else(|| self.far_chunk(coord).map(|chunk| chunk.record))
            .ok_or(RenderError::InvalidState("terrain chunk slot отсутствует"))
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
    let chunk_slot = resource.table_index(patch.coord)?;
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
                decal_list: None,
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
        resource.drawn_coordinates(),
        selected_patches,
        pass.frustum,
        scratch.visible_chunks,
        scratch.visible_patches,
        |coord, patch| {
            terrain::terrain_patch_bounds(resource.height_ranges(coord)?, coord, patch, pass.view)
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
    origin: terrain::TerrainOrigin,
    resource: &TerrainResource,
    height_above_terrain: f32,
    shadow_index: usize,
) -> TerrainPushConstants {
    TerrainPushConstants {
        origin_cell_size: [
            origin.base[0],
            origin.base[1],
            origin.base[2],
            resource.cell_size,
        ],
        height_lod_camera_shadow: [
            resource.height_step,
            resource.lod_base_distance,
            height_above_terrain,
            shadow_index as f32,
        ],
        anchor: [origin.anchor[0], origin.anchor[1], origin.anchor[2], 0],
    }
}

fn preview_layer_fallback(direct: [bool; 3], step: usize) -> Option<TerrainPreviewStep> {
    (!direct[step % 3]).then_some(TerrainPreviewStep::DecodeLayer {
        layer: step / 3,
        role: TerrainArrayRole::ALL[step % 3],
    })
}

// Growth replaces the buffer for one frame slot. Even the hidden or still uploading
// material set must be rebound before the previous buffer is released.
fn patch_sets<T: Copy>(base: &[T], preview: Option<&[T]>, slot: usize) -> impl Iterator<Item = T> {
    std::iter::once(base[slot]).chain(preview.map(|sets| sets[slot]))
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
fn scatter_resource_actions<T, V: Copy + Ord>(
    buffers: &BTreeMap<(usize, V), T>,
    slot: usize,
    active: impl IntoIterator<Item = (V, bool)>,
) -> Vec<(V, terrain_foliage::gpu::ResourceAction)> {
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
        mut active_views: Active,
        slot: usize,
    ) -> Result<(), RenderError> {
        use terrain_foliage::gpu::{ResourceAction, ScatterBuffers};
        for index in 0..self.terrains.resources.len() {
            let Some(resource) = self.terrains.resources[index].as_ref() else {
                continue;
            };
            let active = active_views.remove(&index).unwrap_or_default();
            let mut actions = scatter_resource_actions(&resource.scatter, slot, active);
            let hierarchy = resource.hierarchy.is_some();
            if hierarchy {
                actions.sort_by_key(|(_, a)| !matches!(a, ResourceAction::Retire));
            }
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
                        // This frame slot's fence has completed. Hierarchies
                        // release its old keys before allocating replacements.
                        if !hierarchy {
                            self.retired
                                .retire(RetiredResource::Scatter(Box::new(buffers)), 0);
                        }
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
        self.prepare_terrain_geometry(sources, frame_slot, false)
    }
    pub(crate) fn prepare_terrain_geometry(
        &mut self,
        sources: &[TerrainFrameSource<'_, '_>],
        frame_slot: usize,
        capture: bool,
    ) -> Result<Vec<TerrainViewDraws>, RenderError> {
        let PreparedCuts { cuts, active, keys } =
            prepare_cuts(&mut self.terrains.resources, sources, capture)?;
        if !capture {
            self.prepare_scatter_resources(active, frame_slot)?;
        }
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
        for (source, instances) in sources.iter().zip(keys) {
            let mut view_draws = TerrainViewDraws::new(self)?;
            let mut plan = decals::Plan::new(self, source);
            view_draws
                .directional_shadows
                .resize_with(source.frame.shadow_cascades.len(), Vec::new);
            view_draws
                .local_shadows
                .resize_with(source.local_shadow_matrices.len(), Vec::new);
            for (terrain_frame, instance_key) in source.frame.terrains.iter().zip(instances) {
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
                let Some(terrain_origin) = terrain::TerrainOrigin::new(
                    terrain_frame.origin,
                    source.frame.origin,
                    source.frame.camera.position,
                    resource.exact_steps[0],
                    resource.exact_steps[1],
                ) else {
                    continue;
                };
                let preview = resource
                    .preview
                    .as_ref()
                    .filter(|p| p.ready && terrain_frame.compressed_preview);
                used_resources[resource_index] = true;
                let selection = cuts.get(&(resource_index, instance_key));
                if !capture && let Some(buffers) = resource.scatter.get(&(frame_slot, instance_key))
                {
                    buffers._card.update_wind(
                        &resource.foliage_types,
                        source.frame.wind,
                        source.frame.scene_time,
                        if resource
                            .hierarchy
                            .as_ref()
                            .is_some_and(|h| !h.history.contains_key(&instance_key))
                        {
                            FoliageSnapshot {
                                wind: source.frame.wind,
                                time: source.frame.scene_time,
                                ..source.previous_foliage
                            }
                        } else {
                            source.previous_foliage
                        },
                        source.frame.origin,
                    )?;
                    let chunks: Vec<_> = resource
                        .chunks
                        .iter()
                        .filter(|(coord, _)| {
                            selection.is_none_or(|(cut, _)| cut.full.contains(*coord))
                        })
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
                        terrain_origin,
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
                        let TerrainOrigin { base, anchor } = terrain_origin;
                        let eye = source.frame.camera.position;
                        let push = terrain_foliage::scatter::PushConstants {
                            origin_cell: [base[0], base[1], base[2], resource.cell_size],
                            eye_step: [eye[0], eye[1], eye[2], resource.height_step],
                            counts: [
                                tiles.len() as u32,
                                anchor[0] as u32,
                                anchor[1] as u32,
                                anchor[2] as u32,
                            ],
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
                            let material = match preview {
                                Some(p) => p
                                    .cards
                                    .iter()
                                    .find(|(ids, _)| ids.contains(&ty.id))
                                    .map(|(_, m)| m),
                                None => resource
                                    ._card_materials
                                    .iter()
                                    .find(|(id, _)| *id == ty.id)
                                    .map(|(_, m)| m),
                            };
                            let Some(material) = material else {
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

                if let Some((cut, view)) = selection {
                    let mut ctx = DrawContext {
                        material_set: preview
                            .map_or(resource.descriptor_set(frame_slot), |p| p.sets[frame_slot]),
                        resource,
                        slot: frame_slot,
                        view: *view,
                        blocks: &cut.blocks,
                        records: &mut patch_records[resource_index],
                    };
                    let vp = multiply_4x4(source.frame.camera.projection, source.frame.camera.view);
                    ctx.append(
                        &mut view_draws.scene,
                        Frustum::from_view_projection_with_padding(vp, source.culling_padding),
                        0,
                        |bounds| {
                            if plan.active() {
                                plan.list(terrain_frame.layer, Some((IDENTITY_MATRIX, bounds)))
                            } else {
                                None
                            }
                        },
                    )?;
                    if terrain_frame.casts_shadow {
                        for (i, matrix) in source.frame.shadow_cascades.iter().enumerate() {
                            ctx.append(
                                &mut view_draws.directional_shadows[i],
                                Frustum::from_view_projection(*matrix),
                                i,
                                |_| None,
                            )?;
                        }
                        for (i, matrix) in source.local_shadow_matrices.iter().enumerate() {
                            ctx.append(
                                &mut view_draws.local_shadows[i],
                                Frustum::from_view_projection(*matrix),
                                i,
                                |_| None,
                            )?;
                        }
                    }
                    continue;
                }
                if resource.chunks.is_empty() && resource.far.is_none() {
                    continue;
                }

                let height_above_terrain = terrain::terrain_height_under_camera(
                    resource
                        .drawn_coordinates()
                        .filter_map(|coord| Some((coord, resource.heights(coord)?))),
                    source.frame.camera.position,
                    terrain_origin,
                    resource.cell_size,
                    resource.height_step,
                )
                .map_or(0.0, |height| {
                    (source.frame.camera.position[1] - height).max(0.0)
                });
                let terrain_view = terrain::TerrainView {
                    camera: source.frame.camera.position,
                    origin: terrain_origin,
                    cell_size: resource.cell_size,
                    lod_base_distance: resource.lod_base_distance,
                    height_step: resource.height_step,
                    height_above_terrain,
                };
                terrain::prepare_terrain_patches(
                    resource.drawn_coordinates().map(|coord| {
                        terrain::TerrainChunkLod::new(coord, |coord| resource.draws_far(coord))
                    }),
                    terrain_view,
                    selected_patches,
                );
                if selected_patches.is_empty() {
                    continue;
                }
                let descriptor_set =
                    preview.map_or(resource.descriptor_set(frame_slot), |p| p.sets[frame_slot]);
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
                let start = view_draws.scene.len();
                append_culled_terrain_batches(
                    &mut view_draws.scene,
                    pass(
                        Frustum::from_view_projection_with_padding(
                            view_projection,
                            source.culling_padding,
                        ),
                        terrain_push_constants(terrain_origin, resource, height_above_terrain, 0),
                    ),
                    &index_ranges,
                    resource,
                    selected_patches,
                    &mut scratch,
                )?;

                if plan.active() {
                    // Match the index-range grouping of the patch table without changing firstInstance.
                    let batches = view_draws.scene.split_off(start);
                    for batch in batches {
                        let mut run = batch;
                        run.instance_count = 0;
                        for &patch in scratch.visible_patches.iter().filter(|p| {
                            index_ranges[patch_range_index(**p)].first_index == batch.first_index
                        }) {
                            let bounds = resource.height_ranges(patch.coord).and_then(|ranges| {
                                terrain::terrain_patch_bounds(
                                    ranges,
                                    patch.coord,
                                    patch,
                                    terrain_view,
                                )
                            });
                            let list = plan
                                .list(terrain_frame.layer, bounds.map(|b| (IDENTITY_MATRIX, b)));
                            if run.instance_count > 0 && run.decal_list != list {
                                view_draws.scene.push(run);
                                run.first_instance += run.instance_count;
                                run.instance_count = 0;
                            }
                            run.decal_list = list;
                            run.instance_count += 1;
                        }
                        debug_assert_eq!(
                            run.first_instance + run.instance_count,
                            batch.first_instance + batch.instance_count
                        );
                        view_draws.scene.push(run);
                    }
                }
                if terrain_frame.casts_shadow {
                    for (cascade, matrix) in source.frame.shadow_cascades.iter().enumerate() {
                        append_culled_terrain_batches(
                            &mut view_draws.directional_shadows[cascade],
                            pass(
                                Frustum::from_view_projection(*matrix),
                                terrain_push_constants(
                                    terrain_origin,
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
                                    terrain_origin,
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
            if plan.active() {
                let terrain = view_draws.scene.iter().any(|b| b.decal_list.is_some());
                view_draws.decals =
                    match self.prepare_decals(plan, terrain, frame_slot, source.frame) {
                        Ok(view) => view,
                        Err(e @ RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST)) => {
                            return Err(e);
                        }
                        Err(e) if capture => return Err(e),
                        Err(e) => {
                            log::warn!("Skipping decals for this view: {e}");
                            Default::default()
                        }
                    };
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
            if let Some(h) = &resource.hierarchy {
                for page in h.pages.values() {
                    let offset =
                        (h.full_slots + page.table.layer as usize) * TERRAIN_CHUNK_TABLE_ENTRY_SIZE;
                    resource.chunk_table_bytes[offset..offset + TERRAIN_CHUNK_TABLE_ENTRY_SIZE]
                        .copy_from_slice(bytemuck_bytes(std::slice::from_ref(&page.table)));
                }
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
                for set in patch_sets(
                    &resource.descriptor_sets,
                    resource.preview.as_ref().map(|p| p.sets.as_slice()),
                    frame_slot,
                )
                .chain(resource.hierarchy.iter().map(|h| h.set(frame_slot)))
                {
                    write_terrain_patch_table_descriptor(&device, set, buffer);
                }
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
            terrain_image_binding(12),
            terrain_image_binding(13),
            terrain_image_binding(14),
            terrain_image_binding(15),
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
        self.create_terrain_resource(desc, None)
    }

    fn create_terrain_resource(
        &mut self,
        desc: &TerrainDesc<'_>,
        hierarchy: Option<TerrainHierarchyConfig>,
    ) -> Result<TerrainId, RenderError> {
        validate_terrain_desc(desc)?;
        let hierarchy = hierarchy
            .map(|config| self.allocate_hierarchy(desc, config))
            .transpose()?;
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
        let mut format = if hierarchy.is_some() {
            TerrainChunkFormat::for_hierarchy(desc)
        } else {
            TerrainChunkFormat::new(desc)
        };
        for ty in &desc.foliage_types {
            if ty
                .mesh_parts
                .iter()
                .any(|(mesh, _)| mesh.and_then(|id| self.leaf_source(id)).is_some())
            {
                format.leaf_ids.push(ty.id);
            }
        }
        let format = Arc::new(format);
        let mut table = vec![
            terrain::TerrainChunkGpu::default();
            desc.chunk_capacity as usize
                + hierarchy
                    .as_ref()
                    .map_or(desc.far_chunks.len(), |h| h.config.budget.slots
                        as usize)
        ];
        let far =
            self.create_terrain_far(desc, &format, &mut table[desc.chunk_capacity as usize..])?;

        let arrays = self.create_layer_arrays(desc)?;
        let mut max_upload_serial = 0;
        for (index, layer) in desc.layers.iter().enumerate() {
            if let Some(cooked) = layer.cooked {
                for role in TerrainArrayRole::ALL {
                    let fallback = (!arrays.direct[role as usize])
                        .then(|| cooked.decode_slice(role, layer.normal))
                        .transpose()?;
                    max_upload_serial = self.upload_layer_slice(
                        &arrays,
                        layer,
                        index as u32,
                        role,
                        fallback.as_deref(),
                        hierarchy.as_ref().map(|h| h.config.budget.staging_bytes),
                    )?;
                }
                continue;
            }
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
                &arrays.images[0],
                index as u32,
                layer_size,
                layer.albedo,
                TerrainArrayRole::Albedo,
            )?;
            self.upload_terrain_layer(
                &arrays.images[1],
                index as u32,
                layer_size,
                normal_chain.data(),
                TerrainArrayRole::Normal,
            )?;
            self.upload_terrain_layer(
                &arrays.images[2],
                index as u32,
                layer_size,
                height,
                TerrainArrayRole::Height,
            )?;
        }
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
                bytemuck_bytes(&table),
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
        let (descriptor_pool, descriptor_sets) = self.layer_sets(
            &arrays,
            [
                &chunk_heights,
                &chunk_normals,
                &chunk_weights_0,
                &chunk_weights_1,
            ],
            hierarchy.as_ref().map(|h| &h.images).or(far.as_ref()),
            &material_sampler,
            &chunk_sampler,
            &chunk_tables,
            &patch_tables,
        )?;
        let hierarchy = hierarchy
            .map(|mut h| {
                let (pool, sets) = self.layer_sets(
                    &arrays,
                    [
                        &chunk_heights,
                        &chunk_normals,
                        &chunk_weights_0,
                        &chunk_weights_1,
                    ],
                    Some(&h.images),
                    &material_sampler,
                    &chunk_sampler,
                    &chunk_tables,
                    &patch_tables,
                )?;
                for &set in &sets {
                    let info = [vk::DescriptorImageInfo::default()
                        .image_view(h.color.view)
                        .image_layout(vk::ImageLayout::GENERAL)];
                    let write = [vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(14)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&info)];
                    // SAFETY: fresh compatible descriptor, before the first submission.
                    unsafe { device.update_descriptor_sets(&write, &[]) };
                }
                h.descriptors = Some((pool, sets));
                Ok::<_, RenderError>(Box::new(h))
            })
            .transpose()?;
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
            _material_sampler: material_sampler,
            _chunk_sampler: chunk_sampler,
            _arrays: arrays,
            preview: None,
            chunk_tables,
            patch_tables,
            chunk_table_bytes: vec![
                0;
                hierarchy
                    .as_ref()
                    .map_or(desc.chunk_capacity as usize, |_| table.len())
                    * TERRAIN_CHUNK_TABLE_ENTRY_SIZE
            ],
            cell_size: desc.cell_size as f32,
            height_step: desc.height_step as f32,
            exact_steps: [desc.cell_size, desc.height_step],
            lod_base_distance: desc.lod_base_distance,
            format,
            hierarchy,
            far,
            chunks: BTreeMap::new(),
            slots: terrain::TerrainSlotPool::new(desc.chunk_capacity),
            max_upload_serial,
            last_read_frame_serial: 0,
        };
        self.terrains.resources.push(Some(resource));
        Ok(TerrainId(self.terrains.resources.len() - 1))
    }

    fn terrain_layer_formats(
        &self,
        desc: &TerrainDesc<'_>,
    ) -> Result<([vk::Format; 3], [bool; 3]), RenderError> {
        let [w, h] = desc.layers[0].size;
        let levels = mip_level_count(w, h);
        let layer_count = desc.layers.len() as u32;
        let cooked = desc.layers[0].cooked;
        let bc5 = cooked.is_some_and(|m| m.normal.is_some());
        let mut formats = [
            vk::Format::R8G8B8A8_SRGB,
            vk::Format::R8G8B8A8_UNORM,
            vk::Format::R8_UNORM,
        ];
        let mut direct = [false; 3];
        if cooked.is_some() {
            for (i, format) in [
                vk::Format::BC7_SRGB_BLOCK,
                vk::Format::BC5_UNORM_BLOCK,
                vk::Format::BC4_UNORM_BLOCK,
            ]
            .into_iter()
            .enumerate()
            {
                if (i != 1 || bc5)
                    && self.supports_sampled_array(format, w, h, levels, layer_count)?
                {
                    direct[i] = true;
                    formats[i] = format;
                } else if !self.supports_sampled_array(formats[i], w, h, levels, layer_count)? {
                    return Err(RenderError::Unsupported(format!(
                        "unsupported terrain array fallback {:?}",
                        formats[i]
                    )));
                }
            }
        }
        Ok((formats, direct))
    }

    fn create_layer_arrays(&self, desc: &TerrainDesc<'_>) -> Result<LayerArrays, RenderError> {
        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        let layer_size = desc.layers[0].size;
        let [w, h] = layer_size;
        let layer_count = desc.layers.len() as u32;
        let levels = mip_level_count(w, h);
        let cooked = desc.layers[0].cooked;
        let bc5 = cooked.is_some_and(|m| m.normal.is_some());
        let (formats, direct) = self.terrain_layer_formats(desc)?;
        engine_assets::lit::terrain_map_bytes(layer_size, desc.layers.len(), direct)
            .map_err(RenderError::InvalidTerrain)?;
        let create = |i: usize| {
            let mut usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
            if cooked.is_none() && i != 1 {
                usage |= vk::ImageUsageFlags::TRANSFER_SRC
            }
            DeviceImage::new_array_without_layer_views(
                &instance,
                &device,
                self.physical_device,
                vk::Extent2D {
                    width: w,
                    height: h,
                },
                formats[i],
                usage,
                color_mip_subresource_range(0, levels),
                layer_count,
            )
            .map(Arc::new)
        };
        let images = [create(0)?, create(1)?, create(2)?];
        let mut layer_infos = Vec::new();
        for layer in desc.layers {
            let (height, mean_albedo) = if let Some(c) = layer.cooked {
                (c.has_height, c.mean)
            } else {
                (
                    layer.height.is_some(),
                    terrain::average_srgb_rgba8(layer.albedo)?,
                )
            };
            layer_infos.push(TerrainLayerInfo {
                tiling: layer.tiling,
                roughness: layer.roughness,
                variation: layer.variation,
                height,
                mean_albedo,
            });
        }
        let header = TerrainParamsHeader {
            values: [
                desc.height_blend_depth,
                desc.triplanar_threshold,
                if bc5 {
                    -(layer_count as f32)
                } else {
                    layer_count as f32
                },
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
        Ok(LayerArrays {
            images,
            formats,
            direct,
            params: layer_params,
            size: layer_size,
            count: desc.layers.len(),
        })
    }

    fn upload_layer_slice(
        &mut self,
        arrays: &LayerArrays,
        layer: &TerrainLayerDesc<'_>,
        index: u32,
        role: TerrainArrayRole,
        decoded: Option<&[u8]>,
        staging_limit: Option<usize>,
    ) -> Result<u64, RenderError> {
        let c = layer
            .cooked
            .ok_or_else(|| RenderError::InvalidTerrain("missing terrain chains".into()))?;
        let bytes = if arrays.direct[role as usize] {
            c.chain(role)
                .ok_or_else(|| RenderError::InvalidTerrain("missing compressed layer".into()))?
                .blocks()
        } else {
            decoded.ok_or_else(|| RenderError::InvalidTerrain("missing fallback chain".into()))?
        };
        self.upload_array_mips(
            &arrays.images[role as usize],
            index,
            arrays.formats[role as usize],
            arrays.size,
            bytes,
            staging_limit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn layer_sets(
        &self,
        arrays: &LayerArrays,
        chunks: [&DeviceImage; 4],
        far: Option<&TerrainFar>,
        material_sampler: &OwnedTerrainSampler,
        chunk_sampler: &OwnedTerrainSampler,
        chunk_tables: &[HostBuffer],
        patch_tables: &[GrowingBuffer],
    ) -> Result<(OwnedDescriptorPool, Vec<vk::DescriptorSet>), RenderError> {
        let device = self.device()?;
        let set_layout = self.terrains.set_layout.ok_or(RenderError::InvalidState(
            "terrain descriptor layout отсутствует",
        ))?;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(11 * FRAMES_IN_FLIGHT as u32),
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
        let descriptor_pool = OwnedDescriptorPool::new(device, &pool_info)?;
        let layouts = [set_layout; FRAMES_IN_FLIGHT];
        let allocate = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool.handle)
            .set_layouts(&layouts);
        let descriptor_sets = unsafe { device.allocate_descriptor_sets(&allocate) }?;
        let images = [
            (chunks[0], vk::ImageLayout::GENERAL),
            (chunks[1], vk::ImageLayout::GENERAL),
            (chunks[2], vk::ImageLayout::GENERAL),
            (chunks[3], vk::ImageLayout::GENERAL),
            (
                arrays.images[0].as_ref(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
            (
                arrays.images[1].as_ref(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
            (
                arrays.images[2].as_ref(),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
        ];
        // Without far data no record sets `far`, so the bindings only need compatible images.
        let far_images = match far {
            Some(far) => [&far.heights, &far.normals, &far.weights_0, &far.weights_1],
            None => [chunks[0], chunks[1], chunks[2], chunks[3]],
        };
        for (frame_slot, set) in descriptor_sets.iter().copied().enumerate() {
            self.write_terrain_set(
                set,
                &images,
                material_sampler.handle,
                chunk_sampler.handle,
                &arrays.params,
                &chunk_tables[frame_slot],
                patch_tables[frame_slot]
                    .buffer
                    .as_ref()
                    .expect("patch table initialized"),
            )?;
            for (binding, image) in (12..).zip(far_images) {
                let info = [vk::DescriptorImageInfo::default()
                    .image_view(image.view)
                    .image_layout(vk::ImageLayout::GENERAL)];
                let write = [vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&info)];
                unsafe { device.update_descriptor_sets(&write, &[]) };
            }
        }
        Ok((descriptor_pool, descriptor_sets))
    }

    pub fn clear_terrain_preview(&mut self, id: TerrainId) -> Result<(), RenderError> {
        let r = self.terrain_resource_mut(id)?;
        if let Some(old) = r.preview.take() {
            let serial = r.max_upload_serial;
            self.retired
                .retire(RetiredResource::TerrainPreview(old), serial);
        }
        Ok(())
    }

    /// One array slice or card per editor frame. The original sets remain available to Game.
    pub fn advance_terrain_preview(
        &mut self,
        id: TerrainId,
        desc: &TerrainDesc<'_>,
        cards: &[(Vec<u8>, engine_assets::lit::LitTexture)],
        decoded: Option<&[u8]>,
    ) -> Result<TerrainPreviewStep, RenderError> {
        validate_terrain_desc(desc)?;
        let r = self.terrain_resource(id)?;
        let staging = r.hierarchy.as_ref().map(|h| h.config.budget.staging_bytes);
        if let Some(h) = &r.hierarchy {
            h.config.validate_materials(desc)?;
            if !desc
                .layers
                .iter()
                .map(|l| l.tiling)
                .eq(r.format.layer_tiling.iter().copied())
            {
                return Err(RenderError::InvalidTerrain(
                    "preview tiling differs from the immutable hierarchy".into(),
                ));
            }
        }
        if desc.layers[0].cooked.is_none()
            || desc.layers.len() != r._arrays.count
            || desc.layers[0].size != r._arrays.size
        {
            return Err(RenderError::InvalidTerrain(
                "preview layer layout changed".into(),
            ));
        }
        let mut preview = if let Some(p) = self.terrain_resource_mut(id)?.preview.take() {
            p
        } else {
            let r = self.terrain_resource(id)?;
            let hierarchy_bytes = if let Some(h) = &r.hierarchy {
                let (_, direct) = self.terrain_layer_formats(desc)?;
                let maps = engine_assets::lit::terrain_map_bytes(
                    desc.layers[0].size,
                    desc.layers.len(),
                    direct,
                )
                .map_err(RenderError::InvalidTerrain)?;
                let mut extra = maps
                    + TERRAIN_LAYER_PARAMS_HEADER_SIZE
                    + MAX_TERRAIN_LAYERS * size_of::<terrain::TerrainLayerGpu>();
                for (_, t) in cards {
                    let (w, h) = (t.width(), t.height());
                    let fallback = (0..mip_level_count(w, h))
                        .map(|i| (w >> i).max(1) as usize * (h >> i).max(1) as usize * 4)
                        .sum::<usize>();
                    extra = extra.saturating_add(fallback.max(t.blocks().len()));
                }
                if extra > h.config.budget.gpu_bytes.saturating_sub(h.usage.gpu_bytes)
                    || extra
                        > TerrainHierarchyBudget::default()
                            .gpu_bytes
                            .saturating_sub(self.hierarchy_memory())
                {
                    return Err(RenderError::InvalidTerrain(
                        "compressed preview exceeds terrain hierarchy budget".into(),
                    ));
                }
                extra
            } else {
                0
            };
            let arrays = self.create_layer_arrays(desc)?;
            let (pool, sets) = self.layer_sets(
                &arrays,
                [
                    &r.chunk_heights,
                    &r.chunk_normals,
                    &r.chunk_weights_0,
                    &r.chunk_weights_1,
                ],
                r.hierarchy.as_ref().map(|h| &h.images).or(r.far.as_ref()),
                &r._material_sampler,
                &r._chunk_sampler,
                &r.chunk_tables,
                &r.patch_tables,
            )?;
            Box::new(TerrainPreview {
                hierarchy_bytes,
                _pool: pool,
                sets,
                arrays,
                cards: vec![],
                next: 0,
                ready: false,
            })
        };
        let steps = desc.layers.len() * 3;
        let result = (|| {
            if !preview.ready {
                let n = preview.next;
                if n < steps {
                    if decoded.is_none()
                        && let Some(request) = preview_layer_fallback(preview.arrays.direct, n)
                    {
                        return Ok(request);
                    }
                    let serial = self.upload_layer_slice(
                        &preview.arrays,
                        &desc.layers[n / 3],
                        (n / 3) as u32,
                        TerrainArrayRole::ALL[n % 3],
                        decoded,
                        staging,
                    )?;
                    self.terrain_resource_mut(id)?.max_upload_serial = serial;
                } else if let Some((types, t)) = cards.get(n - steps) {
                    let (w, h) = (t.width(), t.height());
                    let texture = if let Some(rgba) = decoded {
                        self.create_color_texture_from_mips(w, h, rgba)?
                    } else if self.supports_sampled_array(
                        vk::Format::BC7_SRGB_BLOCK,
                        w,
                        h,
                        mip_level_count(w, h),
                        1,
                    )? {
                        self.create_lit_texture(t)?
                    } else {
                        return Ok(TerrainPreviewStep::DecodeCard(n - steps));
                    };
                    let material = self.upload_material(&Material {
                        base_color_texture: Some(texture),
                        double_sided: true,
                        ..Default::default()
                    });
                    self.destroy_texture(texture)?;
                    preview.cards.push((types.clone(), material?));
                }
                preview.next += 1;
                preview.ready = preview.next >= steps + cards.len();
            }
            Ok(if preview.ready {
                TerrainPreviewStep::Complete
            } else {
                TerrainPreviewStep::Uploaded
            })
        })();
        // Keep ownership across every failure, including partially uploaded
        // arrays. The normal clear path observes both frame and upload fences.
        self.terrain_resource_mut(id)?.preview = Some(preview);
        if result.is_err() {
            self.clear_terrain_preview(id)?;
        }
        result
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
        // IDs are never reused. Release the potentially large CPU scratch
        // immediately, while submitted GPU buffers remain retired by serial.
        if let Some(records) = self.terrains.patch_records.get_mut(id.0) {
            *records = Vec::new();
        }
        self.retired
            .retire(RetiredResource::Terrain(id, Box::new(terrain)), serial);
        Ok(())
    }

    /// CPU preparation format including the foliage types that emit falling leaves.
    pub fn terrain_chunk_format(
        &self,
        id: TerrainId,
    ) -> Result<Arc<TerrainChunkFormat>, RenderError> {
        Ok(self.terrain_resource(id)?.format.clone())
    }

    /// Returns reusable chunk slots after reclaiming completed frame/upload work.
    pub fn terrain_free_chunk_slots(&mut self, id: TerrainId) -> Result<usize, RenderError> {
        let frame = self.completed_frame_generation;
        let upload = self.completed_upload_serial;
        let terrain = self.terrain_resource_mut(id)?;
        terrain.require_legacy_publication()?;
        Ok(terrain.slots.free_after_reclaim(frame, upload))
    }

    pub fn set_terrain_chunks(
        &mut self,
        id: TerrainId,
        chunks: &[([i32; 2], TerrainChunkData<'_>)],
    ) -> Result<(), RenderError> {
        let chunks = self.prepare_terrain_chunks(id, chunks)?;
        self.upload_terrain_chunk_group(id, chunks, &[])
    }

    /// Publishes chunks prepared by [`PreparedTerrainChunk::new`]. The group is atomic like in
    /// [`Renderer::set_terrain_chunks`], but the call only copies bytes and records uploads.
    pub fn set_prepared_terrain_chunks(
        &mut self,
        id: TerrainId,
        chunks: Vec<PreparedTerrainChunk>,
    ) -> Result<(), RenderError> {
        let resource = self.terrain_resource(id)?;
        resource.require_legacy_publication()?;
        let format = &resource.format;
        if chunks
            .iter()
            .any(|chunk| !Arc::ptr_eq(&chunk.format, format) && chunk.format != *format)
        {
            return Err(RenderError::InvalidTerrain(
                "prepared chunk belongs to another terrain description".to_owned(),
            ));
        }
        self.upload_terrain_chunk_group(id, chunks, &[])
    }

    fn prepare_terrain_chunks(
        &self,
        id: TerrainId,
        chunks: &[([i32; 2], TerrainChunkData<'_>)],
    ) -> Result<Vec<PreparedTerrainChunk>, RenderError> {
        let resource = self.terrain_resource(id)?;
        resource.require_legacy_publication()?;
        let format = &resource.format;
        format.validate(chunks)?;
        chunks
            .iter()
            .map(|(coord, chunk)| PreparedTerrainChunk::from_valid(format, *coord, chunk))
            .collect()
    }

    pub fn remove_terrain_chunks(
        &mut self,
        id: TerrainId,
        coordinates: &[[i32; 2]],
        replacements: &[([i32; 2], TerrainChunkData<'_>)],
    ) -> Result<(), RenderError> {
        let replacements = self.prepare_terrain_chunks(id, replacements)?;
        self.upload_terrain_chunk_group(id, replacements, coordinates)
    }

    fn upload_terrain_chunk_group(
        &mut self,
        id: TerrainId,
        chunks: Vec<PreparedTerrainChunk>,
        removals: &[[i32; 2]],
    ) -> Result<(), RenderError> {
        let coordinates = chunks.iter().map(|chunk| chunk.coord).collect::<Vec<_>>();
        terrain::validate_unique_coordinates(&coordinates)?;
        terrain::validate_unique_coordinates(removals)?;
        {
            let terrain = self.terrain_resource(id)?;
            if terrain.far.is_some()
                && coordinates
                    .iter()
                    .any(|coord| terrain.far_chunk(*coord).is_none())
            {
                return Err(RenderError::InvalidTerrain(
                    "published chunk has no far record".to_owned(),
                ));
            }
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
        let staging = &self
            .pending_upload
            .as_ref()
            .ok_or(RenderError::InvalidState("upload batch отсутствует"))?
            .staging;
        for (index, chunk) in chunks.iter().enumerate() {
            staging.write_at(base_offset + index * layout.chunk_stride, &chunk.staging)?;
        }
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
        batch.cursor = end;
        resource.max_upload_serial = resource.max_upload_serial.max(serial);
        for coord in removals {
            resource.chunks.remove(coord);
        }
        for prepared in chunks {
            resource.chunks.insert(prepared.coord, prepared.chunk);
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

    /// Uploads the far arrays and fills their chunk-table records. Nothing changes them later.
    fn create_terrain_far(
        &self,
        desc: &TerrainDesc<'_>,
        format: &TerrainChunkFormat,
        records: &mut [terrain::TerrainChunkGpu],
    ) -> Result<Option<TerrainFar>, RenderError> {
        if desc.far_chunks.is_empty() {
            return Ok(None);
        }
        let mut chunks = BTreeMap::new();
        for (index, (chunk, record)) in desc.far_chunks.iter().zip(records).enumerate() {
            let height_ranges = terrain::terrain_far_height_pyramid(chunk.base, chunk.heights)
                .ok_or(RenderError::InvalidState(
                    "far chunk heights не прошли проверку",
                ))?;
            let max = chunk.heights.iter().copied().max().unwrap_or(0);
            *record = format.table_record(
                chunk.coord,
                [chunk.base, chunk.base + i32::from(max)],
                &chunk.palette,
            )?;
            record.layer = index as u32;
            record.far = 1;
            chunks.insert(
                chunk.coord,
                TerrainFarChunk {
                    record: desc.chunk_capacity + index as u32,
                    base: chunk.base,
                    heights: chunk.heights.to_vec(),
                    height_ranges,
                },
            );
        }
        let layers = desc.far_chunks.len() as u32;
        let extent = vk::Extent2D {
            width: TERRAIN_FAR_VERTICES as u32,
            height: TERRAIN_FAR_VERTICES as u32,
        };
        let image = |format| {
            DeviceImage::new_array_without_layer_views(
                self.instance()?,
                self.device()?,
                self.physical_device,
                extent,
                format,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                color_mip_subresource_range(0, 1),
                layers,
            )
        };
        let far = TerrainFar {
            heights: image(vk::Format::R16_UINT)?,
            normals: image(vk::Format::R8G8_SNORM)?,
            weights_0: image(vk::Format::R8G8B8A8_UNORM)?,
            weights_1: image(vk::Format::R8G8B8A8_UNORM)?,
            chunks,
        };
        let (bytes, offsets) = pack_far_chunks(desc.far_chunks);
        let device = self.device()?;
        let staging = HostBuffer::new(
            self.instance()?,
            device,
            self.physical_device,
            vk::BufferUsageFlags::TRANSFER_SRC,
            &bytes,
        )?;
        let images = [&far.heights, &far.normals, &far.weights_0, &far.weights_1];
        self.submit_once(|command_buffer| {
            let range = color_mip_subresource_range(0, 1).layer_count(layers);
            for (image, offset) in images.into_iter().zip(offsets) {
                pipeline_barrier(
                    device,
                    command_buffer,
                    texture_image_barrier(
                        image.image,
                        range,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::GENERAL,
                        vk::PipelineStageFlags2::NONE,
                        vk::AccessFlags2::NONE,
                        vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_WRITE,
                    ),
                );
                let region = [vk::BufferImageCopy::default()
                    .buffer_offset(offset as u64)
                    .image_subresource(color_subresource_layers().layer_count(layers))
                    .image_extent(vk::Extent3D {
                        width: extent.width,
                        height: extent.height,
                        depth: 1,
                    })];
                unsafe {
                    device.cmd_copy_buffer_to_image(
                        command_buffer,
                        staging.buffer,
                        image.image,
                        vk::ImageLayout::GENERAL,
                        &region,
                    )
                };
                pipeline_barrier(
                    device,
                    command_buffer,
                    texture_image_barrier(
                        image.image,
                        range,
                        vk::ImageLayout::GENERAL,
                        vk::ImageLayout::GENERAL,
                        vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_WRITE,
                        vk::PipelineStageFlags2::VERTEX_SHADER
                            | vk::PipelineStageFlags2::FRAGMENT_SHADER,
                        vk::AccessFlags2::SHADER_SAMPLED_READ,
                    ),
                );
            }
        })?;
        Ok(Some(far))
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
        image: &DeviceImage,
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
                TerrainArrayRole::Normal => mip_chain_layout(size[0], size[1], mip_levels)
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
                TerrainArrayRole::Albedo | TerrainArrayRole::Height => vec![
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
            if matches!(role, TerrainArrayRole::Albedo | TerrainArrayRole::Height) {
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

fn terrain_image_binding(binding: u32) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
        .descriptor_count(1)
        .stage_flags(
            vk::ShaderStageFlags::FRAGMENT
                | if matches!(binding, 0 | 12) {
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

/// Packs far chunks image by image, one array layer after another, and returns the offsets of the
/// height, normal and two weight images.
fn pack_far_chunks(chunks: &[TerrainFarChunkData<'_>]) -> (Vec<u8>, [usize; 4]) {
    const VERTICES: usize = TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES;
    // Buffer offsets of image copies are aligned to four bytes.
    let align = |bytes: &mut Vec<u8>| {
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes.len()
    };
    let mut bytes = Vec::with_capacity(chunks.len() * VERTICES * 12 + 8);
    let mut offsets = [0; 4];
    for chunk in chunks {
        bytes.extend(chunk.heights.iter().flat_map(|height| height.to_ne_bytes()));
    }
    offsets[1] = align(&mut bytes);
    for chunk in chunks {
        let normals = chunk.normals.iter();
        bytes.extend(normals.flat_map(|normal| normal.map(|axis| axis as u8)));
    }
    for (half, offset) in offsets[2..].iter_mut().enumerate() {
        *offset = align(&mut bytes);
        for weights in chunks.iter().flat_map(|chunk| chunk.weights) {
            bytes.extend_from_slice(&weights[half * 4..half * 4 + 4]);
        }
    }
    (bytes, offsets)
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
        if desc.layers[0].cooked.is_some()
            && matches!(format, vk::Format::R8G8B8A8_SRGB | vk::Format::R8_UNORM)
        {
            continue;
        }
        let properties =
            unsafe { instance.get_physical_device_format_properties(physical_device, format) };
        validate_terrain_format_features(properties.optimal_tiling_features, required, format)?;
    }
    // The far arrays share formats and usage with the full ones and have a smaller extent.
    let chunk_layers = desc.chunk_capacity.max(desc.far_chunks.len() as u32);
    for (format, usage, layers, is_chunk) in [
        (
            vk::Format::R8G8_UINT,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            chunk_layers,
            true,
        ),
        (
            vk::Format::R16_UINT,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            chunk_layers,
            true,
        ),
        (
            vk::Format::R8G8_SNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            chunk_layers,
            true,
        ),
        (
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            chunk_layers,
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
        if !is_chunk && desc.layers[0].cooked.is_some() {
            continue;
        }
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
    for (i, range) in block_ranges().iter().enumerate() {
        debug_assert_eq!(indices.len() as u32, range.first_index);
        for z in 0..(16 >> i) {
            for x in 0..(16 >> i) {
                let a = z * 17 + x;
                indices.extend_from_slice(&[a, a + 17, a + 18, a, a + 18, a + 1]);
            }
        }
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
    fn far_chunks_are_packed_image_by_image_in_layer_order() {
        const VERTICES: usize = TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES;
        let heights = [vec![0x0102_u16; VERTICES], vec![0x0304; VERTICES]];
        let normals = [vec![[1_i8, -1]; VERTICES], vec![[2, -2]; VERTICES]];
        let weights = [
            vec![[10_u8, 11, 12, 13, 14, 15, 16, 17]; VERTICES],
            vec![[20, 21, 22, 23, 24, 25, 26, 27]; VERTICES],
        ];
        let chunks: [_; 2] = std::array::from_fn(|index| TerrainFarChunkData {
            coord: [index as i32, 0],
            base: 0,
            heights: &heights[index],
            normals: &normals[index],
            palette: [u8::MAX; TERRAIN_PALETTE_SLOTS],
            weights: &weights[index],
        });
        let (bytes, offsets) = pack_far_chunks(&chunks);
        assert_eq!(offsets[0], 0);
        assert!(offsets.iter().all(|offset| offset % 4 == 0));
        assert_eq!(bytes.len(), offsets[3] + 2 * VERTICES * 4);
        for (layer, chunk) in chunks.iter().enumerate() {
            for vertex in [0, VERTICES - 1] {
                let texel = layer * VERTICES + vertex;
                let at =
                    |image: usize, size: usize| &bytes[offsets[image] + texel * size..][..size];
                assert_eq!(at(0, 2), chunk.heights[vertex].to_ne_bytes());
                assert_eq!(at(1, 2), chunk.normals[vertex].map(|axis| axis as u8));
                assert_eq!(at(2, 4), &chunk.weights[vertex][..4]);
                assert_eq!(at(3, 4), &chunk.weights[vertex][4..]);
            }
        }
    }

    #[test]
    fn prepared_chunk_carries_the_packed_upload_and_rejects_invalid_data() {
        let format = Arc::new(TerrainChunkFormat {
            cell_size: 1.0,
            height_step: 0.5,
            hierarchy_normal_step: None,
            layer_tiling: vec![4.0],
            foliage_types: Vec::new(),
            leaf_ids: Vec::new(),
        });
        let heights: Vec<i32> = (0..259 * 259).map(|index| 40 + index % 259).collect();
        let weights = [vec![255_u8; 257 * 257 * 4], vec![0; 257 * 257 * 4]];
        let mut palette = [u8::MAX; TERRAIN_PALETTE_SLOTS];
        palette[0] = 0;
        let mut first = weights[0].clone();
        for vertex in first.as_chunks_mut::<4>().0 {
            *vertex = [255, 0, 0, 0];
        }
        let foliage = vec![[u8::MAX, 0]; 256 * 256];
        let data = TerrainChunkData {
            heights_q: &heights,
            palette,
            weights: [&first, &weights[1]],
            foliage: &foliage,
        };
        let prepared = PreparedTerrainChunk::new(&format, [-2, 5], &data).unwrap();
        assert_eq!(prepared.coord(), [-2, 5]);
        assert!(prepared.memory_bytes() >= prepared.staging.len());
        assert_eq!(prepared.chunk.table.global_vertex_origin, [-512, 1280]);
        let layout = terrain::terrain_staging_layout();
        let base = prepared.chunk.base;
        for index in [0, 256, 257 * 257 - 1] {
            let offset = layout.heights + index * 2;
            let packed =
                u16::from_ne_bytes([prepared.staging[offset], prepared.staging[offset + 1]]);
            let (x, z) = (index % 257, index / 257);
            assert_eq!(base + i32::from(packed), heights[(z + 1) * 259 + x + 1]);
        }
        // The surface rises along +X by half a metre per metre.
        let normal = prepared.normal([100, 100]).unwrap();
        assert_eq!(normal, [(-127.0 / 5.0_f32.sqrt()).round() as i8, 0]);
        assert_eq!(prepared.normal([257, 0]), None);

        let short = TerrainChunkData {
            heights_q: &heights[1..],
            ..data
        };
        assert!(PreparedTerrainChunk::new(&format, [0, 0], &short).is_err());
        let unknown_foliage = vec![[3, 200]; 256 * 256];
        let unknown = TerrainChunkData {
            foliage: &unknown_foliage,
            ..data
        };
        assert!(PreparedTerrainChunk::new(&format, [0, 0], &unknown).is_err());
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
    fn mixed_preview_formats_request_only_unsupported_slices() {
        let requests: Vec<_> = (0..6)
            .filter_map(|step| preview_layer_fallback([false, true, false], step))
            .collect();
        assert_eq!(
            requests,
            [
                TerrainPreviewStep::DecodeLayer {
                    layer: 0,
                    role: TerrainArrayRole::Albedo
                },
                TerrainPreviewStep::DecodeLayer {
                    layer: 0,
                    role: TerrainArrayRole::Height
                },
                TerrainPreviewStep::DecodeLayer {
                    layer: 1,
                    role: TerrainArrayRole::Albedo
                },
                TerrainPreviewStep::DecodeLayer {
                    layer: 1,
                    role: TerrainArrayRole::Height
                },
            ]
        );
        assert_eq!(
            preview_layer_fallback([true, false, true], 4),
            Some(TerrainPreviewStep::DecodeLayer {
                layer: 1,
                role: TerrainArrayRole::Normal
            })
        );
    }

    #[test]
    fn patch_growth_rebinds_game_and_scene_only_in_the_reusable_frame_slot() {
        assert_eq!(
            patch_sets(&[1, 2], Some(&[11, 12]), 1).collect::<Vec<_>>(),
            [2, 12]
        );
        assert_eq!(patch_sets(&[1, 2], None, 0).collect::<Vec<_>>(), [1]);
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
