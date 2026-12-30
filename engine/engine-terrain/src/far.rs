//! Derived far terrain data with every fourth vertex of each chunk.
mod hierarchy;
pub use hierarchy::{FarHierarchy, FarPage, FarTile, FarTileKey};

mod region;
pub use region::{
    FAR_REGION_SIDE, FarRegionCoord, FarRegionEntry, FarRegionHeader, FarRegionIndex,
    TerrainCoverage,
};

use crate::chunk::VERTEX_COUNT;
use crate::coord::vertex_offset;
use crate::format::validate_weights;
use crate::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, TERRAIN_PALETTE_SIZE, Terrain, TerrainChunk,
    TerrainDesc, TerrainError,
};
use engine_files::VirtualPath;
use std::collections::BTreeMap;

/// Full-resolution cells between two neighbouring far vertices.
pub const FAR_VERTEX_STEP: usize = 4;
/// Vertices along one side of a far chunk.
pub const FAR_CHUNK_VERTICES: usize = CHUNK_CELLS / FAR_VERTEX_STEP + 1;
/// Maximum number of chunks in one v1 far data file.
pub const MAX_FAR_CHUNKS: usize = 1024;

const MAGIC: &[u8; 4] = b"RVTF";
const FORMAT_VERSION: u16 = 1;
const HEADER_LEN: usize = 4 + 2 + 8 + 8 + 4;
const FAR_VERTEX_COUNT: usize = FAR_CHUNK_VERTICES * FAR_CHUNK_VERTICES;
const RECORD_LEN: usize =
    8 + 4 * 3 + TERRAIN_PALETTE_SIZE + 32 * 2 + 8 + FAR_VERTEX_COUNT * (2 + 2 + 8);
const HEIGHTS_HASH_DOMAIN: &[u8] = b"RVE terrain chunk heights v1\0";

/// The encoded chunk file a far record is built from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerrainFarSource {
    pub file_len: u64,
    /// See [`TerrainChunk::content_hash`].
    pub content_hash: [u8; 32],
}

/// Simplified view of one chunk with exact quantized heights at every fourth vertex.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainFarChunk {
    coord: ChunkCoord,
    min_q: i32,
    max_q: i32,
    base: i32,
    palette: [u8; TERRAIN_PALETTE_SIZE],
    content_hash: [u8; 32],
    heights_hash: [u8; 32],
    file_len: u64,
    heights: Vec<u16>,
    normals: Vec<[i8; 2]>,
    weights: Vec<[u8; TERRAIN_PALETTE_SIZE]>,
}

impl crate::SurfacePoint {
    pub fn approximate(&self, chunk: &TerrainFarChunk) -> Option<crate::TerrainSurface> {
        (chunk.coord() == self.coord()).then(|| {
            self.interpolate(
                FAR_VERTEX_STEP,
                chunk.base(),
                chunk.height_offsets(),
                chunk.palette(),
                chunk.vertex_weights(),
            )
        })
    }
}

impl TerrainFarChunk {
    pub fn coord(&self) -> ChunkCoord {
        self.coord
    }

    /// Lowest and highest quantized heights over all vertices of the full chunk.
    pub fn height_range_q(&self) -> [i32; 2] {
        [self.min_q, self.max_q]
    }

    pub fn base(&self) -> i32 {
        self.base
    }

    /// Row-major height offsets relative to `base()` (65 vertices per row).
    pub fn height_offsets(&self) -> &[u16] {
        &self.heights
    }

    /// X and Z normal components of the full-resolution surface, scaled by 127.
    pub fn normals(&self) -> &[[i8; 2]] {
        &self.normals
    }

    pub fn palette(&self) -> &[u8; TERRAIN_PALETTE_SIZE] {
        &self.palette
    }

    /// Row-major vertex weights in palette-slot order.
    pub fn vertex_weights(&self) -> &[[u8; TERRAIN_PALETTE_SIZE]] {
        &self.weights
    }

    /// Hash of the full chunk this record was built from, see [`TerrainChunk::content_hash`].
    pub fn content_hash(&self) -> &[u8; 32] {
        &self.content_hash
    }

