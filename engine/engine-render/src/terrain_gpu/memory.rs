//! Logical terrain bytes reserved by an editor scene. Renderer retirement
//! keeps the same charge until both frame and upload fences have completed.
use super::*;
use std::collections::BTreeSet;

pub(super) const PARAM_BYTES: usize =
    TERRAIN_LAYER_PARAMS_HEADER_SIZE + MAX_TERRAIN_LAYERS * size_of::<terrain::TerrainLayerGpu>();

const PATCH_BUDGET: &str = "terrain patch tables exceed the shared GPU budget. Close terrain previews or reduce simultaneous terrain instances and retry";
const PATCH_RANGE: &str = "terrain patch table exceeds maxStorageBufferRange";
const PATCH_SIZE: &str = "terrain patch table size exceeds addressable range";

impl RenderError {
    /// This frame was rejected before writing any terrain table or acquiring
    /// the swapchain image. The editor may still draw UI or retry fewer views.
    pub fn is_terrain_patch_budget(&self) -> bool {
        matches!(
            self,
            Self::InvalidConfig(PATCH_BUDGET | PATCH_RANGE | PATCH_SIZE)
        )
    }
}

fn invalid() -> RenderError {
    RenderError::InvalidTerrain("terrain GPU budget exceeded. Reduce layer sizes, simultaneous previews or terrain instances and retry".into())
}

#[derive(Clone, Copy, Default)]
pub(super) struct Memory {
    pub bytes: usize,
    // Standalone ordinary resources retain their existing per-path limit.
    // A hierarchy or an optional preview shares a scene-wide byte budget.
    limited: bool,
}

impl Memory {
    pub fn ordinary(bytes: usize) -> Self {
        Self {
            bytes,
            limited: false,
        }
    }
    pub fn limited(bytes: usize) -> Self {
        Self {
            bytes,
            limited: true,
        }
    }
    pub fn plus(self, rhs: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_add(rhs.bytes),
            limited: self.limited || rhs.limited,
        }
    }
    fn collect(
        live: impl IntoIterator<Item = Self>,
        retired: impl IntoIterator<Item = Self>,
    ) -> Self {
        live.into_iter()
            .chain(retired)
            .fold(Self::default(), Self::plus)
    }
    pub fn remaining(self) -> usize {
        TerrainHierarchyBudget::default()
            .gpu_bytes
            .saturating_sub(self.bytes)
    }
    // Simulate write_keep_old in resource order. The frame slot's old
    // allocation is still live until its descriptor sets are redirected.
    pub(super) fn check_patch_tables<'a>(
        mut self,
        tables: impl IntoIterator<Item = (&'a GrowingBuffer, usize, Option<usize>)>,
        max: usize,
    ) -> Result<Self, RenderError> {
        for (old, bytes, reserved) in tables {
            if bytes == 0 {
                continue;
            }
            let capacity = bytes
                .checked_next_power_of_two()
                .ok_or(RenderError::InvalidConfig(PATCH_SIZE))?;
            if capacity > max {
                return Err(RenderError::InvalidConfig(PATCH_RANGE));
            }
            if let Some(limit) = reserved {
                // TerrainHierarchyBudget::check included each slot and one replacement.
                if capacity > limit {
                    return Err(RenderError::InvalidConfig(PATCH_BUDGET));
                }
            } else if capacity > old.capacity {
                if self.limited && capacity > self.remaining() {
                    return Err(RenderError::InvalidConfig(PATCH_BUDGET));
                }
                self = self.plus(Self::ordinary(capacity - old.capacity));
            }
        }
        Ok(self)
    }

    pub fn admit(self, request: Self) -> Result<(), RenderError> {
        if (self.limited || request.limited) && request.bytes > self.remaining() {
            return Err(invalid());
        }
        Ok(())
    }
}

fn legacy_bytes(full: usize, far: usize, maps: usize, cards: usize) -> Result<usize, RenderError> {
    let slots = full.checked_add(far).ok_or_else(invalid)?;
    let table = slots
        .checked_mul(TERRAIN_CHUNK_TABLE_ENTRY_SIZE)
        .and_then(|n| n.checked_add(TERRAIN_PATCH_ENTRY_SIZE))
        .and_then(|n| n.checked_mul(FRAMES_IN_FLIGHT))
        .ok_or_else(invalid)?;
    // The permanent v1 grid has four arrays, without the hierarchy colour.
    let far_bytes = far
        .checked_mul(TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES * 12)
        .ok_or_else(invalid)?;
    let material = material_bytes(maps, [cards])?;
    full.checked_mul(FULL_BYTES)
        .and_then(|n| n.checked_add(far_bytes))
        .and_then(|n| n.checked_add(table))
        .and_then(|n| n.checked_add(material))
        .ok_or_else(invalid)
}

