//! Opt-in hierarchy storage. A publication owns one sealed upload batch.
//! The old tables stay authoritative until the entire batch has been submitted.
use super::*;
use std::collections::BTreeSet;
use terrain::TerrainSlotPool;
use terrain::hierarchy::{Key, Page, Pages};
const N: usize = 65 * 65;
const PAGE_BYTES: usize = N * 18;
const FULL_BYTES: usize = 257 * 257 * 12 + 256 * 256 * 2;
const NORMAL: usize = N * 4;
const COLOR: usize = (NORMAL + 2 * N).next_multiple_of(4);
const SECOND: usize = COLOR + N * 4;
const STRIDE: usize = SECOND + N * 4;

#[derive(Clone, Copy, Debug)]
pub struct TerrainHierarchyBudget {
    /// Physical slots, including the replacement reserve.
    pub slots: u32,
    pub reserve: u32,
    pub full_reserve: u32,
    pub gpu_bytes: usize,
    pub staging_bytes: usize,
    pub scratch_bytes: usize,
    /// Per reusable frame slot, shared across all instances and passes.
    pub patch_bytes: usize,
    /// Maximum simultaneous instance/view pairs per resource.
    pub instances: usize,
}
impl Default for TerrainHierarchyBudget {
    fn default() -> Self {
        Self {
            slots: 512,
            reserve: 32,
            full_reserve: 1,
            gpu_bytes: 1536 << 20,
            staging_bytes: 128 << 20,
            scratch_bytes: 256 << 20,
            patch_bytes: 32 << 20,
            instances: 4,
        }
    }
}
pub struct TerrainHierarchyConfig {
    pub steps: [f64; 2],
    /// Identity of a single immutable snapshot, including the neighbour halo.
    pub revision: Arc<()>,
    pub materials: Vec<[f32; 4]>,
    pub budget: TerrainHierarchyBudget,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct TerrainHierarchyUsage {
    pub active: usize,
    pub pending: usize,
    pub retired: usize,
    pub full_active: usize,
    pub full_pending: usize,
    pub full_retired: usize,
    /// Logical texture bytes (full and hierarchy slots), excluding allocator padding.
    pub active_bytes: usize,
    pub pending_bytes: usize,
    pub retired_bytes: usize,
    pub reserve_bytes: usize,
    /// Configured worst-case GPU payload, including transient patch growth.
    pub gpu_bytes: usize,
    pub staging_bytes: usize,
    pub refused: usize,
    pub dropped_roots: usize,
    pub cut: TerrainCutStats,
}

pub struct TerrainPageData<'a> {
    pub revision: &'a Arc<()>,
    pub key: Key,
    pub rows: [u16; 16],
    pub range: [i32; 2],
    pub heights: &'a [i32],
    pub normals: &'a [[i8; 2]],
    pub rgba: &'a [[u8; 4]],
    /// Required only at L0.
    pub leaf: Option<TerrainFarChunkData<'a>>,
}
/// Ordered from providers to dependants. The flag requests the full slot for L0.
pub type TerrainDemand = (Key, bool);
pub enum TerrainPublication {
    Busy(Vec<PreparedTerrainPage>),
    Pending,
    Installed(Vec<TerrainDemand>),
}