    /// Hash of the full chunk heights, see [`TerrainChunk::heights_hash`].
    pub fn heights_hash(&self) -> &[u8; 32] {
        &self.heights_hash
    }

    /// Length of the encoded chunk file this record was built from.
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    fn write_prefix(&self, payload: &mut Vec<u8>) {
        payload.extend_from_slice(&self.coord.x.to_le_bytes());
        payload.extend_from_slice(&self.coord.z.to_le_bytes());
        payload.extend_from_slice(&self.min_q.to_le_bytes());
        payload.extend_from_slice(&self.max_q.to_le_bytes());
        payload.extend_from_slice(&self.base.to_le_bytes());
        payload.extend_from_slice(&self.palette);
    }

    fn write_grid(&self, payload: &mut Vec<u8>) {
        for height in &self.heights {
            payload.extend_from_slice(&height.to_le_bytes());
        }
        for normal in &self.normals {
            payload.extend_from_slice(&normal.map(|value| value as u8));
        }
        for weights in &self.weights {
            payload.extend_from_slice(weights);
        }
    }

    fn validate_record(&self) -> Result<(), TerrainError> {
        validate_weights(&self.palette, &self.weights).map_err(invalid)?;
        let (low, high) = self
            .heights
            .iter()
            .fold((u16::MAX, 0), |(low, high), height| {
                (low.min(*height), high.max(*height))
            });
        if low != 0
            || self.min_q > self.base
            || i64::from(self.base) + i64::from(high) > i64::from(self.max_q)
        {
            return Err(invalid("chunk heights leave the stored range"));
        }
        Ok(())
    }

    /// Compares shared L0 vertices (heights, normals and weights by layer ID).
    /// The records must be distinct edge or corner neighbours on the same grid.
    pub fn validate_seam(&self, other: &Self) -> Result<(), TerrainError> {
        const LAST: usize = FAR_CHUNK_VERTICES - 1;
        let dx = i64::from(other.coord.x) - i64::from(self.coord.x);
        let dz = i64::from(other.coord.z) - i64::from(self.coord.z);
        if dx.abs().max(dz.abs()) != 1 {
            return Err(invalid("expected neighbouring far chunks"));
        }
        let (dx, dz) = (dx as i32, dz as i32);
        // Local ranges of the shared vertices on each axis.
        let (xs, zs) = (shared_axis(dx, LAST), shared_axis(dz, LAST));
        for (ax, bx) in xs {
            for (az, bz) in zs.clone() {
                if !self.same_vertex(
                    az * FAR_CHUNK_VERTICES + ax,
                    other,
                    bz * FAR_CHUNK_VERTICES + bx,
                ) {
                    return Err(TerrainError::SeamMismatch {
                        a: self.coord,
                        b: other.coord,
                    });
                }
            }
        }
        Ok(())
    }

    fn layer_weight(&self, index: usize, layer_id: u8) -> u8 {
        self.palette
            .iter()
            .position(|id| *id == layer_id)
            .map_or(0, |slot| self.weights[index][slot])
    }

    fn same_vertex(&self, index: usize, other: &Self, other_index: usize) -> bool {
        i64::from(self.base) + i64::from(self.heights[index])
            == i64::from(other.base) + i64::from(other.heights[other_index])
            && self.normals[index] == other.normals[other_index]
            && self
                .palette
                .iter()
                .chain(&other.palette)
                .filter(|id| **id != u8::MAX)
                .all(|id| self.layer_weight(index, *id) == other.layer_weight(other_index, *id))
    }
}

/// Far data of every chunk of one terrain, sorted by coordinate.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainFar {
    cell_size: f64,
    height_step: f64,
    chunks: Vec<TerrainFarChunk>,
}

impl TerrainFar {
    pub fn cell_size(&self) -> f64 {
        self.cell_size
    }

    pub fn height_step(&self) -> f64 {
        self.height_step
    }

    pub fn chunks(&self) -> &[TerrainFarChunk] {
        &self.chunks
    }

    pub fn chunk(&self, coord: ChunkCoord) -> Option<&TerrainFarChunk> {
        self.chunks
            .binary_search_by_key(&coord, |chunk| chunk.coord)
            .ok()
            .map(|index| &self.chunks[index])
    }