fn material_bytes(
    maps: usize,
    cards: impl IntoIterator<Item = usize>,
) -> Result<usize, RenderError> {
    cards
        .into_iter()
        .try_fold(
            maps.checked_add(PARAM_BYTES).ok_or_else(invalid)?,
            usize::checked_add,
        )
        .ok_or_else(invalid)
}

fn card_bytes(w: u32, h: u32, blocks: usize, direct: bool) -> Result<usize, RenderError> {
    if direct {
        return Ok(blocks);
    }
    (0..mip_level_count(w, h))
        .try_fold(0usize, |sum, i| {
            let width = (w >> i).max(1) as usize;
            let height = (h >> i).max(1) as usize;
            sum.checked_add(width.checked_mul(height)?.checked_mul(4)?)
        })
        .ok_or_else(invalid)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Legacy {
    pub charge: Memory,
    pub pairs: usize,
    per_pair: usize,
}

impl Legacy {
    fn new(base: usize, scatter: usize, pairs: usize, preview: bool) -> Result<Self, RenderError> {
        let per_pair = scatter.checked_mul(FRAMES_IN_FLIGHT).ok_or_else(invalid)?;
        let bytes = base
            .checked_add(pairs.checked_mul(per_pair).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
        let charge = if preview {
            Memory::limited(bytes)
        } else {
            Memory::ordinary(bytes)
        };
        Ok(Self {
            charge,
            pairs,
            per_pair,
        })
    }
    pub fn extra_views(self, pairs: usize) -> Result<usize, RenderError> {
        pairs
            .saturating_sub(self.pairs)
            .checked_mul(self.per_pair)
            .filter(|&extra| self.charge.bytes.checked_add(extra).is_some())
            .ok_or_else(invalid)
    }
}

impl TerrainResource {
    fn charged(&self) -> Memory {
        let base = if let Some(h) = &self.hierarchy {
            Memory::limited(h.usage.gpu_bytes)
        } else {
            let growth = self
                .patch_tables
                .iter()
                .map(|p| p.capacity.saturating_sub(TERRAIN_PATCH_ENTRY_SIZE))
                .fold(0usize, usize::saturating_add);
            self.legacy.charge.plus(Memory::ordinary(growth))
        };
        match &self.preview {
            Some(preview) => base.plus(Memory::limited(preview.gpu_bytes)),
            None => base,
        }
    }
}

impl Renderer {
    pub(super) fn terrain_memory(&self) -> Memory {
        let live = self
            .terrains
            .resources
            .iter()
            .flatten()
            .map(TerrainResource::charged);
        let retired = self.retired.iter().filter_map(|r| match r {
            RetiredResource::Terrain(_, r) => Some(r.charged()),
            RetiredResource::TerrainPreview(p) => Some(Memory::limited(p.gpu_bytes)),
            _ => None,
        });
        Memory::collect(live, retired)
    }

    pub(super) fn terrain_maps_bytes(&self, desc: &TerrainDesc<'_>) -> Result<usize, RenderError> {
        let (_, direct) = self.terrain_layer_formats(desc)?;
        engine_assets::lit::terrain_map_bytes(desc.layers[0].size, desc.layers.len(), direct)
            .map_err(RenderError::InvalidTerrain)
    }

    pub(super) fn terrain_cards_bytes(&self, desc: &TerrainDesc<'_>) -> usize {
        desc.foliage_types
            .iter()
            .filter_map(|ty| ty.texture.map(|t| t.0))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| self.textures.get(id)?.as_ref())
            .map(|t| t.image.allocation_bytes as usize)
            .fold(0usize, usize::saturating_add)
    }

    pub(super) fn terrain_scatter_bytes(
        &self,
        desc: &TerrainDesc<'_>,
        max: usize,
    ) -> Result<usize, RenderError> {
        let mut types = desc.foliage_types.clone();
        let parts = terrain_foliage::mesh::resolve(self, &mut types);
        if types.iter().any(|t| t.kind.is_some() && t.density > 0.) {
            hierarchy::scatter_bytes(parts.len(), terrain_foliage::has_billboards(&types), max)
        } else {
            Ok(0)
        }
    }

    /// Reject a terrain whose images alone cannot fit before the editor
    /// uploads foliage dependencies. Creation rechecks with the resolved
    /// mesh parts, card texture allocations and actual instance/view count.
    pub fn preflight_editor_terrain_images(
        &self,
        desc: &TerrainDesc<'_>,
        shared_budget: bool,
    ) -> Result<(), RenderError> {
        validate_terrain_desc(desc)?;
        let bytes = legacy_bytes(
            desc.chunk_capacity as usize,
            desc.far_chunks.len(),
            self.terrain_maps_bytes(desc)?,
            0,
        )?;
        self.terrain_memory().admit(if shared_budget {
            Memory::limited(bytes)
        } else {
            Memory::ordinary(bytes)
        })
    }

    pub(super) fn legacy_allocation(
        &self,
        desc: &TerrainDesc<'_>,
        editor: Option<(usize, bool)>,
    ) -> Result<Legacy, RenderError> {
        let base = legacy_bytes(
            desc.chunk_capacity as usize,
            desc.far_chunks.len(),
            self.terrain_maps_bytes(desc)?,
            self.terrain_cards_bytes(desc),
        )?;
        let Some((pairs, preview)) = editor else {
            return Legacy::new(base, 0, 0, false);
        };
        let resource = Legacy::new(
            base,
            self.terrain_scatter_bytes(desc, usize::MAX)?,
            pairs,
            preview,
        )?;
        self.terrain_memory().admit(resource.charge)?;
        Ok(resource)
    }

    pub(super) fn preview_bytes(
        &self,
        r: &TerrainResource,
        desc: &TerrainDesc<'_>,
        cards: &[(Vec<u8>, engine_assets::lit::LitTexture)],
    ) -> Result<usize, RenderError> {
        let mut bytes = material_bytes(self.terrain_maps_bytes(desc)?, [])?;
        for (_, t) in cards {
            let (w, h) = (t.width(), t.height());
            let direct = self.supports_sampled_array(
                vk::Format::BC7_SRGB_BLOCK,
                w,
                h,
                mip_level_count(w, h),
                1,
            )?;
            bytes = bytes
                .checked_add(card_bytes(w, h, t.blocks().len(), direct)?)
                .ok_or_else(invalid)?;
        }
        if let Some(h) = &r.hierarchy
            && bytes > h.config.budget.gpu_bytes.saturating_sub(h.usage.gpu_bytes)
        {
            return Err(invalid());
        }
        self.terrain_memory().admit(Memory::limited(bytes))?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_patch_growth_requires_both_buffers_and_checks_all_tables_before_writing() {
        let limit = TerrainHierarchyBudget::default().gpu_bytes;
        let old = || GrowingBuffer {
            capacity: 32,
            ..Default::default()
        };
        let (a, b) = (old(), old());
        let tables = [(&a, 64, None), (&b, 64, None)];
        let scene = |left: usize| {
            Memory::collect(
                [Memory::ordinary(limit - 128)],
                [Memory::limited(128 - left)],
            )
        };
        // The old 32-byte allocation cannot be freed before descriptor rebinding.
        assert!(scene(63).check_patch_tables([tables[0]], 128).is_err());
        // After the first replacement 32 bytes remain charged. Another
        // 64-byte allocation must fit before we touch either frame slot.
        let current = scene(95);
        let Err(error) = current.check_patch_tables(tables, 128) else {
            panic!("second table cannot grow while its old descriptor is live");
        };
        assert!(error.is_terrain_patch_budget());
        assert!(!error.is_device_lost());
        assert!(!RenderError::InvalidConfig("another error").is_terrain_patch_budget());
        assert!(!RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST).is_terrain_patch_budget());
        assert_eq!(
            (a.capacity, b.capacity, current.bytes),
            (32, 32, limit - 95)
        );
        let after = scene(96).check_patch_tables(tables, 128).unwrap();
        assert_eq!(after.remaining(), 32);
        assert!(
            scene(127)
                .check_patch_tables([(&a, 65, None)], 128)
                .is_err()
        );
        assert_eq!(
            scene(128)
                .check_patch_tables([(&a, 65, None)], 128)
                .unwrap()
                .remaining(),
            32
        );
    }

    #[test]
    fn terrain_patch_growth_respects_reservations_and_ordinary_projects() {
        let limit = TerrainHierarchyBudget::default().gpu_bytes;
        let old = GrowingBuffer {
            capacity: 32,
            ..Default::default()
        };
        let full = Memory::limited(limit);
        let reserved = [(&old, 32, None), (&old, 64, Some(64)), (&old, 0, None)];
        assert_eq!(full.check_patch_tables(reserved, 128).unwrap().bytes, limit);
        assert!(
            full.check_patch_tables([(&old, 65, Some(64))], 128)
                .is_err()
        );
        let legacy = Memory::ordinary(limit);
        assert!(legacy.check_patch_tables([(&old, 64, None)], 64).is_ok());
        assert!(legacy.check_patch_tables([(&old, 65, None)], 96).is_err());
        assert!(
            legacy
                .check_patch_tables([(&old, usize::MAX, None)], usize::MAX)
                .is_err()
        );
    }

    #[test]
    fn terrain_memory_counts_live_and_retiring_generator_previews_before_allocation() {
        let maps = engine_assets::lit::terrain_map_bytes([2048; 2], 10, [false; 3]).unwrap();
        assert_eq!(maps, (480 << 20) - 30);
        let base = legacy_bytes(98, 0, maps, 0).unwrap();
        let preview = legacy_bytes(64, 0, maps, 0).unwrap();
        let scene = Memory::ordinary(base);
        let previous = Memory::limited(preview);
        let next = Memory::limited(preview);
        // Slots alone admit all three allocations. The arrays alone also
        // fit. The complete slot images and tables tip them over the limit.
        assert!(3 * maps < TerrainHierarchyBudget::default().gpu_bytes);
        assert!(scene.admit(next).is_ok());
        let live = Memory::collect([scene, previous], []);
        assert!(live.admit(next).is_err());
        let retired = Memory::collect([scene], [previous]);
        assert_eq!(live.bytes, retired.bytes);
        assert!(retired.admit(next).is_err());
        let reclaimed = Memory::collect([scene], []);
        assert!(reclaimed.admit(next).is_ok());
        assert!(
            Memory::ordinary(base)
                .plus(Memory::ordinary(preview))
                .admit(Memory::ordinary(preview))
                .is_ok()
        );
    }

    #[test]
    fn terrain_memory_charges_scatter_per_pair_for_legacy_allocations_and_capture() {
        let per_view =
            hierarchy::scatter_bytes(terrain_foliage::cull::TYPE_COUNT, false, usize::MAX).unwrap();
        let legacy = Legacy::new(123, per_view, 2, false).unwrap();
        assert_eq!(legacy.charge.bytes, 123 + 2 * FRAMES_IN_FLIGHT * per_view);
        assert_eq!(legacy.extra_views(3).unwrap(), FRAMES_IN_FLIGHT * per_view);
        assert_eq!(legacy.extra_views(1).unwrap(), 0);
        assert!(legacy.extra_views(usize::MAX).is_err());
        // A nine-placement old scene never inherits the hierarchy pair limit.
        assert_eq!(
            Legacy::new(123, 0, 18, false)
                .unwrap()
                .extra_views(27)
                .unwrap(),
            0
        );
    }

    #[test]
    fn terrain_memory_preview_charges_cooked_padding_fallback_cards_and_retirement() {
        let direct = engine_assets::lit::terrain_map_bytes([5, 3], 1, [true; 3]).unwrap();
        let decoded = engine_assets::lit::terrain_map_bytes([5, 3], 1, [false; 3]).unwrap();
        assert_eq!(direct, 4 * (16 + 16 + 8));
        assert_eq!(decoded, (15 + 2 + 1) * 9);
        let cost = material_bytes(
            direct,
            [
                card_bytes(5, 3, 64, true).unwrap(),
                card_bytes(5, 3, 64, false).unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(cost, direct + PARAM_BYTES + 64 + (15 + 2 + 1) * 4);
        let limit = TerrainHierarchyBudget::default().gpu_bytes;
        let original = Memory::ordinary(limit - cost);
        let compressed = Memory::limited(cost);
        original.admit(compressed).unwrap();
        assert!(
            Memory::collect([original], [compressed])
                .admit(Memory::ordinary(1))
                .is_err()
        );
        assert!(original.admit(Memory::limited(cost + 1)).is_err());
        assert!(legacy_bytes(usize::MAX, 0, 0, 0).is_err());
        assert!(material_bytes(direct, [usize::MAX]).is_err());
        assert!(
            Memory::limited(usize::MAX)
                .admit(Memory::ordinary(1))
                .is_err()
        );
    }
}
