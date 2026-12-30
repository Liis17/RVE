//! RVTF v2 L0 regions. All ranges are half-open byte offsets from the start of one file.

use super::{
    ChunkBorder, MAGIC, RECORD_LEN, Reader, TerrainFar, TerrainFarChunk, TerrainFarSource,
    far_interior, invalid, neighborhood, read_record, validate_borders, write_border_normals,
};
use crate::{CHUNK_HEADER_LEN, ChunkCoord, TerrainChunk, TerrainDesc, TerrainError};
use engine_files::VirtualPath;
use std::collections::BTreeMap;
use std::ops::Range;
use zstd::zstd_safe;

pub const FAR_REGION_SIDE: i32 = 16;
const CAPACITY: usize = (FAR_REGION_SIDE * FAR_REGION_SIDE) as usize;
const VERSION: u16 = 2;
// Magic, version, grid, region, count, BLAKE3(prefix + index).
const HEADER: usize = 4 + 2 + 8 * 2 + 8 + 2 + 32;
// Chunk coordinate, source length, two source hashes, offset, length, BLAKE3(frame).
const ENTRY: usize = 8 + 8 + 32 * 2 + 4 + 4 + 32;
// Keep the coordinate inside the frame to detect misplaced records.
const BLOCK: usize = RECORD_LEN - (8 + 32 * 2);
// At least the magic, descriptor, two-byte content size, block header and one byte.
const MIN_FRAME: usize = 4 + 1 + 2 + 3 + 1;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct FarRegionCoord {
    pub x: i32,
    pub z: i32,
}

impl FarRegionCoord {
    pub fn of(coord: ChunkCoord) -> Self {
        Self {
            x: coord.x.div_euclid(FAR_REGION_SIDE),
            z: coord.z.div_euclid(FAR_REGION_SIDE),
        }
    }
}

impl TerrainDesc {
    pub fn far_region_path(
        manifest: &VirtualPath,
        region: FarRegionCoord,
    ) -> Result<VirtualPath, TerrainError> {
        let stem = Self::manifest_stem(manifest)?;
        VirtualPath::parse(&format!(
            "{stem}.chunks/far/r_{}_{}.rvetfar",
            region.x, region.z
        ))
        .map_err(|error| TerrainError::InvalidManifestPath(error.to_string()))
    }
}

/// Immutable membership independent of residency. One sorted coordinate per declared chunk.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainCoverage<'a> {
    desc: std::sync::Arc<std::borrow::Cow<'a, TerrainDesc>>,
    coords: std::sync::Arc<[ChunkCoord]>,
    pub(super) renderable: bool,
}