    /// Reports whether this data was built for the same grid, chunk set and chunk file lengths.
    pub fn is_current(
        &self,
        desc: &TerrainDesc,
        file_len: impl Fn(ChunkCoord) -> Option<u64>,
    ) -> bool {
        self.cell_size == desc.cell_size
            && self.height_step == desc.height_step
            && self.chunks.len() == desc.chunks.len()
            && desc.chunks.iter().all(|coord| {
                self.chunk(*coord)
                    .is_some_and(|chunk| file_len(*coord) == Some(chunk.file_len))
            })
    }

    /// Builds far data from a loaded terrain. `sources` describes the encoded file of every chunk.
    /// Records of `previous` are reused when neither the chunk nor any neighbour changed, so the
    /// result equals a full rebuild.
    pub fn from_terrain(
        terrain: &Terrain,
        previous: Option<&Self>,
        sources: &BTreeMap<ChunkCoord, TerrainFarSource>,
    ) -> Result<Self, TerrainError> {
        Self::from_sources(terrain.desc(), previous, sources, |c| {
            terrain.chunk(c).ok_or(TerrainError::ChunkMissing(c))
        })
    }

    /// Incremental v1 rebuild from verified source identities. A hit requires the
    /// full 3x3 neighborhood to match, including holes and diagonals. At most a
    /// single neighborhood is borrowed at a time.
    pub fn from_sources<C: std::borrow::Borrow<TerrainChunk>>(
        desc: &TerrainDesc,
        previous: Option<&Self>,
        sources: &BTreeMap<ChunkCoord, TerrainFarSource>,
        mut read: impl FnMut(ChunkCoord) -> Result<C, TerrainError>,
    ) -> Result<Self, TerrainError> {
        if desc.chunks.len() > MAX_FAR_CHUNKS {
            return Err(invalid("the chunk count exceeds 1024"));
        }
        desc.validate()?;
        if sources.len() != desc.chunks.len()
            || !desc.chunks.iter().all(|c| sources.contains_key(c))
        {
            return Err(invalid("source coverage mismatch"));
        }
        let previous = previous
            .filter(|far| far.cell_size == desc.cell_size && far.height_step == desc.height_step);
        let old = |coord| previous.and_then(|far| far.chunk(coord));
        let unchanged = |coord| {
            old(coord).map(|chunk| chunk.content_hash)
                == sources.get(&coord).map(|source| source.content_hash)
        };
        let mut chunks = Vec::with_capacity(desc.chunks.len());
        for &coord in sources.keys() {
            let source = *sources
                .get(&coord)
                .ok_or(TerrainError::ChunkMissing(coord))?;
            chunks.push(match old(coord) {
                Some(old) if neighborhood(coord).all(unchanged) => TerrainFarChunk {
                    file_len: source.file_len,
                    ..old.clone()
                },
                _ => {
                    let mut local = BTreeMap::new();
                    for c in neighborhood(coord).filter(|c| sources.contains_key(c)) {
                        let chunk = read(c)?;
                        if chunk.borrow().coord() != c {
                            return Err(TerrainError::CoordMismatch {
                                expected: c,
                                actual: chunk.borrow().coord(),
                            });
                        }
                        local.insert(c, chunk);
                    }
                    let mut far = far_interior(desc, local[&coord].borrow(), source);
                    write_border_normals(desc, &mut far, |coord, x, z| {
                        local.get(&coord)?.borrow().height_q(x, z)
                    });
                    far
                }
            });
        }
        Self::from_records(desc.cell_size, desc.height_step, chunks)
    }

