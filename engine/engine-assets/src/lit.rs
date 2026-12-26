//! Canonical 2D KTX2 profile shared by the packer and player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum LitMap {
    Base,
    Emissive,
    Normal,
    Occlusion,
    MetallicRoughness,
}

const VK_FORMAT_BC4_UNORM_BLOCK: u32 = 139;
const VK_FORMAT_BC5_UNORM_BLOCK: u32 = 141;
const VK_FORMAT_BC7_UNORM_BLOCK: u32 = 145;
pub const VK_FORMAT_BC7_SRGB_BLOCK: u32 = 146;
const KHR_DF_MODEL_BC4: u32 = 131;
const KHR_DF_MODEL_BC5: u32 = 132;
const KHR_DF_MODEL_BC7: u32 = 134;
const KHR_DF_PRIMARIES_BT709: u32 = 1;
const KHR_DF_TRANSFER_LINEAR: u32 = 1;
const KHR_DF_TRANSFER_SRGB: u32 = 2;
impl LitMap {
    pub fn vk_format(self) -> u32 {
        match self {
            Self::Base | Self::Emissive => VK_FORMAT_BC7_SRGB_BLOCK,
            Self::MetallicRoughness => VK_FORMAT_BC7_UNORM_BLOCK,
            Self::Normal => VK_FORMAT_BC5_UNORM_BLOCK,
            Self::Occlusion => VK_FORMAT_BC4_UNORM_BLOCK,
        }
    }
    pub fn block(self) -> usize {
        if self == Self::Occlusion { 8 } else { 16 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LitTexture {
    map: LitMap,
    width: u32,
    height: u32,
    data: std::sync::Arc<Vec<u8>>,
}

fn word(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(data[i..i + 4].try_into().unwrap())
}

impl LitTexture {
    pub fn map(&self) -> LitMap {
        self.map
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn blocks(&self) -> &[u8] {
        &self.data
    }
    pub fn levels(&self) -> impl DoubleEndedIterator<Item = (usize, usize, usize)> + '_ {
        (0..self.width.max(self.height).ilog2() + 1).map(|n| {
            let w = (self.width >> n).max(1) as usize;
            let h = (self.height >> n).max(1) as usize;
            (w, h, w.div_ceil(4) * h.div_ceil(4) * self.map.block())
        })
    }
    pub fn new(map: LitMap, width: u32, height: u32, data: Vec<u8>) -> Result<Self, String> {
        let t = Self {
            map,
            width,
            height,
            data: data.into(),
        };
        if t.block_bytes()? != t.data.len() {
            return Err("invalid Lit texture size".into());
        }
        Ok(t)
    }
    /// Bound the complete RGBA8 fallback chain before reading or encoding pixels.
    pub fn validate_dimensions(width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {
            return Err("invalid Lit texture dimensions".into());
        }
        let mut remaining = super::PNG_DECODE_LIMIT as u64 / 4;
        for n in 0..=width.max(height).ilog2() {
            let pixels = u64::from((width >> n).max(1)) * u64::from((height >> n).max(1));
            remaining = remaining
                .checked_sub(pixels)
                .ok_or("Lit RGBA8 mip chain exceeds 512 MiB")?;
        }
        Ok(())
    }
    fn block_bytes(&self) -> Result<usize, String> {
        Self::validate_dimensions(self.width, self.height)?;
        Ok(self.levels().map(|(_, _, len)| len).sum())
    }
    // Exact header comparison also excludes aliases, overlapping ranges and unsupported metadata.
    fn header(&self, len: usize) -> Vec<u8> {
        let n = self.levels().count() as u32;
        let dfd = 80 + 24 * n;
        let bc5 = self.map == LitMap::Normal;
        let size = if bc5 { 60 } else { 44 };
        let model = match self.map {
            LitMap::Occlusion => KHR_DF_MODEL_BC4,
            LitMap::Normal => KHR_DF_MODEL_BC5,
            _ => KHR_DF_MODEL_BC7,
        };
        let transfer = if self.map.vk_format() == VK_FORMAT_BC7_SRGB_BLOCK {
            KHR_DF_TRANSFER_SRGB
        } else {
            KHR_DF_TRANSFER_LINEAR
        };
        let mut out = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
        for x in [
            self.map.vk_format(),
            1,
            self.width,
            self.height,
            0,
            0,
            1,
            n,
            0,
            dfd,
            size,
            dfd + size,
            20,
            0,
            0,
            0,
            0,
        ] {
            out.extend(x.to_le_bytes())
        }
        out.resize(dfd as usize, 0);
        for x in [
            size,
            0,
            2 | ((size - 4) << 16),
            model | (KHR_DF_PRIMARIES_BT709 << 8) | (transfer << 16),
            0x303,
            self.map.block() as u32,
            0,
            (if model == KHR_DF_MODEL_BC7 { 127 } else { 63 }) << 16,
            0,
            0,
            u32::MAX,
        ] {
            out.extend(x.to_le_bytes())
        }
        if bc5 {
            for x in [64 | (63 << 16) | (1 << 24), 0, 0, u32::MAX] {
                out.extend(x.to_le_bytes())
            }
        }
        out.extend(b"\x0e\0\0\0KTXwriter\0RVE\0\0\0");
        out.resize(out.len().next_multiple_of(self.map.block()), 0);
        let mut pos = out.len() + len;
        for (entry, (_, _, len)) in out[80..dfd as usize]
            .as_chunks_mut::<24>()
            .0
            .iter_mut()
            .zip(self.levels())
        {
            pos -= len;
            for (dst, x) in entry.as_chunks_mut::<8>().0.iter_mut().zip([pos, len, len]) {
                dst.copy_from_slice(&(x as u64).to_le_bytes())
            }
        }
        out
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.header(self.data.len());
        let mut end = self.data.len();
        for (_, _, len) in self.levels().rev() {
            out.extend_from_slice(&self.data[end - len..end]);
            end -= len
        }
        out
    }
    pub fn parse(map: LitMap, bytes: &[u8]) -> Result<Self, String> {
        Self::parse_bounded(map, bytes, MAX_LIT_BYTES)
    }
    fn parse_bounded(map: LitMap, bytes: &[u8], remaining: usize) -> Result<Self, String> {
        if bytes.len() < 80 || bytes.len() > super::PNG_DECODE_LIMIT {
            return Err("invalid KTX2 length".into());
        }
        let mut t = Self {
            map,
            width: word(bytes, 20),
            height: word(bytes, 24),
            data: Default::default(),
        };
        let len = t.block_bytes()?;
        if len > bytes.len() || len > remaining {
            return Err("invalid or over-budget KTX2 size".into());
        }
        if t.header(len) != bytes[..bytes.len() - len] {
            return Err(format!("invalid {map:?} KTX2 profile"));
        }
        let mut data = Vec::with_capacity(len);
        let mut end = bytes.len();
        for (_, _, l) in t.levels() {
            data.extend_from_slice(&bytes[end - l..end]);
            end -= l
        }
        t.data = data.into();

        Ok(t)
    }
    pub fn rgba(&self) -> Vec<u8> {
        self.decode(4)
    }

    /// Decode a BC4 chain directly into the terrain height array staging format.
    pub fn red(&self) -> Option<Vec<u8>> {
        (self.map == LitMap::Occlusion).then(|| self.decode(1))
    }

    fn decode(&self, stride: usize) -> Vec<u8> {
        let mut src = self.data.chunks_exact(self.map.block());
        let mut out = Vec::with_capacity(self.levels().map(|(w, h, _)| w * h * stride).sum());
        for (w, h, _) in self.levels() {
            let base = out.len();
            out.resize(base + w * h * stride, 0);
            for y in (0..h).step_by(4) {
                for x in (0..w).step_by(4) {
                    let block = src.next().unwrap();
                    let mut pixels = [0; 64];
                    let channels = match self.map {
                        LitMap::Normal => {
                            bcdec_rs::bc5(block, &mut pixels, 8, false);
                            2
                        }
                        LitMap::Occlusion => {
                            bcdec_rs::bc4(block, &mut pixels, 4, false);
                            1
                        }
                        _ => {
                            bcdec_rs::bc7(block, &mut pixels, 16);
                            4
                        }
                    };
                    for j in 0..4.min(h - y) {
                        for i in 0..4.min(w - x) {
                            let p = base + ((y + j) * w + x + i) * stride;
                            let q = (j * 4 + i) * channels;
                            if stride == 4 {
                                out[p + 3] = 255;
                            }
                            out[p..p + channels].copy_from_slice(&pixels[q..q + channels])
                        }
                    }
                }
            }
        }
        out
    }
}

use super::{
    AssetError, Assets, Model, ModelAlphaMode, assemble_model, decode_prebuilt,
    is_missing_texture_candidate,
};

// One manifest per original file. Model parts share their material across AutoLOD levels.
pub const SLOTS: [LitMap; 5] = [
    LitMap::Base,
    LitMap::MetallicRoughness,
    LitMap::Normal,
    LitMap::Emissive,
    LitMap::Occlusion,
];
pub fn manifest_path(source: &str) -> String {
    let version = if source.to_ascii_lowercase().ends_with(".rveterrain") {
        "terrain/v1"
    } else {
        "v1"
    };
    format!("/rve/lit/{version}/{}.maps", source.trim_start_matches('/'))
}
pub fn payload_path(owner: &str, hash: &[u8; 32]) -> String {
    format!(
        "/rve/lit/v1/{owner}/{}.ktx2",
        blake3::Hash::from_bytes(*hash)
    )
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub part: u32,
    pub map: LitMap,
    pub blend: bool,
    pub hash: [u8; 32],
}
impl Entry {
    pub fn append(&self, bytes: &mut Vec<u8>) {
        bytes.extend(self.part.to_le_bytes());
        bytes.push(SLOTS.iter().position(|m| *m == self.map).unwrap() as u8);
        bytes.push(self.blend as u8);
        bytes.extend(self.hash)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TerrainMaps {
    pub size: [u32; 2],
    pub bc5: bool,
    pub layers: Vec<(u8, bool, [f32; 4])>,
}

impl TerrainMaps {
    pub fn append(&self, bytes: &mut Vec<u8>) {
        bytes.extend(self.size.into_iter().flat_map(u32::to_le_bytes));
        bytes.extend([self.bc5 as u8, self.layers.len() as u8]);
        for (id, height, mean) in &self.layers {
            bytes.extend([*id, *height as u8]);
            bytes.extend(mean.iter().flat_map(|v| v.to_le_bytes()));
        }
    }

    fn parse(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let count = *bytes.get(9)? as usize;
        if !(1..=32).contains(&count) || bytes[8] > 1 {
            return None;
        }
        let size = [word(bytes, 0), word(bytes, 4)];
        let bc5 = bytes[8] != 0;
        terrain_map_bytes(size, count, [true, bc5, true]).ok()?;
        let mut layers = Vec::new();
        let end = 10 + 18 * count;
        for row in bytes.get(10..end)?.as_chunks::<18>().0 {
            let mean: [f32; 4] = std::array::from_fn(|i| f32::from_bits(word(row, 2 + 4 * i)));
            if row[1] > 1 || !mean.iter().all(|v| (0.0..=1.0).contains(v)) {
                return None;
            }
            layers.push((row[0], row[1] != 0, mean));
        }
        Some((Self { size, bc5, layers }, &bytes[end..]))
    }
}

/// Physical bytes, counting repeated layers, partial edge blocks and every mip.
/// Independent of the deduplicated archive budget. Bound one RGBA working chain too.
pub fn terrain_map_bytes(
    [w, h]: [u32; 2],
    count: usize,
    direct: [bool; 3],
) -> Result<usize, String> {
    if w == 0
        || h == 0
        || !(1..=32).contains(&count)
        || u64::from(w) * u64::from(h) > MAX_LIT_BYTES as u64 / 4
    {
        return Err("invalid terrain map dimensions or layer count".into());
    }
    LitTexture::validate_dimensions(w, h)?;
    let mut total = 0u64;
    for level in 0..=w.max(h).ilog2() {
        let (x, y) = (
            u64::from((w >> level).max(1)),
            u64::from((h >> level).max(1)),
        );
        for ((bc, block), bpp) in direct.into_iter().zip([16, 16, 8]).zip([4, 4, 1]) {
            total += if bc {
                x.div_ceil(4) * y.div_ceil(4) * block
            } else {
                x * y * bpp
            };
        }
    }
    total *= count as u64;
    if total > MAX_LIT_BYTES as u64 {
        return Err(format!("terrain arrays exceed 512 MiB ({total} bytes)"));
    }
    Ok(total as usize)
}

pub struct Manifest {
    pub terrain: Option<TerrainMaps>,
    pub owner: String,
    pub entries: Vec<Entry>,
}

pub const MAX_LIT_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_LIT_ENTRIES: usize = 65_536;
const ENTRY_SIZE: usize = 38;
const MAX_TABLE_BYTES: usize = 65 + MAX_LIT_ENTRIES * ENTRY_SIZE;

fn checked_size(size: u64, limit: usize, name: &str) -> Result<(), String> {
    if size == 0 || size > limit as u64 {
        return Err(format!("{name}: invalid Lit resource size {size}"));
    }
    Ok(())
}
impl Assets {
    pub fn lit_manifest(&self, source: &str, remaining: usize) -> Result<Option<Manifest>, String> {
        if !self
            .resources
            .as_ref()
            .is_some_and(|r| matches!(r.source_mode(), engine_resources::SourceMode::Registry))
        {
            return Ok(None);
        }
        let name = manifest_path(source);
        let path = self.resolve(&name).map_err(|e| e.to_string())?;
        let stat = match self.stat_asset(&name, &path) {
            Ok(b) => b,
            Err(e) if is_missing_texture_candidate(&e) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let terrain = name.starts_with("/rve/lit/terrain/");
        let limit = remaining.min(MAX_LIT_ENTRIES);
        checked_size(
            stat.size,
            MAX_TABLE_BYTES + if terrain { 10 + 32 * 18 } else { 0 }
                - (MAX_LIT_ENTRIES - limit) * ENTRY_SIZE,
            &name,
        )?;
        let bytes = self.read_asset(&name, &path).map_err(|e| e.to_string())?;
        let bad = || format!("invalid Lit table {name}");
        if bytes.len() as u64 != stat.size {
            return Err(bad());
        }
        let end = bytes.iter().position(|b| *b == 0).ok_or_else(bad)?;
        let (owner, records) = (&bytes[..end], &bytes[end + 1..]);
        let owner = std::str::from_utf8(owner).map_err(|_| bad())?;
        let (terrain, records) = if terrain {
            let (metadata, rest) = TerrainMaps::parse(records).ok_or_else(bad)?;
            (Some(metadata), rest)
        } else {
            (None, records)
        };
        if owner.is_empty()
            || owner.len() > 64
            || !owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || records.is_empty()
            || !records.len().is_multiple_of(ENTRY_SIZE)
            || records.len() / ENTRY_SIZE > limit
        {
            return Err(bad());
        }
        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for row in records.as_chunks::<ENTRY_SIZE>().0 {
            let part = word(row, 0);
            let map = *SLOTS.get(row[4] as usize).ok_or_else(bad)?;
            if row[5] > 1 || !seen.insert((part, map)) {
                return Err(bad());
            }
            entries.push(Entry {
                part,
                map,
                blend: row[5] != 0,
                hash: row[6..].try_into().unwrap(),
            })
        }
        if let Some(meta) = &terrain {
            let expected = meta.layers.iter().flat_map(|(id, _, _)| {
                [LitMap::Base, LitMap::Normal, LitMap::Occlusion]
                    .into_iter()
                    .filter(|m| meta.bc5 || *m != LitMap::Normal)
                    .map(|m| (u32::from(*id), m, false))
            });
            if !entries
                .iter()
                .map(|e| (e.part, e.map, e.blend))
                .eq(expected)
            {
                return Err(bad());
            }
        }
        Ok(Some(Manifest {
            terrain,
            owner: owner.into(),
            entries,
        }))
    }

    pub fn lit_payload(
        &self,
        owner: &str,
        entry: &Entry,
        remaining: usize,
    ) -> Result<LitTexture, String> {
        let name = payload_path(owner, &entry.hash);
        let path = self.resolve(&name).map_err(|e| e.to_string())?;
        let stat = self
            .stat_asset(&name, &path)
            .map_err(|e| format!("{name} {:?}: {e}", entry.map))?;
        // Header, at most 32 mip records, BC5 DFD, writer metadata and alignment.
        const MAX_OVERHEAD: usize = 80 + 32 * 24 + 60 + 20 + 15;
        checked_size(
            stat.size,
            remaining
                .saturating_add(MAX_OVERHEAD)
                .min(super::PNG_DECODE_LIMIT),
            &name,
        )?;
        let bytes = self
            .read_asset(&name, &path)
            .map_err(|e| format!("{name} {:?}: {e}", entry.map))?;
        if bytes.len() as u64 != stat.size || blake3::hash(&bytes).as_bytes() != &entry.hash {
            return Err(format!("{name} {:?}: checksum mismatch", entry.map));
        }
        LitTexture::parse_bounded(entry.map, &bytes, remaining).map_err(|e| format!("{name}: {e}"))
    }

    /// Resolve final pixels from exactly the staged RVEMODEL, including opacity and ORM recipes.
    pub fn staged_model(&self, source: &str, bytes: &[u8]) -> Result<Option<Model>, AssetError> {
        let path = self.resolve(source)?;
        let prepared = decode_prebuilt(bytes, &path)?;
        if prepared.meshes.is_none() {
            return Ok(None);
        }
        assemble_model(
            prepared,
            &path,
            &super::virtual_asset_path(source),
            self,
            &|| false,
        )
        .map(Some)
    }

    /// Only for graphical preparation. Cooked slots refer to manifest entries, never RGBA indices.
    pub fn lit_model(
        &self,
        source: &str,
        entries: &[Entry],
        stop: &dyn Fn() -> bool,
    ) -> Result<Model, AssetError> {
        let path = self.resolve(source)?;
        super::check_stopped(stop, &path)?;
        let bytes = self.read_model_asset(source, &path)?;
        super::check_stopped(stop, &path)?;
        let mut prepared = decode_prebuilt(&bytes, &path)?;
        for entry in entries {
            super::check_stopped(stop, &path)?;
            let recipe = &mut prepared
                .meshes
                .as_mut()
                .and_then(|m| m.get_mut(entry.part as usize))
                .ok_or_else(|| AssetError::Decode {
                    path: path.clone(),
                    message: "invalid Lit model slot".into(),
                })?
                .material;
            match entry.map {
                LitMap::Base => {
                    recipe.base_color_source = None;
                    recipe.opacity_source = None;
                    if matches!(recipe.alpha, super::prebuilt::AlphaRecipe::Auto) {
                        recipe.alpha = super::prebuilt::AlphaRecipe::Explicit(if entry.blend {
                            ModelAlphaMode::Blend
                        } else {
                            ModelAlphaMode::Opaque
                        });
                    }
                }
                LitMap::Normal => recipe.normal_source = None,
                LitMap::MetallicRoughness => {
                    recipe.roughness_source = None;
                    recipe.metalness_source = None;
                }
                LitMap::Emissive => recipe.emissive_source = None,
                LitMap::Occlusion => recipe.occlusion_source = None,
            }
        }
        let mut model = assemble_model(
            prepared,
            &path,
            &super::virtual_asset_path(source),
            self,
            stop,
        )?;
        for (i, entry) in entries.iter().enumerate() {
            super::check_stopped(stop, &path)?;
            let m = &mut model.meshes[entry.part as usize].material;
            m.lit_slots[SLOTS.iter().position(|m| *m == entry.map).unwrap()] = Some(i)
        }
        Ok(model)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrain_physical_budget_counts_defaults_repeats_and_mixed_fallback() {
        assert_eq!(terrain_map_bytes([1, 1], 32, [true; 3]).unwrap(), 32 * 40);
        assert_eq!(
            terrain_map_bytes([3, 5], 2, [true, false, true]).unwrap(),
            2 * (4 * 24 + 18 * 4)
        );
        assert_eq!(
            terrain_map_bytes([2048; 2], 8, [false; 3]).unwrap(),
            5_592_405 * 9 * 8
        );
        assert!(terrain_map_bytes([4096; 2], 32, [false; 3]).is_err());
        assert!(terrain_map_bytes([4096; 2], 8, [true; 3]).is_ok());
        assert!(terrain_map_bytes([4096; 2], 8, [true, false, true]).is_err());
        assert!(terrain_map_bytes([u32::MAX; 2], 1, [true; 3]).is_err());
    }

    #[test]
    fn terrain_table_checks_flags_dimensions_and_means() {
        let meta = TerrainMaps {
            size: [7, 3],
            bc5: true,
            layers: vec![(42, false, [0.5; 4])],
        };
        let mut bytes = vec![];
        meta.append(&mut bytes);
        assert_eq!(TerrainMaps::parse(&bytes).unwrap().0, meta);
        for len in 0..bytes.len() {
            assert!(TerrainMaps::parse(&bytes[..len]).is_none())
        }
        for offset in [8, 9, 11] {
            let mut bad = bytes.clone();
            bad[offset] = 255;
            assert!(TerrainMaps::parse(&bad).is_none());
        }
        bytes[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(TerrainMaps::parse(&bytes).is_none());
    }

    #[test]
    fn independent_bc5_ktx2_layout() {
        // Independent 1x1 fixture. DFD words follow Khronos KTX-Software 186a0b4a,
        // external/dfdutils/vk2dfd.inl and createdfd.c, c_BC5 / s_UNORM.
        let words: [u32; 41] = [
            0x58544bab, 0xbb303220, 0x0a1a0a0d, 141, 1, 1, 1, 0, 0, 1, 1, 0, 104, 60, 164, 20, 0,
            0, 0, 0, 192, 0, 16, 0, 16, 0, 60, 0, 0x00380002, 0x00010184, 0x303, 16, 0, 0x003f0000,
            0, 0, 0xffffffff, 0x013f0040, 0, 0, 0xffffffff,
        ];
        let mut bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        bytes.extend([14, 0, 0, 0]);
        bytes.extend(b"KTXwriter\0RVE\0");
        bytes.resize(192, 0);
        bytes.extend([64, 0, 0, 0, 0, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 0]);
        let t = LitTexture::parse(LitMap::Normal, &bytes).unwrap();
        assert_eq!(t.rgba(), [64, 192, 0, 255]);
        assert_eq!(t.encode(), bytes);
        assert!(LitTexture::parse_bounded(LitMap::Normal, &bytes, 16).is_ok());
        assert!(LitTexture::parse_bounded(LitMap::Normal, &bytes, 15).is_err());
    }
    #[test]
    fn invalid_sizes_are_rejected_before_read() {
        for size in [0, MAX_TABLE_BYTES as u64 + 1, u64::MAX] {
            assert!(checked_size(size, MAX_TABLE_BYTES, "table").is_err());
        }
        assert!(checked_size(112, 111, "payload").is_err());
        assert!(checked_size(112, 112, "payload").is_ok());
    }
    #[test]
    fn bc4_known_block_and_profile_bounds() {
        let t = LitTexture::new(LitMap::Occlusion, 1, 1, vec![42, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(t.rgba(), [42, 0, 0, 255]);
        assert_eq!(t.red().unwrap(), [42]);
        let npot =
            LitTexture::new(LitMap::Occlusion, 3, 5, [42, 0, 0, 0, 0, 0, 0, 0].repeat(4)).unwrap();
        assert_eq!(npot.red().unwrap(), [42; 18]);
        let bytes = t.encode();
        assert!(LitTexture::parse(LitMap::Normal, &bytes).is_err());
        for offset in [
            0, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64, 72, 80, 88, 96, 104, 116,
            128,
        ] {
            let mut bad = bytes.clone();
            bad[offset] ^= 255;
            assert!(
                LitTexture::parse(LitMap::Occlusion, &bad).is_err(),
                "{offset}"
            );
        }
        for end in 0..bytes.len() {
            assert!(LitTexture::parse(LitMap::Occlusion, &bytes[..end]).is_err());
        }
    }
}