impl<'a> TerrainCoverage<'a> {
    pub fn description(&self) -> &TerrainDesc {
        &self.desc
    }
    pub fn new(desc: &'a TerrainDesc) -> Result<Self, TerrainError> {
        Self::build(std::borrow::Cow::Borrowed(desc))
    }
    pub fn owned(desc: TerrainDesc) -> Result<TerrainCoverage<'static>, TerrainError> {
        TerrainCoverage::build(std::borrow::Cow::Owned(desc))
    }
    /// Reuse this validated topology for a new settings-only descriptor.
    /// The caller supplies no coordinates. The returned manifest owns a copy
    /// in its original order and shares the sorted region index.
    pub fn with_settings(
        &self,
        mut settings: TerrainDesc,
    ) -> Result<TerrainCoverage<'static>, TerrainError> {
        if !settings.chunks.is_empty() {
            return Err(TerrainError::InvalidManifest(
                "settings cannot change terrain membership".into(),
            ));
        }
        settings.validate()?;
        settings.chunks.clone_from(&self.desc.chunks);
        Ok(TerrainCoverage {
            desc: std::sync::Arc::new(std::borrow::Cow::Owned(settings)),
            coords: self.coords.clone(),
            renderable: self.renderable,
        })
    }

    fn build(desc: std::borrow::Cow<'a, TerrainDesc>) -> Result<Self, TerrainError> {
        desc.validate()?;
        let mut coords = desc.chunks.clone().into_boxed_slice();
        coords.sort_unstable_by_key(|&c| (FarRegionCoord::of(c), c));
        Ok(Self {
            renderable: coords
                .iter()
                .all(|c| c.x.unsigned_abs().max(c.z.unsigned_abs()) <= 32767),
            desc: desc.into(),
            coords: coords.into(),
        })
    }

    /// Suitable for the membership callback of `SurfacePoint::locate_exact`.
    pub fn contains(&self, coord: ChunkCoord) -> bool {
        self.coords
            .binary_search_by_key(&(FarRegionCoord::of(coord), coord), |&c| {
                (FarRegionCoord::of(c), c)
            })
            .is_ok()
    }

    /// Only occupied regions, ordered by region (x,z), then by chunk (x,z).
    pub fn regions(&self) -> impl Iterator<Item = (FarRegionCoord, &[ChunkCoord])> {
        self.coords
            .chunk_by(|&a, &b| FarRegionCoord::of(a) == FarRegionCoord::of(b))
            .map(|coords| (FarRegionCoord::of(coords[0]), coords))
    }

    pub fn region_chunks(&self, region: FarRegionCoord) -> &[ChunkCoord] {
        let start = self
            .coords
            .partition_point(|&c| FarRegionCoord::of(c) < region);
        let tail = &self.coords[start..];
        &tail[..tail.partition_point(|&c| FarRegionCoord::of(c) == region)]
    }

    /// Use the new coverage after editing, adding or removing a chunk. An empty home
    /// region means its previous file needs deleting. Union the results for batch edits.
    pub fn affected_regions(&self, changed: ChunkCoord) -> Vec<FarRegionCoord> {
        let mut regions: Vec<_> = neighborhood(changed)
            .filter(|&c| c == changed || self.contains(c))
            .map(FarRegionCoord::of)
            .collect();
        regions.sort_unstable();
        regions.dedup();
        regions
    }

    /// Reads each member and its existing neighbours exactly once (at most 18x18).
    /// The source supplies a decoded chunk and the encoded file length. Full edges and
    /// corners are checked before returning any bytes. Changes anywhere in this input
    /// set can invalidate the region, even when its own source hashes still match.
    pub fn build_region(
        &self,
        region: FarRegionCoord,
        read: impl FnMut(ChunkCoord) -> Result<(TerrainChunk, u64), TerrainError>,
    ) -> Result<Vec<u8>, TerrainError> {
        let mut chunks = Vec::with_capacity(self.region_chunks(region).len());
        let borders = self.read_region(region, read, |chunk, file_len| {
            let source = TerrainFarSource {
                file_len,
                content_hash: chunk.content_hash(),
            };
            chunks.push(far_interior(&self.desc, chunk, source));
        })?;
        for chunk in &mut chunks {
            write_border_normals(&self.desc, chunk, |c, x, z| borders.get(&c)?.height_q(x, z));
        }
        let far = TerrainFar::from_records(self.desc.cell_size, self.desc.height_step, chunks)?;
        encode(region, far)
    }

    /// Check the same inputs, including all halo seams, without constructing
    /// or compressing any L0 pages (headless and read-only preparation).
    pub fn validate_region(
        &self,
        region: FarRegionCoord,
        read: impl FnMut(ChunkCoord) -> Result<(TerrainChunk, u64), TerrainError>,
    ) -> Result<(), TerrainError> {
        self.read_region(region, read, |_, _| {}).map(drop)
    }

    fn read_region(
        &self,
        region: FarRegionCoord,
        mut read: impl FnMut(ChunkCoord) -> Result<(TerrainChunk, u64), TerrainError>,
        mut member: impl FnMut(&TerrainChunk, u64),
    ) -> Result<BTreeMap<ChunkCoord, ChunkBorder>, TerrainError> {
        let members = self.region_chunks(region);
        if members.is_empty() {
            return Err(TerrainError::InvalidRegion);
        }
        let mut required = members.to_vec();
        let edge = |v: i32| {
            let local = v.rem_euclid(FAR_REGION_SIDE);
            local == 0 || local == FAR_REGION_SIDE - 1
        };
        for &c in members {
            if edge(c.x) || edge(c.z) {
                required.extend(
                    neighborhood(c)
                        .filter(|&n| FarRegionCoord::of(n) != region && self.contains(n)),
                );
            }
        }
        required.sort_unstable();
        required.dedup();

        let mut borders = BTreeMap::new();
        for coord in required {
            let (chunk, file_len) = read(coord)?;
            if chunk.coord() != coord {
                return Err(TerrainError::CoordMismatch {
                    expected: coord,
                    actual: chunk.coord(),
                });
            }
            if file_len <= CHUNK_HEADER_LEN as u64 {
                return Err(TerrainError::InvalidChunkLength);
            }
            self.desc.validate_chunk(&chunk)?;
            borders.insert(coord, ChunkBorder::new(&chunk));
            if FarRegionCoord::of(coord) == region {
                member(&chunk, file_len);
            }
        }
        validate_borders(borders.iter().map(|(&c, b)| (c, b)), |c| borders.get(&c))?;
        Ok(borders)
    }

    /// Bound a single metadata read using the expected membership, never a count from disk.
    pub fn region_prefix_range(
        &self,
        region: FarRegionCoord,
        file_len: u64,
    ) -> Result<Range<u64>, TerrainError> {
        let count = self.region_chunks(region).len();
        if !(1..=CAPACITY).contains(&count) || !size_bounds(count).contains(&file_len) {
            return Err(invalid("invalid region coverage or file size"));
        }
        Ok(0..(HEADER + ENTRY * count) as u64)
    }

    /// Decode exactly the header and index, with the same checks as two separate reads.
    pub fn decode_region_prefix(
        &self,
        region: FarRegionCoord,
        file_len: u64,
        bytes: &[u8],
    ) -> Result<FarRegionIndex, TerrainError> {
        let (header, index) = bytes
            .split_at_checked(HEADER)
            .ok_or_else(|| invalid("truncated region header"))?;
        self.decode_header(region, file_len, header)?
            .decode_index(index)
    }

    /// Checks all header fields against the expected manifest and bounds the index read.
    pub fn decode_header(
        &self,
        expected: FarRegionCoord,
        file_len: u64,
        bytes: &[u8],
    ) -> Result<FarRegionHeader<'_>, TerrainError> {
        FarRegionHeader::range(file_len)?;
        if bytes.len() != HEADER {
            return Err(invalid("wrong region header length"));
        }
        let mut r = Reader(bytes);
        if r.take::<4>() != *MAGIC {
            return Err(invalid("wrong magic"));
        }
        let version = u16::from_le_bytes(r.take());
        if version != VERSION {
            return Err(TerrainError::UnsupportedFarVersion(version));
        }
        let cell_size = f64::from_le_bytes(r.take());
        let height_step = f64::from_le_bytes(r.take());
        let region = FarRegionCoord {
            x: i32::from_le_bytes(r.take()),
            z: i32::from_le_bytes(r.take()),
        };
        let count = usize::from(u16::from_le_bytes(r.take()));
        let coords = self.region_chunks(expected);
        if cell_size != self.desc.cell_size
            || height_step != self.desc.height_step
            || region != expected
            || !(1..=CAPACITY).contains(&count)
            || count != coords.len()
            || !size_bounds(count).contains(&file_len)
        {
            return Err(invalid(
                "region header does not match manifest or file size",
            ));
        }
        Ok(FarRegionHeader {
            desc: &self.desc,
            coords,
            file_len,
            prefix: bytes[..HEADER - 32].try_into().unwrap(),
            digest: r.take(),
        })
    }
}