    /// Writes the versioned header followed by one Zstandard frame.
    pub fn encode(&self) -> Result<Vec<u8>, TerrainError> {
        let mut payload = Vec::with_capacity(self.chunks.len() * RECORD_LEN);
        for chunk in &self.chunks {
            chunk.write_prefix(&mut payload);
            payload.extend_from_slice(&chunk.content_hash);
            payload.extend_from_slice(&chunk.heights_hash);
            payload.extend_from_slice(&chunk.file_len.to_le_bytes());
            chunk.write_grid(&mut payload);
        }
        let compressed = zstd::bulk::compress(&payload, 3)
            .map_err(|error| TerrainError::InvalidFarFile(error.to_string()))?;
        let mut bytes = Vec::with_capacity(HEADER_LEN + compressed.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&self.cell_size.to_le_bytes());
        bytes.extend_from_slice(&self.height_step.to_le_bytes());
        bytes.extend_from_slice(&(self.chunks.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&compressed);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TerrainError> {
        if bytes.len() < HEADER_LEN {
            return Err(invalid("the header is truncated"));
        }
        let mut header = Reader(bytes);
        if header.take::<4>() != *MAGIC {
            return Err(invalid("wrong magic"));
        }
        let version = u16::from_le_bytes(header.take());
        if version != FORMAT_VERSION {
            return Err(TerrainError::UnsupportedFarVersion(version));
        }
        let cell_size = f64::from_le_bytes(header.take());
        let height_step = f64::from_le_bytes(header.take());
        let count = u32::from_le_bytes(header.take()) as usize;
        if count > MAX_FAR_CHUNKS {
            return Err(invalid("the chunk count exceeds 1024"));
        }
        let compressed = header.0;
        let frame_len = zstd::zstd_safe::find_frame_compressed_size(compressed)
            .map_err(|_| invalid("invalid Zstandard frame"))?;
        if frame_len != compressed.len() {
            return Err(invalid("trailing data or additional Zstandard frame"));
        }
        let mut payload = vec![0; count * RECORD_LEN];
        let written = zstd::bulk::decompress_to_buffer(compressed, &mut payload)
            .map_err(|_| invalid("Zstandard decompression failed"))?;
        if written != payload.len() {
            return Err(invalid("the payload has an invalid length"));
        }
        let chunks = payload
            .as_chunks::<RECORD_LEN>()
            .0
            .iter()
            .map(|record| read_record(record, None))
            .collect();
        Self::from_records(cell_size, height_step, chunks)
    }

    fn from_records(
        cell_size: f64,
        height_step: f64,
        chunks: Vec<TerrainFarChunk>,
    ) -> Result<Self, TerrainError> {
        if chunks.len() > MAX_FAR_CHUNKS {
            return Err(invalid("the chunk count exceeds 1024"));
        }
        if !cell_size.is_finite()
            || cell_size <= 0.0
            || !height_step.is_finite()
            || height_step <= 0.0
        {
            return Err(invalid("cell_size and height_step must be positive"));
        }
        if chunks.windows(2).any(|pair| pair[0].coord >= pair[1].coord) {
            return Err(invalid("chunk coordinates are not sorted or repeat"));
        }
        for chunk in &chunks {
            chunk.validate_record()?;
        }
        let far = Self {
            cell_size,
            height_step,
            chunks,
        };
        far.validate_edges()?;
        Ok(far)
    }

    fn validate_edges(&self) -> Result<(), TerrainError> {
        for chunk in &self.chunks {
            for (dx, dz) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
                let Some(other) = offset_coord(chunk.coord, dx, dz).and_then(|c| self.chunk(c))
                else {
                    continue;
                };
                chunk.validate_seam(other)?;
            }
        }
        Ok(())
    }
}

/// Builds far data from chunks read one at a time; between calls it keeps only far records and
/// the border strips the neighbours need.
pub struct TerrainFarBuilder<'a> {
    desc: &'a TerrainDesc,
    chunks: BTreeMap<ChunkCoord, (TerrainFarChunk, ChunkBorder)>,
}

impl<'a> TerrainFarBuilder<'a> {
    pub fn new(desc: &'a TerrainDesc) -> Self {
        Self {
            desc,
            chunks: BTreeMap::new(),
        }
    }

    /// Adds one decoded chunk; the order of calls does not matter.
    pub fn add(&mut self, chunk: &TerrainChunk, file_len: u64) -> Result<(), TerrainError> {
        let coord = chunk.coord();
        if !self.desc.chunks.contains(&coord) {
            return Err(TerrainError::ChunkNotDeclared(coord));
        }
        self.desc.validate_chunk(chunk)?;
        let source = TerrainFarSource {
            file_len,
            content_hash: chunk.content_hash(),
        };
        let record = (
            far_interior(self.desc, chunk, source),
            ChunkBorder::new(chunk),
        );
        if self.chunks.insert(coord, record).is_some() {
            return Err(TerrainError::ChunkExists(coord));
        }
        Ok(())
    }