/// One-way cancellation shared by the document and a sealed GPU submission.
/// Invalidating a document never needs a renderer or a fence wait.
#[derive(Clone, Default, Debug)]
pub struct TerrainUploadGuard(Arc<std::sync::atomic::AtomicBool>);
impl TerrainUploadGuard {
    pub fn invalidate(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn current(&self) -> bool {
        !self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[derive(Clone)]
struct Replacement {
    revision: Arc<()>,
    guard: TerrainUploadGuard,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Signature {
    page: blake3::Hash,
    full: Option<blake3::Hash>,
}
impl Signature {
    fn of(p: &PreparedTerrainPage) -> Self {
        // The format identity covers the grid, layer data and foliage schema.
        // Packed normals, weights, colours and scatter masks are not implied
        // by the height range. Include the full halo and palette as well.
        let mut h = blake3::Hasher::new();
        h.update(bytemuck_bytes(&p.page.rows));
        h.update(bytemuck_bytes(&p.page.range));
        h.update(bytemuck_bytes(&p.page.table.palette));
        h.update(&p.bytes);
        let page = h.finalize();
        let full = p.full.as_ref().map(|f| {
            h.update(bytemuck_bytes(&f.chunk.heights_q));
            h.update(&f.staging);
            h.finalize()
        });
        Self { page, full }
    }
}
type Signatures = BTreeMap<Key, Signature>;

pub struct PreparedTerrainPage {
    signature: Option<Signature>,
    revision: Arc<()>,
    format: Arc<TerrainChunkFormat>,
    key: Key,
    page: Page,
    bytes: Vec<u8>,
    full: Option<PreparedTerrainChunk>,
}
fn invalid(message: &str) -> RenderError {
    RenderError::InvalidTerrain(message.into())
}

impl PreparedTerrainPage {
    /// Precompute the replacement comparison on a worker. Immutable runtime
    /// publications have no need to hash the packed payload a second time.
    pub fn for_snapshot(mut self) -> Self {
        self.signature = Some(Signature::of(&self));
        self
    }
    pub fn demand(&self) -> TerrainDemand {
        (self.key, self.full.is_some())
    }

    /// The producer must pin all inputs to the same snapshot and verify the
    /// full source hash. Independently check every shared sample after packing.
    pub fn new(
        format: &Arc<TerrainChunkFormat>,
        data: TerrainPageData<'_>,
        full: Option<PreparedTerrainChunk>,
    ) -> Result<Self, RenderError> {
        let key = data.key;
        key.validate(data.rows)?;
        let [lo, hi] = data.range;
        if data.heights.len() != N
            || data.normals.len() != N
            || data.rgba.len() != N
            || lo > hi
            || data
                .range
                .iter()
                .any(|&q| !(q as f32 * format.height_step).is_finite())
        {
            return Err(invalid("invalid terrain page grid"));
        }
        let width = 64 >> key.level;
        for (z, row) in data.rows.iter().enumerate() {
            for x in 0..16 {
                if row & (1 << x) == 0 {
                    continue;
                }
                for j in z * width..=(z + 1) * width {
                    if data.heights[j * 65 + x * width..=j * 65 + (x + 1) * width]
                        .iter()
                        .any(|q| !(lo..=hi).contains(q))
                    {
                        return Err(invalid("page leaves conservative height range"));
                    }
                }
            }
        }
        let mut bytes = vec![0; STRIDE];
        bytes[..NORMAL].copy_from_slice(bytemuck_bytes(data.heights));
        bytes[NORMAL..NORMAL + N * 2].copy_from_slice(bytemuck_bytes(data.normals));
        let mut table = if key.level == 0 {
            let leaf = data.leaf.ok_or_else(|| invalid("missing L0 weights"))?;
            if leaf.coord != key.coord
                || leaf.normals != data.normals
                || leaf.weights.len() != N
                || leaf.heights.len() != N
                || i64::from(hi) - i64::from(lo) > 65535
            {
                return Err(invalid("incompatible L0 grid"));
            }
            terrain::validate_palette(format.layer_tiling.len(), &leaf.palette)?;
            if let Some(chunk) = &full
                && (chunk.coord != key.coord
                    || !Arc::ptr_eq(format, &chunk.format)
                    || chunk.chunk.table.palette != leaf.palette.map(u32::from))
            {
                return Err(invalid("incompatible full chunk"));
            }
            let layout = terrain::terrain_staging_layout();
            for (i, &weights) in leaf.weights.iter().enumerate() {
                terrain::validate_weights(&leaf.palette, weights.into_iter())?;
                if leaf.base.checked_add(i32::from(leaf.heights[i])) != Some(data.heights[i]) {
                    return Err(invalid("inconsistent L0 height"));
                }
                bytes[COLOR + i * 4..COLOR + i * 4 + 4].copy_from_slice(&weights[..4]);
                bytes[SECOND + i * 4..SECOND + i * 4 + 4].copy_from_slice(&weights[4..]);
                if let Some(chunk) = &full {
                    let (x, z) = (i % 65 * 4, i / 65 * 4);
                    let j = (z * 257 + x) * 4;
                    if chunk.chunk.heights_q[(z + 1) * 259 + x + 1] != data.heights[i]
                        || chunk.normal([x, z]) != Some(data.normals[i])
                        || chunk.staging[layout.weights_0 + j..layout.weights_0 + j + 4]
                            != weights[..4]
                        || chunk.staging[layout.weights_1 + j..layout.weights_1 + j + 4]
                            != weights[4..]
                    {
                        return Err(invalid("full chunk and L0 disagree"));
                    }
                }
            }
            format.table_record(key.coord, [lo, hi], &leaf.palette)?
        } else {
            if data.leaf.is_some() || full.is_some() {
                return Err(invalid("unexpected palette above L0"));
            }
            bytes[COLOR..SECOND].copy_from_slice(bytemuck_bytes(data.rgba));
            terrain::TerrainChunkGpu {
                global_vertex_origin: key.origin().map(|x| x * 256),
                ..Default::default()
            }
        };
        table.far = 1 + i32::from(key.level);
        Ok(Self {
            signature: None,
            revision: data.revision.clone(),
            format: format.clone(),
            key,
            page: Page {
                rows: data.rows,
                range: data.range,
                heights: data.heights.into(),
                table,
            },
            bytes,
            full,
        })
    }
    pub fn memory_bytes(&self) -> usize {
        size_of::<Self>()
            .saturating_add(self.bytes.capacity())
            .saturating_add(size_of_val(self.page.heights.as_ref()))
            .saturating_add(
                self.full
                    .as_ref()
                    .map_or(0, PreparedTerrainChunk::memory_bytes),
            )
    }
}

pub(super) struct Hierarchy {
    pub(super) descriptors: Option<(OwnedDescriptorPool, Vec<vk::DescriptorSet>)>,
    pub(super) images: TerrainFar,
    pub(super) color: DeviceImage,
    pub(super) config: TerrainHierarchyConfig,
    pub(super) pages: Pages,
    signatures: Signatures,
    pub(super) full_slots: usize,
    scatter_per_view: usize,
    slots: TerrainSlotPool<Key>,
    pending: Option<Publication>,
    lost: bool,
    prepared: BTreeMap<InstanceKey, BTreeSet<Key>>,
    pub(super) usage: TerrainHierarchyUsage,
    pub(super) history: BTreeMap<InstanceKey, BTreeSet<Key>>,
}
impl Hierarchy {
    pub(super) fn set(&self, slot: usize) -> vk::DescriptorSet {
        self.descriptors.as_ref().unwrap().1[slot]
    }
}

struct Publication {
    replacement: Option<Replacement>,
    signatures: Signatures,
    serial: u64,
    prior_retired: [usize; 2],
    previous_upload: u64,
    pages: Pages,
    slots: TerrainSlotPool<Key>,
    full_slots: TerrainSlotPool,
    new_full: Vec<([i32; 2], TerrainChunk)>,
    refused: usize,
    dropped_roots: usize,
}

fn initial_publication<T>(
    state: &mut T,
    mut pages: Vec<PreparedTerrainPage>,
    mut publish: impl FnMut(&mut T, Vec<PreparedTerrainPage>) -> Result<TerrainPublication, RenderError>,
    mut wait: impl FnMut(&mut T) -> Result<(), RenderError>,
    resume: impl FnOnce(&mut T) -> Result<TerrainPublication, RenderError>,
) -> Result<Vec<TerrainDemand>, RenderError> {
    loop {
        match publish(state, pages)? {
            TerrainPublication::Busy(returned) => {
                wait(state)?;
                pages = returned;
            }
            TerrainPublication::Pending => {
                return match resume(state)? {
                    TerrainPublication::Installed(actual) => Ok(actual),
                    _ => Err(invalid("initial terrain upload stalled")),
                };
            }
            TerrainPublication::Installed(actual) => return Ok(actual),
        }
    }
}

impl Publication {
    // Called at the last possible point, including the common frame flush
    // which can submit a previously failed transfer after the user undid it.
    fn install_slots(
        &mut self,
        slots: &mut TerrainSlotPool<Key>,
        full: &mut TerrainSlotPool,
    ) -> bool {
        if self
            .replacement
            .as_ref()
            .is_some_and(|v| !v.guard.current())
        {
            slots.discard_submission(&self.slots, self.serial);
            full.discard_submission(&self.full_slots, self.serial);
            return false;
        }
        std::mem::swap(slots, &mut self.slots);
        std::mem::swap(full, &mut self.full_slots);
        true
    }
    fn confirm(pending: &mut Option<Self>, serial: u64) -> Option<Self> {
        pending.take_if(|p| p.serial == serial)
    }
}

impl TerrainResource {
    pub(super) fn require_legacy_publication(&self) -> Result<(), RenderError> {
        if self.hierarchy.is_some() {
            return Err(invalid("use publish_terrain_pages for a hierarchy"));
        }
        Ok(())
    }
    fn hierarchy(&self) -> Result<&Hierarchy, RenderError> {
        self.hierarchy
            .as_deref()
            .ok_or_else(|| invalid("expected hierarchy resource"))
    }
    pub(crate) fn commit_terrain_cut(&mut self) {
        if let Some(h) = &mut self.hierarchy {
            h.history = std::mem::take(&mut h.prepared);
        }
    }
    fn install(&mut self, mut p: Publication) {
        let h = self.hierarchy.as_mut().unwrap();
        h.usage.pending = 0;
        h.usage.full_pending = 0;
        if !p.install_slots(&mut h.slots, &mut self.slots) {
            return;
        }
        if let Some(version) = p.replacement
            && !Arc::ptr_eq(&h.config.revision, &version.revision)
        {
            h.config.revision = version.revision;
            h.history.clear();
            h.prepared.clear();
        }
        h.signatures = p.signatures;
        self.chunks
            .retain(|&c, _| self.slots.active_slot(c).is_some());
        self.chunks.extend(p.new_full);
        h.pages = p.pages;
        h.usage.refused = p.refused;
        h.usage.dropped_roots = p.dropped_roots;
    }
}

fn scatter_bytes(parts: usize, billboards: bool, max: usize) -> Result<usize, RenderError> {
    use terrain_foliage::scatter::*;
    if parts > u32::MAX as usize {
        return Err(invalid("too many foliage parts"));
    }
    let buffers = terrain_foliage::cull::buffer_sizes(parts, billboards)
        .into_iter()
        .chain([CANDIDATE_BYTES, TILE_BYTES, RANGE_BYTES]);
    let mut bytes = 65536;
    for size in buffers {
        if size > max {
            return Err(invalid("scatter buffer exceeds storage limit"));
        }
        bytes += size;
    }
    Ok(bytes)
}

impl TerrainHierarchyBudget {
    /// Player shares the scene budget between unique paths, including empty manifests.
    /// Inactive instances can be activated later and count against the same pool.
    pub fn for_scene(resources: usize, instances: usize) -> Self {
        let count = resources.max(1);
        let limits = Self::default();
        let slots = (limits.slots as usize / count) as u32;
        Self {
            slots,
            reserve: limits.reserve.min(slots / 4),
            full_reserve: 2,
            gpu_bytes: limits.gpu_bytes / count,
            scratch_bytes: limits.scratch_bytes / count,
            patch_bytes: limits.patch_bytes / count,
            instances: instances.max(1),
            ..limits
        }
    }

    /// A capture is another real terrain view. Preflight it before allocating
    /// a readback ticket or extending the publication demand.
    pub fn check_views(self, placements: usize, views: usize) -> Result<(), RenderError> {
        if placements
            .checked_mul(views)
            .is_none_or(|n| n > self.instances.min(16))
        {
            Err(invalid("terrain instance/view budget exceeded"))
        } else {
            Ok(())
        }
    }

    /// Additional storage required by an optional editor view. Once charged
    /// it remains part of this resource until retirement, including fences.
    fn extra_view_bytes(
        self,
        pairs: usize,
        full: usize,
        scatter: usize,
        charged: usize,
    ) -> Result<usize, RenderError> {
        if !(1..=16).contains(&pairs) {
            return Err(invalid("terrain instance/view budget exceeded"));
        }
        if pairs <= self.instances {
            return Ok(0);
        }
        let expanded = Self {
            instances: pairs,
            ..self
        };
        if self.scratch_bytes < expanded.fixed_scratch(full) {
            return Err(invalid("terrain capture exceeds hierarchy scratch budget"));
        }
        let extra = (pairs - self.instances)
            .checked_mul(scatter)
            .and_then(|bytes| bytes.checked_mul(FRAMES_IN_FLIGHT))
            .filter(|&bytes| bytes <= self.gpu_bytes.saturating_sub(charged))
            .ok_or_else(|| invalid("terrain capture exceeds hierarchy GPU budget"))?;
        Ok(extra)
    }

    /// One full chunk per four page slots (128 in total), excluding replacement slots.
    pub fn full_limit(self) -> usize {
        self.slots as usize / 4
    }

    pub fn check_window(self, chunks: usize) -> Result<(), RenderError> {
        // A root and up to four occupied siblings at each of four levels.
        let chains = self.instances.min(chunks);
        let minimum = chains.saturating_mul(17).min(chunks.saturating_mul(5));
        if self.slots < 24
            || self.instances > 16
            || self.full_limit() < chains
            || (self.slots.saturating_sub(self.reserve) as usize) < minimum
        {
            return Err(invalid("insufficient terrain scene budget"));
        }
        Ok(())
    }

    /// Conservative preflight without a device. Foliage supplies the extra mesh,
    /// shadow and billboard draws beyond the reserved card commands, if enabled.
    pub fn preflight(
        mut self,
        chunks: usize,
        lod_base_distance: f32,
        map_size: [u32; 2],
        layers: usize,
        foliage: Option<(usize, bool)>,
    ) -> Result<(), RenderError> {
        if chunks == 0 {
            return Ok(());
        }
        self.check_window(chunks)?;
        check_hierarchy_lod(lod_base_distance)?;
        let full = self.full_limit().min(chunks) + self.full_reserve as usize;
        let scatter = match foliage {
            Some((extra, billboards)) => scatter_bytes(
                terrain_foliage::cull::TYPE_COUNT.saturating_add(extra),
                billboards,
                usize::MAX,
            )?,
            None => 0,
        };
        // Account for decompression fallback as well as block padding on small maps.
        let mut maps = 0;
        for mask in 0..8 {
            let direct = std::array::from_fn(|i| mask & (1 << i) != 0);
            maps = maps.max(
                engine_assets::lit::terrain_map_bytes(map_size, layers, direct)
                    .map_err(RenderError::InvalidTerrain)?,
            );
        }
        self.check_memory(full, usize::MAX, scatter, maps)
            .map(|_| ())
    }

    fn check_memory(
        &mut self,
        full: usize,
        max: usize,
        scatter: usize,
        maps: usize,
    ) -> Result<usize, RenderError> {
        let bytes = self.check(full, max, scatter)?
            + maps
            + TERRAIN_LAYER_PARAMS_HEADER_SIZE
            + MAX_TERRAIN_LAYERS * size_of::<terrain::TerrainLayerGpu>();
        if bytes > self.gpu_bytes {
            return Err(invalid("terrain layer arrays exceed hierarchy budget"));
        }
        Ok(bytes)
    }

    fn accepts_updates(self, updates: &Vec<PreparedTerrainPage>) -> bool {
        let slots = self.slots as usize;
        if updates.len() > slots.saturating_mul(2) {
            return false;
        }
        // Live pages already count their inline storage, including the full chunk.
        let spare =
            (updates.capacity() - updates.len()).saturating_mul(size_of::<PreparedTerrainPage>());
        let Some(available) = self
            .scratch_bytes
            .checked_sub(slots.saturating_mul(4096))
            .and_then(|n| n.checked_sub(spare))
        else {
            return false;
        };
        updates
            .iter()
            .try_fold(available, |left, page| {
                left.checked_sub(page.memory_bytes())
            })
            .is_some()
    }

    fn fixed_scratch(self, full: usize) -> usize {
        // Retained records plus the grow-and-copy buffer, forest indices and
        // queues, two generations of view history, tile/indirect input lists.
        self.patch_bytes * 2
            + self.slots as usize * (4096 + self.instances * 512)
            + full * self.instances * 32768
    }
    fn block_cap(self, full: usize, count: usize, passes: usize) -> usize {
        (self.patch_bytes / 32 / passes).min(
            self.scratch_bytes.saturating_sub(self.fixed_scratch(full))
                / (count * 1024 + passes * 256),
        )
    }
    fn check(&mut self, full: usize, max: usize, scatter: usize) -> Result<usize, RenderError> {
        if self.slots > terrain::MAX_TERRAIN_CHUNKS
            || self.slots <= self.reserve
            || self.reserve == 0
            || self.full_reserve == 0
            || self.full_reserve as usize >= full
            || !(1..=16).contains(&self.instances)
            || self.staging_bytes < DEFAULT_UPLOAD_BATCH_CAPACITY
        {
            return Err(invalid("invalid hierarchy budget or replacement reserve"));
        }
        let slots = self.slots as usize;
        let table = (full + slots) * TERRAIN_CHUNK_TABLE_ENTRY_SIZE;
        let limit = max.min(self.patch_bytes);
        if limit < 32 || table > max {
            return Err(invalid("terrain tables exceed storage limits"));
        }
        self.patch_bytes = 1 << limit.ilog2();
        let bytes = slots * PAGE_BYTES
            + full * FULL_BYTES
            + FRAMES_IN_FLIGHT * (table + self.patch_bytes + self.instances * scatter)
            + self.patch_bytes;
        if bytes > self.gpu_bytes || self.scratch_bytes < self.fixed_scratch(full) {
            return Err(invalid("terrain hierarchy exceeds memory budget"));
        }
        Ok(bytes)
    }
}

fn check_hierarchy_lod(distance: f32) -> Result<(), RenderError> {
    if !(distance * 256.).is_finite() {
        return Err(invalid("hierarchy LOD distance overflows"));
    }
    Ok(())
}

impl TerrainHierarchyConfig {
    pub(super) fn validate_materials(&self, desc: &TerrainDesc<'_>) -> Result<(), RenderError> {
        if self.steps != [desc.cell_size, desc.height_step]
            || !desc.far_chunks.is_empty()
            || self.materials.len() != desc.layers.len()
        {
            return Err(invalid("incompatible hierarchy description"));
        }
        for (layer, material) in desc.layers.iter().zip(&self.materials) {
            let mean = match layer.cooked {
                Some(c) => c.mean,
                None => terrain::average_srgb_rgba8(layer.albedo)?,
            };
            if material[..3] != mean[..3]
                || layer.roughness != material[3]
                || material.iter().any(|v| !(0.0..=1.).contains(v))
            {
                return Err(invalid("hierarchy materials differ from terrain layers"));
            }
        }
        Ok(())
    }
}
impl Renderer {
    pub(super) fn hierarchy_memory(&self) -> usize {
        let charged = |r: &TerrainResource| {
            r.hierarchy
                .as_ref()
                .map_or(0, |h| h.usage.gpu_bytes)
                .saturating_add(r.preview.as_ref().map_or(0, |p| p.hierarchy_bytes))
        };
        self.terrains
            .resources
            .iter()
            .flatten()
            .map(charged)
            .chain(self.retired.iter().map(|r| match r {
                RetiredResource::Terrain(_, r) => charged(r),
                RetiredResource::TerrainPreview(p) => p.hierarchy_bytes,
                _ => 0,
            }))
            .fold(0usize, usize::saturating_add)
    }

    /// Validate the complete offscreen capture before increasing the
    /// reservation of any path. Scene and Game never depend on this request.
    pub fn reserve_editor_terrain_views(
        &mut self,
        resources: &[(TerrainId, usize)],
        views: usize,
    ) -> Result<(), RenderError> {
        let mut free = TerrainHierarchyBudget::default()
            .gpu_bytes
            .saturating_sub(self.hierarchy_memory());
        let mut updates = BTreeMap::new();
        for &(id, placements) in resources {
            let h = self.terrain_resource(id)?.hierarchy()?;
            let pairs = placements
                .checked_mul(views)
                .ok_or_else(|| invalid("terrain view count overflow"))?;
            let extra = h.config.budget.extra_view_bytes(
                pairs,
                h.full_slots,
                h.scatter_per_view,
                h.usage.gpu_bytes,
            )?;
            free = free
                .checked_sub(extra)
                .ok_or_else(|| invalid("terrain capture exceeds remaining scene memory"))?;
            if updates.insert(id.0, (pairs, extra)).is_some() {
                return Err(invalid("duplicate terrain view reservation"));
            }
        }
        for (index, (pairs, extra)) in updates {
            // All entries were checked above under the same exclusive borrow.
            let h = self.terrains.resources[index]
                .as_mut()
                .unwrap()
                .hierarchy
                .as_mut()
                .unwrap();
            h.config.budget.instances = h.config.budget.instances.max(pairs);
            h.usage.gpu_bytes += extra;
        }
        Ok(())
    }

    /// Material/layout changes may require another bounded resource. Include
    /// every live or fence-retired hierarchy and compressed preview.
    pub fn create_editor_terrain_hierarchy(
        &mut self,
        desc: &TerrainDesc<'_>,
        mut config: TerrainHierarchyConfig,
    ) -> Result<TerrainId, RenderError> {
        config.budget.gpu_bytes = config.budget.gpu_bytes.min(
            TerrainHierarchyBudget::default()
                .gpu_bytes
                .saturating_sub(self.hierarchy_memory()),
        );
        self.create_terrain_hierarchy(desc, config)
    }

    pub fn create_terrain_hierarchy(
        &mut self,
        desc: &TerrainDesc<'_>,
        config: TerrainHierarchyConfig,
    ) -> Result<TerrainId, RenderError> {
        self.create_terrain_resource(desc, Some(config))
    }
    pub(super) fn allocate_hierarchy(
        &self,
        desc: &TerrainDesc<'_>,
        mut config: TerrainHierarchyConfig,
    ) -> Result<Hierarchy, RenderError> {
        check_hierarchy_lod(desc.lod_base_distance)?;
        config.validate_materials(desc)?;
        let instance = self.instance()?;
        let device = self.device()?;
        let gpu = self.physical_device;
        let max = unsafe { instance.get_physical_device_properties(gpu) }
            .limits
            .max_storage_buffer_range as usize;
        let layers = config.budget.slots;
        let full_slots = desc.chunk_capacity as usize;
        let mut types = desc.foliage_types.clone();
        let parts = terrain_foliage::mesh::resolve(self, &mut types);
        let scatter = if types.iter().any(|t| t.kind.is_some() && t.density > 0.) {
            scatter_bytes(parts.len(), terrain_foliage::has_billboards(&types), max)?
        } else {
            0
        };
        let (_, direct) = self.terrain_layer_formats(desc)?;
        let maps =
            engine_assets::lit::terrain_map_bytes(desc.layers[0].size, desc.layers.len(), direct)
                .map_err(RenderError::InvalidTerrain)?;
        let cards = desc
            .foliage_types
            .iter()
            .filter_map(|ty| ty.texture.map(|t| t.0))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| self.textures.get(id)?.as_ref())
            .map(|t| t.image.allocation_bytes as usize)
            .fold(0usize, usize::saturating_add);
        let gpu_bytes = config
            .budget
            .check_memory(full_slots, max, scatter, maps)?
            .checked_add(cards)
            .filter(|&n| n <= config.budget.gpu_bytes)
            .ok_or_else(|| invalid("terrain card textures exceed hierarchy budget"))?;
        if desc.layers[0].cooked.is_none() {
            let [w, h] = desc.layers[0].size;
            let largest: usize = (0..mip_level_count(w, h))
                .map(|n| (w >> n).max(1) as usize * (h >> n).max(1) as usize * 4)
                .sum();
            if largest
                > config
                    .budget
                    .staging_bytes
                    .saturating_sub(self.staging_in_use())
            {
                return Err(invalid("terrain layer staging budget busy"));
            }
        }
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        let image = |format| {
            let mut flags =
                vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST;
            if format != vk::Format::R32_UINT {
                flags |= vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
            }
            let props = unsafe { instance.get_physical_device_format_properties(gpu, format) };
            validate_terrain_format_features(props.optimal_tiling_features, flags, format)?;
            let info = unsafe {
                instance.get_physical_device_image_format_properties(
                    gpu,
                    format,
                    vk::ImageType::TYPE_2D,
                    vk::ImageTiling::OPTIMAL,
                    usage,
                    vk::ImageCreateFlags::empty(),
                )
            }?;
            if info.max_array_layers < layers
                || info.max_extent.width < 65
                || info.max_extent.height < 65
            {
                return Err(invalid("unsupported terrain hierarchy array"));
            }
            DeviceImage::new_array_without_layer_views(
                instance,
                device,
                gpu,
                vk::Extent2D {
                    width: 65,
                    height: 65,
                },
                format,
                usage,
                color_mip_subresource_range(0, 1),
                layers,
            )
        };
        let images = TerrainFar {
            heights: image(vk::Format::R32_UINT)?,
            normals: image(vk::Format::R8G8_SNORM)?,
            weights_0: image(vk::Format::R8G8B8A8_UNORM)?,
            weights_1: image(vk::Format::R8G8B8A8_UNORM)?,
            chunks: BTreeMap::new(),
        };
        let color = image(vk::Format::R8G8B8A8_SRGB)?;
        self.clear_terrain_chunk_images(
            [
                images.heights.image,
                images.normals.image,
                images.weights_0.image,
                images.weights_1.image,
                color.image,
            ],
            layers,
        )?;
        Ok(Hierarchy {
            descriptors: None,
            images,
            color,
            config,
            full_slots,
            scatter_per_view: scatter,
            pages: Pages::new(),
            signatures: Signatures::new(),
            slots: TerrainSlotPool::new(layers),
            pending: None,
            lost: false,
            prepared: BTreeMap::new(),
            history: BTreeMap::new(),
            usage: TerrainHierarchyUsage {
                gpu_bytes,
                ..Default::default()
            },
        })
    }

    pub fn terrain_hierarchy_usage(
        &self,
        id: TerrainId,
    ) -> Result<TerrainHierarchyUsage, RenderError> {
        let r = self.terrain_resource(id)?;
        let h = r.hierarchy()?;
        let [retired, full_retired] = h
            .pending
            .as_ref()
            .map_or([h.slots.retired_count(), r.slots.retired_count()], |p| {
                p.prior_retired
            });
        Ok(TerrainHierarchyUsage {
            gpu_bytes: h.usage.gpu_bytes + r.preview.as_ref().map_or(0, |p| p.hierarchy_bytes),
            active_bytes: h.pages.len() * PAGE_BYTES + r.chunks.len() * FULL_BYTES,
            pending_bytes: h.usage.pending * PAGE_BYTES + h.usage.full_pending * FULL_BYTES,
            retired_bytes: retired * PAGE_BYTES + full_retired * FULL_BYTES,
            reserve_bytes: h.config.budget.reserve as usize * PAGE_BYTES
                + h.config.budget.full_reserve as usize * FULL_BYTES,
            active: h.pages.len(),
            retired,
            full_active: r.chunks.len(),
            full_retired,
            staging_bytes: self.staging_in_use(),
            ..h.usage
        })
    }
    pub(crate) fn staging_in_use(&self) -> usize {
        self.in_flight_uploads
            .iter()
            .chain(self.pending_upload.iter())
            .map(|b| b.capacity)
            .sum()
    }

    /// Retry a sealed group. A partial transfer submission keeps its semaphore
    /// and the reserved slots. Never re-record or re-submit that transfer.
    pub fn retry_terrain_pages(&mut self, id: TerrainId) -> Result<(), RenderError> {
        let h = self.terrain_resource(id)?.hierarchy()?;
        if h.lost {
            return Err(RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST));
        }
        let Some(p) = &h.pending else {
            return Ok(());
        };
        let serial = p.serial;
        if let Err(error) = self.flush_upload_serial(serial) {
            let lost = matches!(error, RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST));
            let recording_failed = self
                .pending_upload
                .as_ref()
                .is_some_and(|b| b.recording || b.transfer.as_ref().is_some_and(|t| t.recording));
            if lost {
                self.terrain_resource_mut(id)?
                    .hierarchy
                    .as_mut()
                    .unwrap()
                    .lost = true;
            } else if recording_failed {
                // end_command_buffer failed before either queue was submitted.
                // Discard the private commands before releasing their reservations.
                self.pending_upload.take();
                let r = self.terrain_resource_mut(id)?;
                let h = r.hierarchy.as_mut().unwrap();
                r.max_upload_serial = h.pending.take().unwrap().previous_upload;
                h.usage.pending = 0;
                h.usage.full_pending = 0;
            }
            return Err(error);
        }
        Ok(())
    }

    /// All successful submissions, including the ordinary frame flush, go through this hook.
    pub(crate) fn install_submitted_pages(&mut self, id: TerrainId, serial: u64) {
        let Ok(r) = self.terrain_resource_mut(id) else {
            return;
        }; // retired with this serial
        let Some(h) = r.hierarchy.as_mut() else {
            return;
        };
        let Some(mut p) = Publication::confirm(&mut h.pending, serial) else {
            return;
        };
        // Old data may have been drawn again while submission was pending.
        p.slots
            .extend_retirement(p.prior_retired[0], r.last_read_frame_serial);
        p.full_slots
            .extend_retirement(p.prior_retired[1], r.last_read_frame_serial);
        r.install(p);
    }

    fn installed_pages(&self, id: TerrainId) -> Result<TerrainPublication, RenderError> {
        let r = self.terrain_resource(id)?;
        Ok(TerrainPublication::Installed(
            r.hierarchy()?
                .pages
                .keys()
                .map(|&k| (k, k.level == 0 && r.slots.active_slot(k.coord).is_some()))
                .collect(),
        ))
    }

    pub fn resume_terrain_window(
        &mut self,
        id: TerrainId,
    ) -> Result<TerrainPublication, RenderError> {
        match self.retry_terrain_pages(id) {
            Ok(()) => self.installed_pages(id),
            Err(e) if self.retryable_page_upload(&e) => Ok(TerrainPublication::Pending),
            Err(e) => Err(e),
        }
    }

    /// During scene creation only, staging may still be occupied by material uploads.
    /// Each Busy retry must first submit a sealed batch or reclaim a fence.
    pub fn publish_initial_terrain_window(
        &mut self,
        id: TerrainId,
        desired: &[TerrainDemand],
        updates: Vec<PreparedTerrainPage>,
    ) -> Result<Vec<TerrainDemand>, RenderError> {
        initial_publication(
            self,
            updates,
            |renderer, pages| renderer.publish_terrain_window(id, desired, pages),
            Self::wait_for_terrain_staging,
            |renderer| {
                renderer.retry_terrain_pages(id)?;
                renderer.installed_pages(id)
            },
        )
    }

    pub fn publish_terrain_window(
        &mut self,
        id: TerrainId,
        desired: &[TerrainDemand],
        updates: Vec<PreparedTerrainPage>,
    ) -> Result<TerrainPublication, RenderError> {
        self.publish_pages(id, [0.; 2], &[], Some(desired), updates, None)
    }

    /// Atomically replace a complete bounded window. Every desired page must
    /// be supplied and carry the new immutable tree identity. Reuse is based
    /// only on identical prepared content with the same resource format.
    pub fn publish_terrain_snapshot(
        &mut self,
        id: TerrainId,
        revision: &Arc<()>,
        guard: &TerrainUploadGuard,
        desired: &[TerrainDemand],
        updates: Vec<PreparedTerrainPage>,
    ) -> Result<TerrainPublication, RenderError> {
        self.publish_pages(
            id,
            [0.; 2],
            &[],
            Some(desired),
            updates,
            Some(Replacement {
                revision: revision.clone(),
                guard: guard.clone(),
            }),
        )
    }

    /// Publish a delta for the union of all views' desired L4 roots. Supply the
    /// complete root key list each time (at most twice the physical page count),
    /// but only newly available pages. Omitted roots retire with their subtrees.
    /// A requested root can still be loading. Descendants need resident parents
    /// or parents in this batch. Retry refused pages after reclamation.
    /// The priority point is in chunk units.
    pub fn publish_terrain_pages(
        &mut self,
        id: TerrainId,
        eye: [f64; 2],
        roots: &[Key],
        updates: Vec<PreparedTerrainPage>,
    ) -> Result<(), RenderError> {
        match self.publish_pages(id, eye, roots, None, updates, None)? {
            TerrainPublication::Installed(_) => Ok(()),
            TerrainPublication::Busy(_) => Err(invalid("hierarchy staging budget busy")),
            TerrainPublication::Pending => self.retry_terrain_pages(id),
        }
    }

    fn publish_pages(
        &mut self,
        id: TerrainId,
        eye: [f64; 2],
        roots: &[Key],
        desired: Option<&[TerrainDemand]>,
        updates: Vec<PreparedTerrainPage>,
        replacement: Option<Replacement>,
    ) -> Result<TerrainPublication, RenderError> {
        if replacement.as_ref().is_some_and(|v| !v.guard.current()) {
            return Err(invalid("stale terrain snapshot"));
        }
        if let Err(e) = self.flush_uploads() {
            if self.retryable_page_upload(&e) {
                return Ok(TerrainPublication::Busy(updates));
            }
            return Err(e);
        }
        self.retry_terrain_pages(id)?;
        self.poll_uploads()?;
        let serial = self.next_upload_serial;
        let frame = self.completed_frame_generation;
        let upload = self.completed_upload_serial;
        let r = self.terrain_resource(id)?;
        let h = r.hierarchy()?;
        let budget = h.config.budget;
        if replacement.is_none() && !h.signatures.is_empty() {
            return Err(invalid(
                "use publish_terrain_snapshot for a versioned hierarchy",
            ));
        }
        if !eye.into_iter().all(f64::is_finite) || !budget.accepts_updates(&updates) {
            return Err(invalid("hierarchy update exceeds input budget"));
        }
        let revision = replacement
            .as_ref()
            .map_or(&h.config.revision, |v| &v.revision);
        let mut incoming = BTreeMap::new();
        for update in updates {
            if !Arc::ptr_eq(&update.revision, revision)
                || !Arc::ptr_eq(&update.format, &r.format)
                || incoming.insert(update.key, update).is_some()
            {
                return Err(invalid("foreign revision or duplicate page"));
            }
        }
        let window = if let Some(desired) = desired {
            Window::ordered(
                desired,
                budget,
                &h.slots,
                &r.slots,
                incoming
                    .iter()
                    .map(|(&key, page)| (key, page.full.is_some())),
            )?
        } else {
            Window::new(
                roots,
                budget,
                &h.slots,
                &r.slots,
                incoming
                    .iter()
                    .map(|(&key, page)| (key, page.full.is_some())),
            )?
        };
        let mut slots = h.slots.clone();
        let mut full_slots = r.slots.clone();
        slots.reclaim(frame, upload);
        full_slots.reclaim(frame, upload);
        let prior_retired = [slots.retired_count(), full_slots.retired_count()];
        let mut signatures = Signatures::new();
        let target = if replacement.is_some() {
            let desired = desired.unwrap();
            if !h.pages.is_empty()
                && h.signatures.is_empty()
                && Arc::ptr_eq(revision, &h.config.revision)
            {
                return Err(invalid("immutable hierarchy needs a new snapshot revision"));
            }
            if desired.len() != incoming.len()
                || desired
                    .iter()
                    .any(|(key, full)| incoming.get(key).is_none_or(|p| p.full.is_some() != *full))
            {
                return Err(invalid("incomplete terrain snapshot"));
            }
            for (&key, p) in &incoming {
                signatures.insert(key, p.signature.unwrap_or_else(|| Signature::of(p)));
            }
            if Arc::ptr_eq(revision, &h.config.revision) {
                for (k, new) in &signatures {
                    if let Some(old) = h.signatures.get(k)
                        && (old.page != new.page
                            || matches!((old.full,new.full),(Some(a),Some(b)) if a!=b))
                    {
                        return Err(invalid("changed page in immutable hierarchy"));
                    }
                }
            }
            if !stage_replacements(
                &mut slots,
                &mut full_slots,
                &h.signatures,
                &signatures,
                r.last_read_frame_serial,
                budget,
                h.full_slots,
            )? {
                return Ok(TerrainPublication::Busy(incoming.into_values().collect()));
            }
            Target {
                pages: window.pages,
                full: window.full,
                refused: 0,
                dropped: 0,
            }
        } else if let Some(desired) = desired {
            window.target(desired, &slots, &full_slots, budget, h.full_slots)
        } else {
            resident(
                &window.pages,
                &window.full,
                eye,
                budget,
                h.full_slots,
                &slots,
                &full_slots,
            )
        };
        for (&key, update) in &incoming {
            if Arc::ptr_eq(revision, &h.config.revision)
                && let Some(old) = h.pages.get(&key)
                && (old.rows != update.page.rows
                    || old.range != update.page.range
                    || old.heights != update.page.heights)
            {
                return Err(invalid("changed page in immutable hierarchy"));
            }
            if key.level < 4 && target.pages.contains(&key) {
                let parent = Key::at(key.origin(), key.level + 1);
                let parent_page = if replacement.is_some() {
                    &incoming[&parent].page
                } else {
                    h.pages
                        .get(&parent)
                        .map(Arc::as_ref)
                        .unwrap_or_else(|| &incoming[&parent].page)
                };
                validate_child(parent_page, key, &update.page)?;
            }
        }
        let added = stage_slots(&mut slots, &target.pages, r.last_read_frame_serial, serial)?;
        let add_full = stage_slots(
            &mut full_slots,
            &target.full,
            r.last_read_frame_serial,
            serial,
        )?;
        let mut pages = h.pages.clone();
        pages.retain(|key, _| target.pages.contains(key));
        let layout = terrain::terrain_staging_layout();
        let len = added.len() * STRIDE + add_full.len() * layout.chunk_stride;
        let mut p = Publication {
            signatures,
            replacement,
            prior_retired,
            previous_upload: r.max_upload_serial,
            pages,
            slots,
            full_slots,
            new_full: Vec::new(),
            serial,
            refused: target.refused,
            dropped_roots: target.dropped,
        };
        if len == 0 {
            self.terrain_resource_mut(id)?.install(p);
            return self.installed_pages(id);
        }
        let capacity = upload_batch_capacity(len, self.upload_alignment)
            .ok_or_else(|| invalid("staging overflow"))?;
        if capacity > budget.staging_bytes.saturating_sub(self.staging_in_use()) {
            if capacity > budget.staging_bytes {
                return Err(invalid("publication exceeds staging budget"));
            }
            return Ok(TerrainPublication::Busy(incoming.into_values().collect()));
        }
        let next = serial
            .checked_add(1)
            .ok_or_else(|| invalid("upload serial exhausted"))?;
        let mut batch = UploadBatch::new(
            self.instance()?,
            self.device()?,
            self.physical_device,
            self.upload_queues(),
            capacity,
            true,
            serial,
        )?;
        // Finish every fallible CPU write before recording any command. On
        // error dropping this private, unsubmitted batch releases its slots.
        for (i, key) in added.iter().enumerate() {
            batch.staging.write_at(i * STRIDE, &incoming[key].bytes)?;
        }
        let base = added.len() * STRIDE;
        let mut full_layers = Vec::new();
        for (i, &coord) in add_full.iter().enumerate() {
            let full = incoming
                .get_mut(&Key::at(coord, 0))
                .unwrap()
                .full
                .take()
                .unwrap();
            batch
                .staging
                .write_at(base + i * layout.chunk_stride, &full.staging)?;
            full_layers.push(p.full_slots.active_slot(coord).unwrap());
            p.new_full.push((coord, full.chunk));
        }
        for (i, &key) in added.iter().enumerate() {
            let mut page = incoming.remove(&key).unwrap().page;
            page.table.layer = p.slots.active_slot(key).unwrap();
            batch.record_page(h, key, page.table.layer, i * STRIDE);
            p.pages.insert(key, Arc::new(page));
        }
        batch.record_terrain_chunk_copies(
            [
                r.chunk_heights.image,
                r.chunk_normals.image,
                r.chunk_weights_0.image,
                r.chunk_weights_1.image,
                r.chunk_foliage.image,
            ],
            &full_layers,
            layout,
            base,
        );
        batch.cursor = capacity;
        let r = self.terrain_resource_mut(id)?;
        r.max_upload_serial = serial;
        let h = r.hierarchy.as_mut().unwrap();
        h.usage.pending = added.len();
        h.usage.full_pending = add_full.len();
        h.pending = Some(p);
        batch.terrain_owner = Some(id);
        self.pending_upload = Some(batch);
        self.next_upload_serial = next;
        self.resume_terrain_window(id)
    }
}

// A public renderer caller can provide its own page producer. Check the
// parent-child relation at the boundary before touching either slot pool.
fn validate_child(parent: &Page, key: Key, child: &Page) -> Result<(), RenderError> {
    let n = 1usize << key.level;
    let [qx, qz] = key.coord.map(|x| x.rem_euclid(2) as usize);
    if child.range[0] < parent.range[0] || child.range[1] > parent.range[1] {
        return Err(invalid("child exceeds parent height range"));
    }
    for (z, row) in child.rows[..n].iter().enumerate() {
        let mask = (parent.rows[qz * n + z] >> (qx * n)) & ((1 << n) - 1);
        if mask != *row {
            return Err(invalid("inconsistent parent coverage"));
        }
    }
    for z in 0..=32 {
        for x in 0..=32 {
            if child.heights[z * 130 + x * 2] != parent.heights[(qz * 32 + z) * 65 + qx * 32 + x] {
                // Empty samples inside the quadrant need not agree, including
                // edges contributed exclusively by a different live child.
                let span = 32 / n;
                let live = [z.saturating_sub(1) / span, z / span]
                    .into_iter()
                    .any(|row| {
                        row < n
                            && [x.saturating_sub(1) / span, x / span]
                                .into_iter()
                                .any(|col| col < n && child.rows[row] & (1 << col) != 0)
                    });
                if live {
                    return Err(invalid("inconsistent nested height"));
                }
            }
        }
    }
    Ok(())
}

struct Window {
    pages: BTreeSet<Key>,
    full: BTreeSet<[i32; 2]>,
}

impl Window {
    fn ordered(
        desired: &[TerrainDemand],
        budget: TerrainHierarchyBudget,
        pool: &TerrainSlotPool<Key>,
        full_pool: &TerrainSlotPool,
        incoming: impl Iterator<Item = TerrainDemand>,
    ) -> Result<Self, RenderError> {
        if desired.len() > 2 * budget.slots as usize {
            return Err(invalid("terrain demand exceeds budget"));
        }
        let mut wants = BTreeMap::new();
        let mut pages = BTreeSet::new();
        let mut full = BTreeSet::new();
        for &(k, f) in desired {
            if k.level > 4
                || (f && k.level != 0)
                || k.coord.iter().any(|v| !(-32768..=32767).contains(v))
                || (k.level < 4 && !wants.contains_key(&Key::at(k.origin(), k.level + 1)))
                || wants.insert(k, f).is_some()
            {
                return Err(invalid("invalid terrain demand or missing ancestor"));
            }
            if pool.active_slot(k).is_some() {
                pages.insert(k);
            }
            if f && full_pool.active_slot(k.coord).is_some() {
                full.insert(k.coord);
            }
        }
        for (k, f) in incoming {
            if wants.get(&k).is_none_or(|&want| f && !want) {
                return Err(invalid("page outside terrain demand"));
            }
            pages.insert(k);
            if f {
                full.insert(k.coord);
            }
        }
        Ok(Self { pages, full })
    }