// Counts are bounded by CAPACITY before any size computation. Even a maximal file fits u32.
fn size_bounds(count: usize) -> std::ops::RangeInclusive<u64> {
    let min = HEADER + count * (ENTRY + MIN_FRAME);
    let max = HEADER + count * (ENTRY + zstd_safe::compress_bound(BLOCK));
    min as u64..=max as u64
}

fn index_digest(prefix: &[u8], index: &[u8]) -> [u8; 32] {
    *blake3::Hasher::new()
        .update(prefix)
        .update(index)
        .finalize()
        .as_bytes()
}

fn encode(region: FarRegionCoord, far: TerrainFar) -> Result<Vec<u8>, TerrainError> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&far.cell_size.to_le_bytes());
    bytes.extend_from_slice(&far.height_step.to_le_bytes());
    bytes.extend_from_slice(&region.x.to_le_bytes());
    bytes.extend_from_slice(&region.z.to_le_bytes());
    bytes.extend_from_slice(&(far.chunks.len() as u16).to_le_bytes());
    let start = HEADER + ENTRY * far.chunks.len();
    bytes.resize(start, 0);
    let mut payload = Vec::with_capacity(BLOCK);
    let mut index = Vec::with_capacity(start - HEADER);
    for chunk in far.chunks {
        payload.clear();
        chunk.write_prefix(&mut payload);
        chunk.write_grid(&mut payload);
        let frame = zstd::bulk::compress(&payload, 3).map_err(|e| invalid(e.to_string()))?;
        index.extend_from_slice(&chunk.coord.x.to_le_bytes());
        index.extend_from_slice(&chunk.coord.z.to_le_bytes());
        index.extend_from_slice(&chunk.file_len.to_le_bytes());
        index.extend_from_slice(&chunk.content_hash);
        index.extend_from_slice(&chunk.heights_hash);
        index.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        index.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        index.extend_from_slice(blake3::hash(&frame).as_bytes());
        bytes.extend_from_slice(&frame);
    }
    let digest = index_digest(&bytes[..HEADER - 32], &index);
    bytes[HEADER - 32..HEADER].copy_from_slice(&digest);
    bytes[HEADER..start].copy_from_slice(&index);
    Ok(bytes)
}