    /// Exact height interval of a legacy 259×259 upload (including the one-vertex halo),
    /// and the base of its decimated far grid. Call after adding all chunks.
    pub fn legacy_height_bounds(&self, coord: ChunkCoord) -> Result<([i32; 2], i32), TerrainError> {
        if self.chunks.len() != self.desc.chunks.len() {
            return Err(invalid("incomplete legacy terrain coverage"));
        }
        let (far, _) = self
            .chunks
            .get(&coord)
            .ok_or(TerrainError::ChunkMissing(coord))?;
        let mut range = far.height_range_q();
        let mut include = |q: i64| {
            range[0] = range[0].min(q as i32);
            range[1] = range[1].max(q as i32);
        };
        for other in neighborhood(coord).filter(|&c| c != coord) {
            let Some((_, border)) = self.chunks.get(&other) else {
                continue;
            };
            let dx = other.x - coord.x;
            let dz = other.z - coord.z;
            let line = |d| if d > 0 { 1 } else { CHUNK_CELLS - 1 };
            let edge = |d| if d > 0 { 0 } else { CHUNK_CELLS };
            // With only a diagonal neighbour, the two ends of the adjacent halo
            // lines are still covered. Missing vertices clamp to the central chunk.
            match (dx, dz) {
                (0, _) => border.lines[2 + usize::from(dz < 0)]
                    .iter()
                    .copied()
                    .for_each(&mut include),
                (_, 0) => border.lines[usize::from(dx < 0)]
                    .iter()
                    .copied()
                    .for_each(&mut include),
                _ => {
                    include(border.height_q(line(dx), line(dz)).unwrap());
                    include(border.height_q(edge(dx), line(dz)).unwrap());
                    include(border.height_q(line(dx), edge(dz)).unwrap());
                }
            }
        }
        Ok((range, far.base()))
    }

    /// Checks all shared vertices and completes the data once every declared chunk was added.
    pub fn finish(self) -> Result<TerrainFar, TerrainError> {
        if let Some(coord) = self
            .desc
            .chunks
            .iter()
            .find(|coord| !self.chunks.contains_key(coord))
        {
            return Err(TerrainError::ChunkMissing(*coord));
        }
        validate_borders(
            self.chunks.iter().map(|(&c, (_, border))| (c, border)),
            |coord| self.chunks.get(&coord).map(|(_, border)| border),
        )?;
        let mut chunks = Vec::with_capacity(self.chunks.len());
        let mut borders = BTreeMap::new();
        for (coord, (far, border)) in self.chunks {
            chunks.push(far);
            borders.insert(coord, border);
        }
        for far in &mut chunks {
            write_border_normals(self.desc, far, |coord, x, z| {
                borders.get(&coord)?.height_q(x, z)
            });
        }
        TerrainFar::from_records(self.desc.cell_size, self.desc.height_step, chunks)
    }
}

impl TerrainDesc {
    /// Path of the derived far data file next to the chunk files.
    pub fn far_path(manifest_path: &VirtualPath) -> Result<VirtualPath, TerrainError> {
        let stem = Self::manifest_stem(manifest_path)?;
        VirtualPath::parse(&format!("{stem}.chunks/far.rvetfar"))
            .map_err(|error| TerrainError::InvalidManifestPath(error.to_string()))
    }
}

impl TerrainChunk {
    /// BLAKE3 of the uncompressed chunk: coordinate, height base and payload.
    pub fn content_hash(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&self.coord.x.to_le_bytes());
        hasher.update(&self.coord.z.to_le_bytes());
        hasher.update(&self.base.to_le_bytes());
        hasher.update(&self.payload());
        *hasher.finalize().as_bytes()
    }

    /// BLAKE3 of all absolute quantized heights. It does not depend on the base split,
    /// compression, layers or foliage.
    pub fn heights_hash(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(HEIGHTS_HASH_DOMAIN.len() + VERTEX_COUNT * 4);
        bytes.extend_from_slice(HEIGHTS_HASH_DOMAIN);
        for height in &self.heights {
            // Storage validation keeps every sum inside i32.
            let height = (i64::from(self.base) + i64::from(*height)) as i32;
            bytes.extend_from_slice(&height.to_le_bytes());
        }
        *blake3::hash(&bytes).as_bytes()
    }
}