    fn target(
        &self,
        desired: &[TerrainDemand],
        pool: &TerrainSlotPool<Key>,
        full_pool: &TerrainSlotPool,
        budget: TerrainHierarchyBudget,
        full_slots: usize,
    ) -> Target {
        let mut free = pool.free_count();
        let mut spare = full_pool.free_count();
        let mut pages = BTreeSet::new();
        let mut full = BTreeSet::new();
        let mut dropped = 0;
        for &(k, f) in desired {
            if !self.pages.contains(&k) {
                continue;
            }
            let new = pool.active_slot(k).is_none();
            if pages.len() >= (budget.slots - budget.reserve) as usize
                || (new && free == 0)
                || (k.level < 4 && !pages.contains(&Key::at(k.origin(), k.level + 1)))
            {
                dropped += usize::from(k.level == 4);
                continue;
            }
            pages.insert(k);
            free -= usize::from(new);
            let new = full_pool.active_slot(k.coord).is_none();
            if f && self.full.contains(&k.coord)
                && full.len() < full_slots - budget.full_reserve as usize
                && (!new || spare > 0)
            {
                full.insert(k.coord);
                spare -= usize::from(new);
            }
        }
        Target {
            refused: self.pages.len() - pages.len() - dropped + self.full.len() - full.len(),
            pages,
            full,
            dropped,
        }
    }