/// The header only authorizes a bounded index read. Its digest is checked with the index.
pub struct FarRegionHeader<'a> {
    desc: &'a TerrainDesc,
    coords: &'a [ChunkCoord],
    file_len: u64,
    prefix: [u8; HEADER - 32],
    digest: [u8; 32],
}

impl FarRegionHeader<'_> {
    pub fn range(file_len: u64) -> Result<Range<u64>, TerrainError> {
        if file_len < *size_bounds(1).start() || file_len > *size_bounds(CAPACITY).end() {
            return Err(invalid("invalid region file size"));
        }
        Ok(0..HEADER as u64)
    }

    pub fn index_range(&self) -> Range<u64> {
        HEADER as u64..(HEADER + ENTRY * self.coords.len()) as u64
    }

    /// Checks the exact ordered coverage and a contiguous partition of the entire body.
    /// No frames are read. Digests detect corruption, not forgery or stale inputs.
    pub fn decode_index(&self, bytes: &[u8]) -> Result<FarRegionIndex, TerrainError> {
        if bytes.len() != ENTRY * self.coords.len()
            || index_digest(&self.prefix, bytes) != self.digest
        {
            return Err(invalid("invalid region index length or checksum"));
        }
        let mut next = self.index_range().end;
        let mut entries = Vec::with_capacity(self.coords.len());
        for (&coord, raw) in self.coords.iter().zip(bytes.as_chunks::<ENTRY>().0) {
            let mut r = Reader(raw);
            let actual =
                ChunkCoord::new(i32::from_le_bytes(r.take()), i32::from_le_bytes(r.take()));
            if actual != coord {
                return Err(TerrainError::CoordMismatch {
                    expected: coord,
                    actual,
                });
            }
            let file_len = u64::from_le_bytes(r.take());
            let content_hash = r.take();
            let heights_hash = r.take();
            let offset = u64::from(u32::from_le_bytes(r.take()));
            let len = u64::from(u32::from_le_bytes(r.take()));
            // Widen both u32 fields before addition.
            if file_len <= CHUNK_HEADER_LEN as u64
                || offset != next
                || len < MIN_FRAME as u64
                || len > zstd_safe::compress_bound(BLOCK) as u64
                || offset + len > self.file_len
            {
                return Err(invalid("invalid region entry length or offset"));
            }
            next = offset + len;
            entries.push(FarRegionEntry {
                coord,
                file_len,
                content_hash,
                heights_hash,
                range: offset..next,
                digest: r.take(),
            });
        }
        if next != self.file_len {
            return Err(invalid("trailing region data"));
        }
        let mut layers = [false; 256];
        for layer in &self.desc.layers {
            layers[usize::from(layer.id)] = true;
        }
        Ok(FarRegionIndex {
            entries,
            layers,
            digest: self.digest,
            steps: [self.desc.cell_size, self.desc.height_step],
        })
    }
}