/// Full resolution fingerprints for active physics shapes, independent of CPU residency.
#[derive(Clone, Debug)]
pub struct TerrainSeams {
    coord: ChunkCoord,
    edges: [[u8; 32]; 9],
}

impl TerrainSeams {
    pub fn new(chunk: &TerrainChunk) -> Self {
        Self {
            coord: chunk.coord(),
            edges: std::array::from_fn(|i| {
                if i == 4 {
                    [0; 32]
                } else {
                    *seam_hash(chunk, (i % 3) as i32 - 1, (i / 3) as i32 - 1).as_bytes()
                }
            }),
        }
    }
    pub fn validate(&self, other: &Self) -> Result<(), TerrainError> {
        let (dx, dz) = (
            i64::from(other.coord.x) - i64::from(self.coord.x),
            i64::from(other.coord.z) - i64::from(self.coord.z),
        );
        if (-1..=1).contains(&dx) && (-1..=1).contains(&dz) {
            let i = (4 + dx + 3 * dz) as usize;
            if self.edges[i] != other.edges[8 - i] {
                return Err(TerrainError::SeamMismatch {
                    a: self.coord,
                    b: other.coord,
                });
            }
        }
        Ok(())
    }
}

/// Heights next to the chunk edges and a digest of every shared edge and corner.
struct ChunkBorder {
    /// Columns x = 1 and x = 255, then rows z = 1 and z = 255.
    lines: [Vec<i64>; 4],
    /// Heights on the edges themselves: columns x = 0, x = 256, rows z = 0, z = 256.
    edges: [Vec<i64>; 4],
    seams: BTreeMap<(i32, i32), blake3::Hash>,
}

fn validate_borders<'a>(
    borders: impl Iterator<Item = (ChunkCoord, &'a ChunkBorder)>,
    get: impl Fn(ChunkCoord) -> Option<&'a ChunkBorder>,
) -> Result<(), TerrainError> {
    for (coord, border) in borders {
        for (dx, dz) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
            if let Some(other) = offset_coord(coord, dx, dz)
                && let Some(other_border) = get(other)
                && border.seam(dx, dz) != other_border.seam(-dx, -dz)
            {
                return Err(TerrainError::SeamMismatch { a: coord, b: other });
            }
        }
    }
    Ok(())
}

impl ChunkBorder {
    fn new(chunk: &TerrainChunk) -> Self {
        let height = |x, z| i64::from(chunk.base) + i64::from(chunk.heights[vertex_offset(x, z)]);
        let column = |x: usize| (0..CHUNK_VERTICES).map(|z| height(x, z)).collect();
        let row = |z: usize| (0..CHUNK_VERTICES).map(|x| height(x, z)).collect();
        let mut seams = BTreeMap::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                if (dx, dz) != (0, 0) {
                    seams.insert((dx, dz), seam_hash(chunk, dx, dz));
                }
            }
        }
        Self {
            lines: [
                column(1),
                column(CHUNK_CELLS - 1),
                row(1),
                row(CHUNK_CELLS - 1),
            ],
            edges: [column(0), column(CHUNK_CELLS), row(0), row(CHUNK_CELLS)],
            seams,
        }
    }

    fn seam(&self, dx: i32, dz: i32) -> blake3::Hash {
        self.seams[&(dx, dz)]
    }

    fn height_q(&self, x: usize, z: usize) -> Option<i64> {
        match (x, z) {
            (1, _) => Some(self.lines[0][z]),
            (_, 1) => Some(self.lines[2][x]),
            (0, _) => Some(self.edges[0][z]),
            (_, 0) => Some(self.edges[2][x]),
            (CHUNK_CELLS, _) => Some(self.edges[1][z]),
            (_, CHUNK_CELLS) => Some(self.edges[3][x]),
            _ if x == CHUNK_CELLS - 1 => Some(self.lines[1][z]),
            _ if z == CHUNK_CELLS - 1 => Some(self.lines[3][x]),
            _ => None,
        }
    }
}