    fn new(
        roots: &[Key],
        budget: TerrainHierarchyBudget,
        pool: &TerrainSlotPool<Key>,
        full_pool: &TerrainSlotPool,
        incoming: impl Iterator<Item = (Key, bool)>,
    ) -> Result<Self, RenderError> {
        if roots.len() > budget.slots as usize * 2 {
            return Err(invalid("terrain window exceeds root key budget"));
        }
        let mut wanted = BTreeSet::new();
        for &root in roots {
            if root.level != 4
                || root.coord.iter().any(|&c| !(-2048..=2047).contains(&c))
                || !wanted.insert(root)
            {
                return Err(invalid("invalid or duplicate L4 window key"));
            }
        }
        let contains = |coord| wanted.contains(&Key::at(coord, 4));
        let mut pages: BTreeSet<_> = pool
            .active_keys()
            .filter(|k| contains(k.origin()))
            .collect();
        let mut full: BTreeSet<_> = full_pool.active_keys().filter(|&c| contains(c)).collect();
        for (key, has_full) in incoming {
            if !contains(key.origin()) {
                return Err(invalid("page outside requested terrain window"));
            }
            pages.insert(key);
            if has_full {
                full.insert(key.coord);
            }
        }
        Ok(Self { pages, full })
    }
}

// Called on cloned pools. Nothing is removed from the live set until the
// entire publication is installed, and removed slots cannot fund this batch.
/// New and previous windows must fit simultaneously without consuming
/// the transfer reserve. Retirements at older fences are a temporary wait.
fn stage_replacements(
    slots: &mut TerrainSlotPool<Key>,
    full: &mut TerrainSlotPool,
    previous: &Signatures,
    next: &Signatures,
    frame: u64,
    budget: TerrainHierarchyBudget,
    capacity: usize,
) -> Result<bool, RenderError> {
    let full_count = next.values().filter(|s| s.full.is_some()).count();
    if next.len().saturating_mul(2) > (budget.slots - budget.reserve) as usize
        || full_count.saturating_mul(2) > capacity.saturating_sub(budget.full_reserve as usize)
    {
        return Err(invalid(
            "snapshot and replacement exceed terrain slot budget",
        ));
    }
    let replace: Vec<_> = slots
        .active_keys()
        .filter(|key| {
            next.get(key)
                .is_some_and(|s| previous.get(key).is_none_or(|p| p.page != s.page))
        })
        .collect();
    let replace_full: Vec<_> = full
        .active_keys()
        .filter(|&c| {
            let k = Key::at(c, 0);
            next.get(&k).is_some_and(|s| {
                s.full.is_some() && previous.get(&k).is_none_or(|p| p.full != s.full)
            })
        })
        .collect();
    let previous_pages = slots.active_keys().count();
    let previous_full = full.active_keys().count();
    slots.remove_group(&replace, frame)?;
    full.remove_group(&replace_full, frame)?;
    let pages_needed = next
        .keys()
        .filter(|&&k| slots.active_slot(k).is_none())
        .count();
    let full_needed = next
        .iter()
        .filter(|(k, s)| s.full.is_some() && full.active_slot(k.coord).is_none())
        .count();
    if pages_needed + previous_pages > budget.slots as usize
        || full_needed + previous_full > capacity
    {
        return Err(invalid(
            "previous window leaves no terrain replacement capacity",
        ));
    }
    Ok(pages_needed <= slots.free_count() && full_needed <= full.free_count())
}

fn stage_slots<K: Copy + Ord>(
    pool: &mut TerrainSlotPool<K>,
    wanted: &BTreeSet<K>,
    frame: u64,
    serial: u64,
) -> Result<Vec<K>, RenderError> {
    let removed: Vec<_> = pool.active_keys().filter(|k| !wanted.contains(k)).collect();
    let added: Vec<_> = wanted
        .iter()
        .copied()
        .filter(|&k| pool.active_slot(k).is_none())
        .collect();
    pool.set_remove_group(&removed, &added, frame, serial, |_| Ok(()))?;
    Ok(added)
}

struct Target {
    pages: BTreeSet<Key>,
    full: BTreeSet<[i32; 2]>,
    refused: usize,
    dropped: usize,
}
fn resident(
    keys: &BTreeSet<Key>,
    full: &BTreeSet<[i32; 2]>,
    eye: [f64; 2],
    budget: TerrainHierarchyBudget,
    full_slots: usize,
    pool: &TerrainSlotPool<Key>,
    full_pool: &TerrainSlotPool,
) -> Target {
    let mut free = pool.free_count();
    let mut free_full = full_pool.free_count();
    let distance = |k: Key| {
        let [x, z] = k.origin().map(f64::from);
        let n = f64::from(1 << k.level);
        (eye[0] - eye[0].clamp(x, x + n)).hypot(eye[1] - eye[1].clamp(z, z + n))
    };
    // Admit siblings together by distance to their parent. Sorting by
    // individual child distance can fill the entire pool with incomplete
    // quadrants, leaving even the camera's root unable to refine.
    let group = |k: Key| {
        if k.level == 4 {
            k
        } else {
            Key::at(k.origin(), k.level + 1)
        }
    };
    let mut order: Vec<_> = keys.iter().copied().collect();
    order.sort_by(|&a, &b| {
        let (ga, gb) = (group(a), group(b));
        (b.level == 4)
            .cmp(&(a.level == 4))
            .then_with(|| distance(ga).total_cmp(&distance(gb)))
            .then(b.level.cmp(&a.level))
            .then(ga.cmp(&gb))
            .then_with(|| distance(a).total_cmp(&distance(b)))
            .then(a.cmp(&b))
    });
    let mut pages = BTreeSet::new();
    let mut selected = BTreeSet::new();
    let mut dropped = 0;
    for k in order {
        if pages.len() >= (budget.slots - budget.reserve) as usize
            || (free == 0 && pool.active_slot(k).is_none())
        {
            dropped += usize::from(k.level == 4);
            continue;
        }
        if k.level == 4 || pages.contains(&Key::at(k.origin(), k.level + 1)) {
            pages.insert(k);
            free -= usize::from(pool.active_slot(k).is_none());
        }
    }
    let mut candidates: Vec<_> = full
        .iter()
        .copied()
        .filter(|&c| pages.contains(&Key::at(c, 0)))
        .collect();
    candidates.sort_by(|&a, &b| distance(Key::at(a, 0)).total_cmp(&distance(Key::at(b, 0))));
    for c in candidates {
        if selected.len() >= full_slots - budget.full_reserve as usize {
            break;
        }
        let new = full_pool.active_slot(c).is_none();
        if !new || free_full > 0 {
            selected.insert(c);
            free_full -= usize::from(new);
        }
    }
    Target {
        refused: keys.len() - pages.len() - dropped + full.len() - selected.len(),
        pages,
        full: selected,
        dropped,
    }
}

impl UploadBatch {
    fn record_page(&self, h: &Hierarchy, key: Key, slot: u32, base: usize) {
        let arrays = &h.images;
        let color = if key.level == 0 {
            &arrays.weights_0
        } else {
            &h.color
        };
        for (image, offset) in [
            (&arrays.heights, 0),
            (&arrays.normals, NORMAL),
            (color, COLOR),
            (&arrays.weights_1, SECOND),
        ] {
            if key.level > 0 && offset == SECOND {
                continue;
            }
            let region = [vk::BufferImageCopy::default()
                .buffer_offset((base + offset) as u64)
                .image_subresource(color_subresource_layers().base_array_layer(slot))
                .image_extent(vk::Extent3D {
                    width: 65,
                    height: 65,
                    depth: 1,
                })];
            // SAFETY: reserved inactive layer, validated extent and packed staging range.
            unsafe {
                self.device.cmd_copy_buffer_to_image(
                    self.command_buffer,
                    self.staging.buffer,
                    image.image,
                    vk::ImageLayout::GENERAL,
                    &region,
                )
            };
            pipeline_barrier(
                &self.device,
                self.command_buffer,
                texture_image_barrier(
                    image.image,
                    color_mip_subresource_range(0, 1).base_array_layer(slot),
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
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct InstanceKey(TemporalViewId, [u64; 3], u8, bool, bool, usize);
fn instance_keys(
    view: TemporalViewId,
    terrains: &[TerrainFrame],
    hierarchical: impl Fn(TerrainId) -> bool,
) -> Vec<InstanceKey> {
    let mut counts = BTreeMap::new();
    for t in terrains {
        *counts.entry(t.id.0).or_insert(0usize) += 1;
    }
    let mut occurrences = BTreeMap::new();
    terrains
        .iter()
        .map(|t| {
            // Preserve the original per-view buffer lifetime for a single
            // moving legacy terrain. Multiple placements need stable keys.
            if counts[&t.id.0] == 1 && !hierarchical(t.id) {
                return InstanceKey(view, [0; 3], 0, false, false, usize::MAX);
            }
            let mut k = InstanceKey(
                view,
                t.origin.to_meters().map(f64::to_bits),
                t.layer,
                t.casts_shadow,
                t.compressed_preview,
                0,
            );
            let n = occurrences.entry((t.id.0, k)).or_insert(0);
            k.5 = *n;
            *n += 1;
            k
        })
        .collect()
}

use terrain::hierarchy::{Block, Cut, Query, cut};
pub(super) type Cuts = BTreeMap<(usize, InstanceKey), (Cut, terrain::TerrainView)>;
pub(super) type Active = BTreeMap<usize, Vec<(InstanceKey, bool)>>;

fn camera_height(r: &TerrainResource, h: &Hierarchy, view: terrain::TerrainView) -> f32 {
    let grid = [0, 2].map(|i| (view.camera[i] - view.origin.base[i]) / view.cell_size);
    let at = [0, 1].map(|i| {
        ((grid[i].floor() as i64).saturating_add(i64::from(view.origin.anchor[2 * i])))
            .div_euclid(256)
            .clamp(-32768, 32768) as i32
    });
    // Check both owners on boundaries, at most four paths of depth five.
    for coord in [
        at,
        [at[0] - 1, at[1]],
        [at[0], at[1] - 1],
        [at[0] - 1, at[1] - 1],
    ] {
        let local = [0, 1].map(|i| grid[i] - view.origin.steps(2 * i, coord[i] * 256));
        if !local.iter().all(|v| (0.0..=256.).contains(v)) {
            continue;
        }
        if let Some(chunk) = r.chunks.get(&coord) {
            return terrain::terrain_height_under_camera(
                std::iter::once((coord, chunk.heights_q.as_slice())),
                view.camera,
                view.origin,
                r.cell_size,
                r.height_step,
            )
            .map_or(0., |y| (view.camera[1] - y).max(0.));
        }
        for level in 0..=4 {
            let key = Key::at(coord, level);
            let Some(page) = h.pages.get(&key) else {
                continue;
            };
            let [x, z] = key.origin();
            if page.rows[(coord[1] - z) as usize] & (1 << (coord[0] - x)) == 0 {
                continue;
            }
            let [u, v] = [0, 1].map(|i| {
                ((grid[i] - view.origin.steps(2 * i, key.origin()[i] * 256)) / (4 << level) as f32)
                    .clamp(0., 64.)
            });
            let (i, j) = ((u as usize).min(63), (v as usize).min(63));
            let (fx, fz) = (u - i as f32, v - j as f32);
            let q = |offset: usize| view.origin.steps(1, page.heights[j * 65 + i + offset]);
            let height = q(0) * (1. - fx.max(fz))
                + q(66) * fx.min(fz)
                + q(if fx >= fz { 1 } else { 65 }) * (fx - fz).abs();
            return (view.camera[1] - (view.origin.base[1] + height * view.height_step)).max(0.);
        }
    }
    0.
}

pub(super) struct PreparedCuts {
    pub cuts: Cuts,
    pub active: Active,
    pub keys: Vec<Vec<InstanceKey>>,
}

pub(super) fn prepare_cuts(
    resources: &mut [Option<TerrainResource>],
    sources: &[TerrainFrameSource<'_, '_>],
    capture: bool,
) -> Result<PreparedCuts, RenderError> {
    let mut totals = BTreeMap::new();
    for source in sources {
        for t in source.frame.terrains {
            let Some(r) = resources.get(t.id.0).and_then(Option::as_ref) else {
                return Err(invalid("missing terrain"));
            };
            let Some(h) = &r.hierarchy else { continue };
            let (count, passes) = totals.entry(t.id.0).or_insert((0, 0));
            *count += 1;
            *passes += 1 + if t.casts_shadow {
                source.frame.shadow_cascades.len() + source.local_shadow_matrices.len()
            } else {
                0
            };
            h.config.budget.check_views(*count, 1)?;
            if t.compressed_preview
                && !r
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.ready && p.hierarchy_bytes > 0)
            {
                return Err(invalid("hierarchy instance budget or unsupported preview"));
            }
        }
    }
    let mut cuts = Cuts::new();
    let mut active = Active::new();
    let mut keys = Vec::with_capacity(sources.len());
    for source in sources {
        let instances = instance_keys(source.view, source.frame.terrains, |id| {
            resources[id.0].as_ref().unwrap().hierarchy.is_some()
        });
        for (t, &instance) in source.frame.terrains.iter().zip(&instances) {
            let r = resources[t.id.0].as_ref().unwrap();
            let drawable = r
                .foliage_types
                .iter()
                .any(|ty| ty.kind.is_some() && ty.density > 0.);
            let full = if let Some(h) = &r.hierarchy {
                let Some(origin) = TerrainOrigin::new(
                    t.origin,
                    source.frame.origin,
                    source.frame.camera.position,
                    r.exact_steps[0],
                    r.exact_steps[1],
                ) else {
                    continue;
                };
                let mut view = terrain::TerrainView {
                    origin,
                    camera: source.frame.camera.position,
                    cell_size: r.cell_size,
                    height_step: r.height_step,
                    lod_base_distance: r.lod_base_distance,
                    height_above_terrain: 0.,
                };
                view.height_above_terrain = camera_height(r, h, view);
                let budget = h.config.budget;
                let (count, passes) = totals[&t.id.0];
                let cap = budget.block_cap(h.full_slots, count, passes);
                let empty = BTreeSet::new();
                let history = if capture {
                    &empty
                } else {
                    h.history.get(&instance).unwrap_or(&empty)
                };
                let mut selected = cut(Query {
                    foliage_distance: r
                        .foliage_types
                        .iter()
                        .filter(|ty| ty.kind.is_some())
                        .map(|ty| ty.max_distance)
                        .fold(0., f32::max),
                    pages: &h.pages,
                    full: &r.chunks.keys().copied().collect(),
                    view,
                    history,
                    cap,
                });
                selected
                    .blocks
                    .sort_unstable_by_key(|b| (b.key.level > 0, b.range, b.key, b.patch, b.offset));
                let full = !selected.full.is_empty();
                if cuts.insert((t.id.0, instance), (selected, view)).is_some() {
                    return Err(invalid("duplicate terrain view"));
                }
                full
            } else {
                !r.chunks.is_empty()
            };
            active
                .entry(t.id.0)
                .or_default()
                .push((instance, drawable && full));
        }
        keys.push(instances);
    }
    if !capture {
        for r in resources.iter_mut().flatten() {
            if let Some(h) = &mut r.hierarchy {
                h.prepared.clear();
                h.usage.cut = TerrainCutStats::default();
            }
        }
        for (&(index, instance), (cut, _)) in &cuts {
            let h = resources[index]
                .as_mut()
                .unwrap()
                .hierarchy
                .as_mut()
                .unwrap();
            h.prepared.insert(instance, cut.refined.clone());
            let stats = &mut h.usage.cut;
            stats.visited += cut.stats.visited;
            stats.full += cut.stats.full;
            stats.refused += cut.stats.refused;
            stats.blocks += cut.stats.blocks;
            stats.dropped_roots += cut.stats.dropped_roots;
        }
    }
    Ok(PreparedCuts { cuts, active, keys })
}

pub(super) fn block_ranges() -> [TerrainIndexRange; 5] {
    let mut first = 16 * 16 * 6 + 4 * 8 * 8 * 6;
    std::array::from_fn(|i| {
        let count = (16 >> i) * (16 >> i) * 6;
        let range = TerrainIndexRange {
            first_index: first,
            index_count: count,
        };
        first += count;
        range
    })
}

pub(super) struct DrawContext<'a> {
    pub material_set: vk::DescriptorSet,
    pub resource: &'a TerrainResource,
    pub view: terrain::TerrainView,
    pub slot: usize,
    pub blocks: &'a [Block],
    pub records: &'a mut Vec<TerrainPatchGpu>,
}
impl DrawContext<'_> {
    pub fn append(
        &mut self,
        draws: &mut Vec<TerrainDrawBatch>,
        frustum: Frustum,
        shadow: usize,
        mut decals: impl FnMut(LocalBounds) -> Option<usize>,
    ) -> Result<(), RenderError> {
        let r = self.resource;
        let h = r.hierarchy()?;
        let view = self.view;
        let mut push = terrain_push_constants(view.origin, r, view.height_above_terrain, shadow);
        push.anchor[3] = 1;
        let ranges = block_ranges();
        let start = draws.len();
        for b in self.blocks {
            let p = b.patch;
            let page = &h.pages[&b.key];
            let (set, table) = if b.full {
                (self.material_set, r.slots.active_slot(p.coord).unwrap())
            } else {
                (
                    if b.key.level > 0 {
                        h.set(self.slot)
                    } else {
                        self.material_set
                    },
                    h.full_slots as u32 + page.table.layer,
                )
            };
            let bounds = LocalBounds {
                min: [
                    view.origin.at(0, p.x0, r.cell_size),
                    view.origin.at(1, page.range[0], r.height_step),
                    view.origin.at(2, p.z0, r.cell_size),
                ],
                max: [
                    view.origin.at(0, p.x1(), r.cell_size),
                    view.origin.at(1, page.range[1], r.height_step),
                    view.origin.at(2, p.z1(), r.cell_size),
                ],
            };
            if !frustum.intersects(IDENTITY_MATRIX, bounds) {
                continue;
            }
            let list = decals(bounds);
            let range = ranges[b.range];
            let first_instance = self.records.len() as u32;
            self.records.push(TerrainPatchGpu {
                range: [p.x0, p.z0, p.side as i32, b.packed_lod()],
                draw: [table, p.edge_modes, b.offset[0], b.offset[1]],
            });
            // Derive the decal list from the exact record being appended. No
            // second pass matching first_index across different sets.
            append_draw(
                draws,
                start,
                TerrainDrawBatch {
                    decal_list: list,
                    descriptor_set: set,
                    first_index: range.first_index,
                    index_count: range.index_count,
                    first_instance,
                    instance_count: 1,
                    push_constants: push,
                },
            );
        }
        Ok(())
    }
}

// start bounds the run to one instance and pass (one push-constant block).
fn append_draw(draws: &mut Vec<TerrainDrawBatch>, start: usize, next: TerrainDrawBatch) {
    if draws.len() > start
        && let Some(last) = draws.last_mut()
        && last.descriptor_set == next.descriptor_set
        && last.first_index == next.first_index
        && last.index_count == next.index_count
        && last.decal_list == next.decal_list
        && last.first_instance + last.instance_count == next.first_instance
    {
        last.instance_count += next.instance_count;
    } else {
        draws.push(next);
    }
}

#[cfg(test)]
mod tests;