/// Source metadata and byte range of one independently compressed L0 chunk.
pub struct FarRegionEntry {
    pub coord: ChunkCoord,
    pub file_len: u64,
    pub content_hash: [u8; 32],
    pub heights_hash: [u8; 32],
    pub range: Range<u64>,
    digest: [u8; 32],
}

/// An owned, validated index. Only a shared view of its entries is exposed.
pub struct FarRegionIndex {
    pub(super) digest: [u8; 32],
    pub(super) steps: [f64; 2],
    entries: Vec<FarRegionEntry>,
    pub(super) layers: [bool; 256],
}

impl FarRegionIndex {
    pub fn entries(&self) -> &[FarRegionEntry] {
        &self.entries
    }

    pub fn entry(&self, coord: ChunkCoord) -> Option<&FarRegionEntry> {
        self.entries
            .binary_search_by_key(&coord, |e| e.coord)
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Checks a single frame against this index and the declared layer IDs.
    /// Compare available neighbours with `TerrainFarChunk::validate_seam` separately.
    pub fn decode_chunk(
        &self,
        coord: ChunkCoord,
        bytes: &[u8],
    ) -> Result<TerrainFarChunk, TerrainError> {
        let entry = self.entry(coord).ok_or(TerrainError::ChunkMissing(coord))?;
        if bytes.len() as u64 != entry.range.end - entry.range.start
            || blake3::hash(bytes).as_bytes() != &entry.digest
        {
            return Err(invalid("invalid region block length or checksum"));
        }
        if zstd_safe::find_frame_compressed_size(bytes) != Ok(bytes.len())
            || zstd_safe::get_frame_content_size(bytes).ok() != Some(Some(BLOCK as u64))
        {
            return Err(invalid("expected one fixed-size Zstandard frame"));
        }
        let mut payload = vec![0; BLOCK];
        let written = zstd::bulk::decompress_to_buffer(bytes, &mut payload)
            .map_err(|_| invalid("Zstandard decompression failed"))?;
        if written != BLOCK {
            return Err(invalid("wrong region block payload length"));
        }
        let source = TerrainFarSource {
            file_len: entry.file_len,
            content_hash: entry.content_hash,
        };
        let chunk = read_record(&payload, Some((source, entry.heights_hash)));
        if chunk.coord != coord {
            return Err(TerrainError::CoordMismatch {
                expected: coord,
                actual: chunk.coord,
            });
        }
        chunk.validate_record()?;
        if i64::from(chunk.max_q) - i64::from(chunk.min_q) > i64::from(u16::MAX) {
            return Err(invalid("invalid full height span"));
        }
        // Rounding two scaled components adds at most sqrt(0.5) to length 127.
        if chunk
            .normals
            .iter()
            .any(|&[x, z]| i32::from(x).pow(2) + i32::from(z).pow(2) >= 128 * 128)
        {
            return Err(invalid("invalid packed normal"));
        }
        for &id in &chunk.palette {
            if id != u8::MAX && !self.layers[usize::from(id)] {
                return Err(TerrainError::UnknownLayerId(id));
            }
        }
        Ok(chunk)
    }
}