/// Digest of heights and non-zero layer weights on the edge or corner towards (`dx`, `dz`).
fn seam_hash(chunk: &TerrainChunk, dx: i32, dz: i32) -> blake3::Hash {
    let axis = |offset| match offset {
        -1 => 0..=0,
        1 => CHUNK_CELLS..=CHUNK_CELLS,
        _ => 0..=CHUNK_CELLS,
    };
    let mut bytes = Vec::new();
    for z in axis(dz) {
        for x in axis(dx) {
            let index = vertex_offset(x, z);
            let height = i64::from(chunk.base) + i64::from(chunk.heights[index]);
            bytes.extend_from_slice(&height.to_le_bytes());
            let mut weights = chunk
                .palette
                .into_iter()
                .zip(chunk.weights[index])
                .filter(|(_, weight)| *weight != 0)
                .collect::<Vec<_>>();
            weights.sort_unstable();
            for (id, weight) in weights {
                bytes.extend_from_slice(&[id, weight]);
            }
            // Weights always sum to 255, so a zero pair ends the vertex unambiguously.
            bytes.extend_from_slice(&[0, 0]);
        }
    }
    blake3::hash(&bytes)
}

/// Fills everything except the normals of edge vertices.
fn far_interior(
    desc: &TerrainDesc,
    chunk: &TerrainChunk,
    source: TerrainFarSource,
) -> TerrainFarChunk {
    let height = |x, z| i64::from(chunk.base) + i64::from(chunk.heights[vertex_offset(x, z)]);
    let scale = normal_scale(desc);
    let mut heights = Vec::with_capacity(FAR_VERTEX_COUNT);
    let mut normals = Vec::with_capacity(FAR_VERTEX_COUNT);
    let mut weights = Vec::with_capacity(FAR_VERTEX_COUNT);
    for z in (0..=CHUNK_CELLS).step_by(FAR_VERTEX_STEP) {
        for x in (0..=CHUNK_CELLS).step_by(FAR_VERTEX_STEP) {
            heights.push(chunk.heights[vertex_offset(x, z)]);
            weights.push(chunk.weights[vertex_offset(x, z)]);
            normals.push(if is_edge(x) || is_edge(z) {
                [0; 2]
            } else {
                packed_normal(
                    height(x + 1, z) - height(x - 1, z),
                    height(x, z + 1) - height(x, z - 1),
                    scale,
                )
            });
        }
    }
    let low = heights.iter().copied().min().unwrap_or(0);
    for height in &mut heights {
        *height -= low;
    }
    let max = chunk.heights.iter().copied().max().unwrap_or(0);
    TerrainFarChunk {
        coord: chunk.coord,
        min_q: chunk.base,
        max_q: (i64::from(chunk.base) + i64::from(max)) as i32,
        base: (i64::from(chunk.base) + i64::from(low)) as i32,
        palette: chunk.palette,
        content_hash: source.content_hash,
        heights_hash: chunk.heights_hash(),
        file_len: source.file_len,
        heights,
        normals,
        weights,
    }
}

/// Computes edge normals the way the renderer does: from any chunk that covers the vertex next
/// to the edge, or from the edge height itself where the terrain ends.
fn write_border_normals(
    desc: &TerrainDesc,
    far: &mut TerrainFarChunk,
    height_q: impl Fn(ChunkCoord, usize, usize) -> Option<i64>,
) {
    const CELLS: i64 = CHUNK_CELLS as i64;
    let scale = normal_scale(desc);
    let coord = far.coord;
    let height = |x: i64, z: i64| {
        for dx in -1..=1 {
            let local_x = x - i64::from(dx) * CELLS;
            for dz in -1..=1 {
                let local_z = z - i64::from(dz) * CELLS;
                if (0..=CELLS).contains(&local_x)
                    && (0..=CELLS).contains(&local_z)
                    && let Some(source) = offset_coord(coord, dx, dz)
                    && let Some(height) = height_q(source, local_x as usize, local_z as usize)
                {
                    return height;
                }
            }
        }
        height_q(
            coord,
            x.clamp(0, CELLS) as usize,
            z.clamp(0, CELLS) as usize,
        )
        .expect("a chunk covers its own edge")
    };
    for row in 0..FAR_CHUNK_VERTICES {
        for column in 0..FAR_CHUNK_VERTICES {
            let (x, z) = (column * FAR_VERTEX_STEP, row * FAR_VERTEX_STEP);
            if is_edge(x) || is_edge(z) {
                let (x, z) = (x as i64, z as i64);
                far.normals[row * FAR_CHUNK_VERTICES + column] = packed_normal(
                    height(x + 1, z) - height(x - 1, z),
                    height(x, z + 1) - height(x, z - 1),
                    scale,
                );
            }
        }
    }
}

fn normal_scale(desc: &TerrainDesc) -> f64 {
    desc.height_step / (2.0 * f64::from(desc.cell_size as f32))
}

/// Matches the renderer's full-chunk normals bit for bit.
fn packed_normal(dx_q: i64, dz_q: i64, scale: f64) -> [i8; 2] {
    let dx = dx_q as f64 * scale;
    let dz = dz_q as f64 * scale;
    let length = (dx * dx + 1.0 + dz * dz).sqrt();
    [-dx / length, -dz / length]
        .map(|value| ((value as f32).clamp(-1.0, 1.0) * 127.0).round() as i8)
}

fn is_edge(local: usize) -> bool {
    local == 0 || local == CHUNK_CELLS
}

fn offset_coord(coord: ChunkCoord, dx: i32, dz: i32) -> Option<ChunkCoord> {
    Some(ChunkCoord::new(
        coord.x.checked_add(dx)?,
        coord.z.checked_add(dz)?,
    ))
}

/// The chunk itself and its eight neighbours.
fn neighborhood(coord: ChunkCoord) -> impl Iterator<Item = ChunkCoord> {
    (-1..=1).flat_map(move |dx| (-1..=1).filter_map(move |dz| offset_coord(coord, dx, dz)))
}

/// Pairs of local indices shared with the neighbour at `offset` along one axis.
fn shared_axis(offset: i32, last: usize) -> impl Iterator<Item = (usize, usize)> + Clone {
    let (count, a, b) = match offset {
        1 => (1, last, 0),
        -1 => (1, 0, last),
        _ => (last + 1, 0, 0),
    };
    (0..count).map(move |index| (a + index, b + index))
}

fn invalid(message: impl Into<String>) -> TerrainError {
    TerrainError::InvalidFarFile(message.into())
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    /// The caller checked the length of the whole record or header.
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let (head, tail) = self.0.split_at(N);
        self.0 = tail;
        head.try_into().unwrap()
    }
}

// V1 stores the source metadata inline. V2 supplies it from the verified index.
fn read_record(bytes: &[u8], indexed: Option<(TerrainFarSource, [u8; 32])>) -> TerrainFarChunk {
    let mut reader = Reader(bytes);
    let coord = ChunkCoord::new(
        i32::from_le_bytes(reader.take()),
        i32::from_le_bytes(reader.take()),
    );
    let min_q = i32::from_le_bytes(reader.take());
    let max_q = i32::from_le_bytes(reader.take());
    let base = i32::from_le_bytes(reader.take());
    let palette = reader.take();
    let (source, heights_hash) = indexed.unwrap_or_else(|| {
        let content_hash = reader.take();
        let heights_hash = reader.take();
        let file_len = u64::from_le_bytes(reader.take());
        (
            TerrainFarSource {
                file_len,
                content_hash,
            },
            heights_hash,
        )
    });
    TerrainFarChunk {
        coord,
        min_q,
        max_q,
        base,
        palette,
        content_hash: source.content_hash,
        heights_hash,
        file_len: source.file_len,
        heights: (0..FAR_VERTEX_COUNT)
            .map(|_| u16::from_le_bytes(reader.take()))
            .collect(),
        normals: (0..FAR_VERTEX_COUNT)
            .map(|_| reader.take::<2>().map(|value| value as i8))
            .collect(),
        weights: (0..FAR_VERTEX_COUNT).map(|_| reader.take()).collect(),
    }
}
