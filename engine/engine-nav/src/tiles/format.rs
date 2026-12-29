//! Файл `.rvenav` версии 2: заголовок, части плиток и индекс в конце.
//!
//! Плитка занимает два соседних диапазона: навигация для запросов и высоты всех клеток. Диапазоны
//! идут встык в порядке индекса, поэтому индекс хранит только длины и хеши.

use std::io::{Read, Seek, SeekFrom, Write};

use glam::{DVec2, DVec3, Vec3};

use super::bake::{MAX_INDEX_BYTES, MAX_TILE_HOPS};
use super::search::Side;
use super::{
    ARRIVED, ComponentInfo, ENTRY_CELLS, Edge, EntryInfo, Link, NavIndex, NavTile, Poly, Portal,
    SIDE, Section, TILE_CELLS, TileComponent, TileInfo, in_world, triangle_len,
};
use crate::{
    BakeError, MAX_DETAIL_TRIANGLES, MAX_NAV_POLYGONS, NavConfig, NavMesh, NavPolygon, NavPortal,
};

pub const NAV_FORMAT_VERSION: u16 = 2;
const MAGIC: &[u8; 8] = b"RVENAV\0\0";
const HEADER_SIZE: usize = 232;
const HEADER_HASHED: usize = HEADER_SIZE - 32;
/// Наибольшая длина одной части плитки.
const MAX_SECTION_BYTES: u32 = 64 * 1024 * 1024;
const INDEX_COUNTS: usize = 20;
const TILE_RECORD: usize = 112;
const COMPONENT_RECORD: usize = 16;
const ENTRY_RECORD: usize = 12;
const LINK_RECORD: usize = 12;
const TILE_COUNTS: usize = 16;
const POLY_RECORD: usize = 24;
const PORTAL_RECORD: usize = 16;
const EDGE_RECORD: usize = 12;

/// Ошибка чтения или записи бинарного `.rvenav`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavFormatError {
    InvalidMagic,
    UnsupportedVersion,
    Truncated,
    TrailingBytes,
    InvalidHeader,
    InvalidConfig,
    InvalidIndex,
    InvalidTile,
    InvalidPolygon,
    InvalidPortal,
    /// Хеш диапазона не совпал с записанным.
    Corrupted,
    BudgetExceeded,
    /// Файл не прочитан.
    Io(std::io::ErrorKind),
    Cancelled,
}

impl std::fmt::Display for NavFormatError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidMagic => "file is not a .rvenav navigation mesh",
            Self::UnsupportedVersion => ".rvenav format version is not supported",
            Self::Truncated => ".rvenav is truncated",
            Self::TrailingBytes => ".rvenav has trailing data",
            Self::InvalidHeader => ".rvenav has an invalid header",
            Self::InvalidConfig => ".rvenav has invalid bake parameters",
            Self::InvalidIndex => ".rvenav has an invalid tile index",
            Self::InvalidTile => ".rvenav has an invalid tile",
            Self::InvalidPolygon => ".rvenav has an invalid polygon",
            Self::InvalidPortal => ".rvenav has an invalid portal",
            Self::Corrupted => ".rvenav checksum does not match",
            Self::BudgetExceeded => ".rvenav exceeds the supported size",
            Self::Io(kind) => return write!(formatter, "cannot read .rvenav: {kind}"),
            Self::Cancelled => "reading .rvenav was cancelled",
        })
    }
}

impl std::error::Error for NavFormatError {}

impl From<std::io::Error> for NavFormatError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::UnexpectedEof => Self::Truncated,
            kind => Self::Io(kind),
        }
    }
}

/// Заголовок файла.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavHeader {
    pub config: NavConfig,
    /// Хеш входов запекания.
    pub input_hash: [u8; 32],
    pub(super) index: Section,
    pub file_len: u64,
}

impl NavHeader {
    pub const SIZE: usize = HEADER_SIZE;

    /// Разбирает первые [`Self::SIZE`] байт файла. Магия и версия проверяются раньше длины:
    /// короткий файл прежней версии даёт [`NavFormatError::UnsupportedVersion`].
    pub fn parse(bytes: &[u8]) -> Result<Self, NavFormatError> {
        let mut reader = Bytes(bytes);
        if reader.take(8)? != MAGIC {
            return Err(NavFormatError::InvalidMagic);
        }
        if reader.u16()? != NAV_FORMAT_VERSION {
            return Err(NavFormatError::UnsupportedVersion);
        }
        if bytes.len() < HEADER_SIZE {
            return Err(NavFormatError::Truncated);
        }
        let stored: [u8; 32] = bytes[HEADER_HASHED..HEADER_SIZE]
            .try_into()
            .expect("the header hash has 32 bytes");
        if blake3::hash(&bytes[..HEADER_HASHED]) != stored {
            return Err(NavFormatError::Corrupted);
        }
        if reader.take(6)? != [0; 6] {
            return Err(NavFormatError::InvalidHeader);
        }
        let config = read_config(&mut reader)?;
        config
            .validate()
            .map_err(|_| NavFormatError::InvalidConfig)?;
        let input_hash = reader.hash()?;
        let index = Section {
            offset: reader.u64()?,
            len: reader.u32()?,
            hash: {
                reader.take(4)?;
                reader.hash()?
            },
        };
        let file_len = reader.u64()?;
        if index.len as usize > MAX_INDEX_BYTES {
            return Err(NavFormatError::BudgetExceeded);
        }
        if index.offset < HEADER_SIZE as u64
            || index.offset.checked_add(u64::from(index.len)) != Some(file_len)
        {
            return Err(NavFormatError::InvalidHeader);
        }
        Ok(Self {
            config,
            input_hash,
            index,
            file_len,
        })
    }

    /// Диапазон индекса в файле.
    pub fn index_range(&self) -> std::ops::Range<u64> {
        self.index.range()
    }
}

/// Файл с разобранным индексом; плитки читаются отдельно.
#[derive(Clone, Debug)]
pub struct NavFile {
    pub header: NavHeader,
    pub(super) index: NavIndex,
}

impl NavFile {
    /// Собирает файл из заголовка и байтов [`NavHeader::index_range`].
    pub fn parse(header: NavHeader, index: &[u8]) -> Result<Self, NavFormatError> {
        check_section(&header.index, index)?;
        Ok(Self {
            index: decode_index(index, header.index.offset)?,
            header,
        })
    }

    pub fn read(input: &mut (impl Read + Seek)) -> Result<Self, NavFormatError> {
        Self::read_header_and_index(input, None)
    }

    fn read_header_and_index(
        input: &mut (impl Read + Seek),
        digest: Option<&mut blake3::Hasher>,
    ) -> Result<Self, NavFormatError> {
        let mut bytes = Vec::with_capacity(HEADER_SIZE);
        input.seek(SeekFrom::Start(0))?;
        input.take(HEADER_SIZE as u64).read_to_end(&mut bytes)?;
        let header = NavHeader::parse(&bytes)?;
        if let Some(hash) = digest {
            hash.update(&bytes);
        }
        let len = input.seek(SeekFrom::End(0))?;
        if len != header.file_len {
            return Err(if len < header.file_len {
                NavFormatError::Truncated
            } else {
                NavFormatError::TrailingBytes
            });
        }
        let index = read_section(input, &header.index)?;
        Self::parse(header, &index)
    }

    pub fn tile_count(&self) -> usize {
        self.index.tiles.len()
    }

    pub fn polygon_count(&self) -> usize {
        self.index
            .tiles
            .iter()
            .map(|tile| tile.polys as usize)
            .sum()
    }

    /// Собирает целую сетку в `f32` относительно `origin`: порталы плиток и швов становятся
    /// порталами одной сетки.
    pub fn read_mesh(
        &self,
        input: &mut (impl Read + Seek),
        origin: DVec3,
    ) -> Result<NavMesh, NavFormatError> {
        let cell = f64::from(self.header.config.cell_size);
        let polygon_count = self.polygon_count();
        if polygon_count > MAX_NAV_POLYGONS {
            return Err(NavFormatError::BudgetExceeded);
        }
        let mut mesh = NavMesh {
            config: self.header.config,
            bounds_min: Vec3::splat(f32::INFINITY),
            bounds_max: Vec3::splat(f32::NEG_INFINITY),
            input_hash: self.header.input_hash,
            vertices: Vec::new(),
            polygons: Vec::with_capacity(polygon_count),
            portals: Vec::new(),
        };
        let place = |info: &TileInfo, point: DVec2, y: f64| {
            DVec3::new(
                ((info.x * TILE_CELLS) as f64 + point.x) * cell - origin.x,
                info.base_y + y - origin.y,
                ((info.z * TILE_CELLS) as f64 + point.y) * cell - origin.z,
            )
            .as_vec3()
        };
        let mut first_poly = Vec::with_capacity(self.index.tiles.len());
        let mut borders: Vec<(Vec<Edge>, Vec<Poly>)> = Vec::new();
        for (number, info) in self.index.tiles.iter().enumerate() {
            let tile = decode_tile(&read_section(input, &info.nav)?, &self.index, number as u32)?;
            let detail = decode_detail(&read_section(input, &info.detail)?, &tile)?;
            let first = mesh.polygons.len() as u32;
            first_poly.push(first);
            let mut heights = detail.iter();
            for (index, poly) in tile.polys.iter().enumerate() {
                let (columns, rows) = grid(poly);
                if mesh.vertices.len() + columns * rows > MAX_DETAIL_TRIANGLES * 3 {
                    return Err(NavFormatError::BudgetExceeded);
                }
                let base = mesh.vertices.len() as u32;
                for z in 0..rows {
                    for (x, y) in (0..columns).zip(&mut heights) {
                        let point = poly.low() + DVec2::new(x as f64, z as f64);
                        let vertex = place(info, point, f64::from(*y));
                        mesh.bounds_min = mesh.bounds_min.min(vertex);
                        mesh.bounds_max = mesh.bounds_max.max(vertex);
                        mesh.vertices.push(vertex);
                    }
                }
                let at = |x: usize, z: usize| base + (z * columns + x) as u32;
                let mut detail_triangles = Vec::with_capacity((columns - 1) * (rows - 1) * 2);
                for z in 0..rows - 1 {
                    for x in 0..columns - 1 {
                        detail_triangles.push([at(x, z), at(x + 1, z), at(x + 1, z + 1)]);
                        detail_triangles.push([at(x, z), at(x + 1, z + 1), at(x, z + 1)]);
                    }
                }
                mesh.polygons.push(NavPolygon {
                    vertices: vec![
                        at(0, 0),
                        at(columns - 1, 0),
                        at(columns - 1, rows - 1),
                        at(0, rows - 1),
                    ],
                    region: info.first_component + tile.component_of(index as u32) + 1,
                    detail_triangles,
                });
            }
            for portal in &tile.portals {
                let side = Side::of(portal, true);
                let y = |point| tile.polys[portal.a as usize].height(point);
                mesh.portals.push(NavPortal {
                    from: first + portal.a,
                    to: first + portal.b,
                    left: place(info, side.left, y(side.left)),
                    right: place(info, side.right, y(side.right)),
                });
            }
            borders.push((tile.edges, tile.polys));
        }
        for link in &self.index.links {
            let tiles = [link.a, link.b].map(|entry| self.index.tile_of_entry(entry) as usize);
            let edges = |side: usize, entry: u32| {
                let local = entry - self.index.tiles[tiles[side]].first_entry;
                borders[tiles[side]]
                    .0
                    .iter()
                    .filter(move |edge| edge.entry == local)
            };
            let side = self.index.entries[link.a as usize].side;
            for a in edges(0, link.a) {
                for b in edges(1, link.b) {
                    let start = link.start.max(a.start).max(b.start);
                    let end = link.end.min(a.end).min(b.end);
                    if start >= end {
                        continue;
                    }
                    let portal = Portal {
                        a: 0,
                        b: 0,
                        axis: side / 2,
                        line: SIDE,
                        start,
                        end,
                    };
                    let gate = Side::of(&portal, true);
                    let info = &self.index.tiles[tiles[0]];
                    let y = |point| borders[tiles[0]].1[a.poly as usize].height(point);
                    mesh.portals.push(NavPortal {
                        from: first_poly[tiles[0]] + a.poly,
                        to: first_poly[tiles[1]] + b.poly,
                        left: place(info, gate.left, y(gate.left)),
                        right: place(info, gate.right, y(gate.right)),
                    });
                }
            }
        }
        Ok(mesh)
    }
}

/// Проверяет файл целиком, держа в памяти индекс и одну плитку. С `expected_hash` файл других
/// входов отклоняется до чтения плиток: результат `Ok(false)`.
pub fn verify_nav_file(
    input: &mut (impl Read + Seek),
    expected_hash: Option<[u8; 32]>,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, NavFormatError> {
    Ok(verify_sections(input, expected_hash, cancelled, None)?.is_some())
}

/// Length and BLAKE3 of the verified file bytes in wire order. A stale input
/// hash returns None without reading tiles. No second pass over tile data.
pub fn verify_nav_revision(
    input: &mut (impl Read + Seek),
    expected_hash: [u8; 32],
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<(u64, [u8; 32])>, NavFormatError> {
    let mut digest = blake3::Hasher::new();
    Ok(
        verify_sections(input, Some(expected_hash), cancelled, Some(&mut digest))?
            .map(|len| (len, *digest.finalize().as_bytes())),
    )
}

fn verify_sections(
    input: &mut (impl Read + Seek),
    expected_hash: Option<[u8; 32]>,
    cancelled: &dyn Fn() -> bool,
    mut digest: Option<&mut blake3::Hasher>,
) -> Result<Option<u64>, NavFormatError> {
    let file = NavFile::read_header_and_index(input, digest.as_deref_mut())?;
    if expected_hash.is_some_and(|expected| expected != file.header.input_hash) {
        return Ok(None);
    }
    for (number, info) in file.index.tiles.iter().enumerate() {
        if cancelled() {
            return Err(NavFormatError::Cancelled);
        }
        let nav = read_section(input, &info.nav)?;
        if let Some(hash) = digest.as_deref_mut() {
            hash.update(&nav);
        }
        let tile = decode_tile(&nav, &file.index, number as u32)?;
        drop(nav);
        let detail = read_section(input, &info.detail)?;
        if let Some(hash) = digest.as_deref_mut() {
            hash.update(&detail);
        }
        decode_detail(&detail, &tile)?;
    }
    if let Some(hash) = digest {
        // Re-read just the index against its original checksum instead of
        // retaining a second copy of it while verifying the tiles.
        drop(file.index);
        hash.update(&read_section(input, &file.header.index)?);
    }
    Ok(Some(file.header.file_len))
}

pub(super) fn check_section(section: &Section, bytes: &[u8]) -> Result<(), NavFormatError> {
    if bytes.len() != section.len as usize {
        return Err(NavFormatError::Truncated);
    }
    if blake3::hash(bytes) != section.hash {
        return Err(NavFormatError::Corrupted);
    }
    Ok(())
}

fn read_section(
    input: &mut (impl Read + Seek),
    section: &Section,
) -> Result<Vec<u8>, NavFormatError> {
    input.seek(SeekFrom::Start(section.offset))?;
    let mut bytes = vec![0; section.len as usize];
    input.read_exact(&mut bytes)?;
    check_section(section, &bytes)?;
    Ok(bytes)
}

/// Последовательная запись файла: заголовок дописывается последним.
pub(super) struct NavWriter<'a, W> {
    output: &'a mut W,
    config: NavConfig,
    input_hash: [u8; 32],
    start: u64,
    offset: u64,
}

impl<'a, W: Write + Seek> NavWriter<'a, W> {
    pub fn new(
        output: &'a mut W,
        config: NavConfig,
        input_hash: [u8; 32],
    ) -> Result<Self, BakeError> {
        let start = output.stream_position().map_err(write_error)?;
        output.write_all(&[0; HEADER_SIZE]).map_err(write_error)?;
        Ok(Self {
            output,
            config,
            input_hash,
            start,
            offset: HEADER_SIZE as u64,
        })
    }

    fn section(&mut self, bytes: &[u8]) -> Result<Section, BakeError> {
        let section = Section {
            offset: self.offset,
            len: bytes.len() as u32,
            hash: *blake3::hash(bytes).as_bytes(),
        };
        self.output.write_all(bytes).map_err(write_error)?;
        self.offset += bytes.len() as u64;
        Ok(section)
    }

    /// Записывает навигацию плитки и высоты её клеток.
    pub fn tile(&mut self, tile: &NavTile, detail: &[f32]) -> Result<[Section; 2], BakeError> {
        let nav_len = TILE_COUNTS
            + tile.components.len() * 8
            + tile.polys.len() * POLY_RECORD
            + tile.portals.len() * PORTAL_RECORD
            + tile.edges.len() * EDGE_RECORD
            + size_of_val(&tile.hops[..]);
        if nav_len.max(size_of_val(detail)) > MAX_SECTION_BYTES as usize {
            return Err(BakeError::TileTooComplex);
        }
        let nav = encode_tile(tile, nav_len);
        debug_assert_eq!(nav.len(), nav_len);
        let detail: Vec<u8> = detail.iter().flat_map(|y| y.to_le_bytes()).collect();
        Ok([self.section(&nav)?, self.section(&detail)?])
    }

    pub fn finish(mut self, index: &NavIndex) -> Result<u64, BakeError> {
        let len = INDEX_COUNTS
            + index.tiles.len() * TILE_RECORD
            + index.components.len() * COMPONENT_RECORD
            + index.entries.len() * ENTRY_RECORD
            + index.links.len() * LINK_RECORD
            + size_of_val(&index.costs[..]);
        if len > MAX_INDEX_BYTES {
            return Err(BakeError::IndexTooLarge);
        }
        let index = encode_index(index, len);
        debug_assert_eq!(index.len(), len);
        let index = self.section(&index)?;
        let mut header = Vec::with_capacity(HEADER_SIZE);
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&NAV_FORMAT_VERSION.to_le_bytes());
        header.extend_from_slice(&[0; 6]);
        push_config(&mut header, self.config);
        header.extend_from_slice(&self.input_hash);
        header.extend_from_slice(&index.offset.to_le_bytes());
        push_u32(&mut header, index.len);
        push_u32(&mut header, 0);
        header.extend_from_slice(&index.hash);
        header.extend_from_slice(&self.offset.to_le_bytes());
        header.resize(HEADER_HASHED, 0);
        header.extend_from_slice(blake3::hash(&header).as_bytes());
        let end = self.start + self.offset;
        self.output
            .seek(SeekFrom::Start(self.start))
            .and_then(|_| self.output.write_all(&header))
            .and_then(|()| self.output.seek(SeekFrom::Start(end)))
            .and_then(|_| self.output.flush())
            .map_err(write_error)?;
        Ok(self.offset)
    }
}

fn write_error(error: std::io::Error) -> BakeError {
    BakeError::Write(error.kind())
}

fn encode_tile(tile: &NavTile, len: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(len);
    for count in [
        tile.components.len(),
        tile.polys.len(),
        tile.portals.len(),
        tile.edges.len(),
    ] {
        push_u32(&mut bytes, count as u32);
    }
    for component in &tile.components {
        push_u32(&mut bytes, component.polys);
        push_u32(&mut bytes, component.entries);
    }
    for poly in &tile.polys {
        push_u16s(&mut bytes, &poly.min);
        push_u16s(&mut bytes, &poly.max);
        for y in poly.y {
            bytes.extend_from_slice(&y.to_le_bytes());
        }
    }
    for portal in &tile.portals {
        push_u32(&mut bytes, portal.a);
        push_u32(&mut bytes, portal.b);
        push_u16s(
            &mut bytes,
            &[
                u16::from(portal.axis),
                portal.line,
                portal.start,
                portal.end,
            ],
        );
    }
    for edge in &tile.edges {
        push_u32(&mut bytes, edge.entry);
        push_u32(&mut bytes, edge.poly);
        push_u16s(&mut bytes, &[edge.start, edge.end]);
    }
    push_u16s(&mut bytes, &tile.hops);
    bytes
}

/// Разбирает и проверяет плитку `number` по индексу. Размеры сверяются до выделения памяти.
pub(super) fn decode_tile(
    bytes: &[u8],
    index: &NavIndex,
    number: u32,
) -> Result<NavTile, NavFormatError> {
    const INVALID: NavFormatError = NavFormatError::InvalidTile;
    let info = &index.tiles[number as usize];
    let mut reader = Bytes(bytes);
    let mut counts = [0_usize; TILE_COUNTS / 4];
    for count in &mut counts {
        *count = reader.u32()? as usize;
    }
    let [component_count, poly_count, portal_count, edge_count] = counts;
    if component_count != info.components as usize || poly_count != info.polys as usize {
        return Err(INVALID);
    }
    let known = component_count as u64 * 8
        + poly_count as u64 * POLY_RECORD as u64
        + portal_count as u64 * PORTAL_RECORD as u64
        + edge_count as u64 * EDGE_RECORD as u64;
    if known > reader.0.len() as u64 {
        return Err(NavFormatError::Truncated);
    }
    let mut tile = NavTile::default();
    tile.components.reserve_exact(component_count);
    let mut first = TileComponent {
        first_poly: 0,
        polys: 0,
        first_entry: 0,
        entries: 0,
        first_hop: 0,
    };
    let infos = &index.components[info.first_component as usize..][..component_count];
    let mut hops = 0_usize;
    for component in infos {
        let polys = reader.u32()?;
        let entries = reader.u32()?;
        first.polys = polys;
        first.entries = entries;
        first.first_hop = hops as u32;
        tile.components.push(first);
        hops = (polys as usize)
            .checked_mul(entries as usize)
            .and_then(|count| count.checked_add(hops))
            .filter(|&count| count <= MAX_TILE_HOPS)
            .ok_or(NavFormatError::BudgetExceeded)?;
        first.first_poly = first.first_poly.checked_add(polys).ok_or(INVALID)?;
        first.first_entry = first.first_entry.checked_add(entries).ok_or(INVALID)?;
        if polys == 0 || entries != component.entries {
            return Err(INVALID);
        }
    }
    if first.first_poly as usize != poly_count {
        return Err(INVALID);
    }
    tile.polys.reserve_exact(poly_count);
    for _ in 0..poly_count {
        let poly = Poly {
            min: [reader.u16()?, reader.u16()?],
            max: [reader.u16()?, reader.u16()?],
            y: [reader.f32()?, reader.f32()?, reader.f32()?, reader.f32()?],
        };
        if (0..2).any(|axis| poly.min[axis] >= poly.max[axis] || poly.max[axis] > SIDE)
            || poly
                .y
                .iter()
                .any(|y| !(info.min_y..=info.max_y).contains(y))
        {
            return Err(INVALID);
        }
        tile.polys.push(poly);
    }
    tile.portals.reserve_exact(portal_count);
    for _ in 0..portal_count {
        let (a, b) = (reader.u32()?, reader.u32()?);
        let (axis, line) = (reader.u16()?, reader.u16()?);
        let (start, end) = (reader.u16()?, reader.u16()?);
        let axis = usize::from(axis);
        let (Some(low), Some(high)) = (tile.polys.get(a as usize), tile.polys.get(b as usize))
        else {
            return Err(INVALID);
        };
        if axis > 1
            || low.max[axis] != line
            || high.min[axis] != line
            || start >= end
            || start < low.min[1 - axis].max(high.min[1 - axis])
            || end > low.max[1 - axis].min(high.max[1 - axis])
            || tile.component_of(a) != tile.component_of(b)
        {
            return Err(INVALID);
        }
        tile.portals.push(Portal {
            a,
            b,
            axis: axis as u8,
            line,
            start,
            end,
        });
    }
    tile.edges.reserve_exact(edge_count);
    let entries = &index.entries[info.first_entry as usize..][..first.first_entry as usize];
    for _ in 0..edge_count {
        tile.edges.push(Edge {
            entry: reader.u32()?,
            poly: reader.u32()?,
            start: reader.u16()?,
            end: reader.u16()?,
        });
    }
    let mut edges = tile.edges.iter().peekable();
    for (number, entry) in entries.iter().enumerate() {
        let axis = usize::from(entry.side / 2);
        let mut cell = entry.start;
        while cell < entry.end {
            let edge = edges
                .next_if(|edge| edge.entry as usize == number && edge.start == cell)
                .ok_or(INVALID)?;
            let poly = tile.polys.get(edge.poly as usize).ok_or(INVALID)?;
            let touches = if entry.side % 2 == 0 {
                poly.min[axis] == 0
            } else {
                poly.max[axis] == SIDE
            };
            if !touches
                || edge.end <= edge.start
                || edge.end > entry.end
                || edge.start < poly.min[1 - axis]
                || edge.end > poly.max[1 - axis]
                || tile.component_of(edge.poly) + info.first_component != entry.component
            {
                return Err(INVALID);
            }
            cell = edge.end;
        }
    }
    if edges.next().is_some() || !tile.index_links() {
        return Err(INVALID);
    }
    if reader.0.len() != hops * 2 {
        return Err(if reader.0.len() < hops * 2 {
            NavFormatError::Truncated
        } else {
            NavFormatError::TrailingBytes
        });
    }
    tile.hops.reserve_exact(hops);
    for component in &tile.components {
        for entry in component.first_entry..component.first_entry + component.entries {
            for poly in component.first_poly..component.first_poly + component.polys {
                let hop = reader.u16()?;
                let valid = if hop == ARRIVED {
                    tile.entry_edges(entry).iter().any(|edge| edge.poly == poly)
                } else {
                    usize::from(hop) < tile.links(poly).len()
                };
                if !valid {
                    return Err(INVALID);
                }
                tile.hops.push(hop);
            }
        }
    }
    Ok(tile)
}

/// Число вершин высот полигона по X и Z.
fn grid(poly: &Poly) -> (usize, usize) {
    (
        usize::from(poly.max[0] - poly.min[0]) + 1,
        usize::from(poly.max[1] - poly.min[1]) + 1,
    )
}

fn decode_detail(bytes: &[u8], tile: &NavTile) -> Result<Vec<f32>, NavFormatError> {
    let count: usize = tile
        .polys
        .iter()
        .map(|poly| grid(poly).0 * grid(poly).1)
        .sum();
    if bytes.len() != count * 4 {
        return Err(NavFormatError::InvalidTile);
    }
    let mut reader = Bytes(bytes);
    let heights = (0..count)
        .map(|_| reader.f32())
        .collect::<Result<Vec<_>, _>>()?;
    if heights.iter().any(|height| !height.is_finite()) {
        return Err(NavFormatError::InvalidTile);
    }
    Ok(heights)
}

fn encode_index(index: &NavIndex, len: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(len);
    for count in [
        index.tiles.len(),
        index.components.len(),
        index.entries.len(),
        index.links.len(),
        index.costs.len(),
    ] {
        push_u32(&mut bytes, count as u32);
    }
    for tile in &index.tiles {
        bytes.extend_from_slice(&tile.x.to_le_bytes());
        bytes.extend_from_slice(&tile.z.to_le_bytes());
        bytes.extend_from_slice(&tile.base_y.to_le_bytes());
        bytes.extend_from_slice(&tile.min_y.to_le_bytes());
        bytes.extend_from_slice(&tile.max_y.to_le_bytes());
        push_u32(&mut bytes, tile.nav.len);
        push_u32(&mut bytes, tile.detail.len);
        bytes.extend_from_slice(&tile.nav.hash);
        bytes.extend_from_slice(&tile.detail.hash);
        push_u32(&mut bytes, tile.polys);
        push_u32(&mut bytes, tile.components);
    }
    for component in &index.components {
        push_u32(&mut bytes, component.island);
        push_u16s(&mut bytes, &component.min);
        push_u16s(&mut bytes, &component.max);
        push_u32(&mut bytes, component.entries);
    }
    for entry in &index.entries {
        push_u16s(
            &mut bytes,
            &[u16::from(entry.side), entry.start, entry.end, 0],
        );
        bytes.extend_from_slice(&entry.y.to_le_bytes());
    }
    for link in &index.links {
        push_u32(&mut bytes, link.a);
        push_u32(&mut bytes, link.b);
        push_u16s(&mut bytes, &[link.start, link.end]);
    }
    push_u16s(&mut bytes, &index.costs);
    bytes
}

fn decode_index(bytes: &[u8], end: u64) -> Result<NavIndex, NavFormatError> {
    const INVALID: NavFormatError = NavFormatError::InvalidIndex;
    let mut reader = Bytes(bytes);
    let mut counts = [0_usize; INDEX_COUNTS / 4];
    for count in &mut counts {
        *count = reader.u32()? as usize;
    }
    let [tiles, components, entries, links, costs] = counts;
    let expected = tiles as u64 * TILE_RECORD as u64
        + components as u64 * COMPONENT_RECORD as u64
        + entries as u64 * ENTRY_RECORD as u64
        + links as u64 * LINK_RECORD as u64
        + costs as u64 * 2;
    let len = reader.0.len() as u64;
    if len != expected {
        return Err(if len < expected {
            NavFormatError::Truncated
        } else {
            NavFormatError::TrailingBytes
        });
    }
    let memory = tiles * size_of::<TileInfo>()
        + components * size_of::<ComponentInfo>()
        + entries * (size_of::<EntryInfo>() + 4)
        + links * (size_of::<Link>() + 8)
        + costs * 2;
    if memory > MAX_INDEX_BYTES {
        return Err(NavFormatError::BudgetExceeded);
    }
    let mut index = NavIndex::default();
    index.tiles.reserve_exact(tiles);
    let mut offset = HEADER_SIZE as u64;
    let mut first_component = 0_u32;
    for _ in 0..tiles {
        let (x, z, base_y) = (reader.i64()?, reader.i64()?, reader.f64()?);
        let (min_y, max_y) = (reader.f32()?, reader.f32()?);
        let (nav_len, detail_len) = (reader.u32()?, reader.u32()?);
        let hashes = [reader.hash()?, reader.hash()?];
        let (polys, components) = (reader.u32()?, reader.u32()?);
        let mut section = |len: u32, hash| {
            let section = Section { offset, len, hash };
            offset += u64::from(len);
            section
        };
        let tile = TileInfo {
            x,
            z,
            base_y,
            min_y,
            max_y,
            nav: section(nav_len, hashes[0]),
            detail: section(detail_len, hashes[1]),
            polys,
            first_component,
            components,
            first_entry: 0,
        };
        let ordered = index.tiles.last().is_none_or(|last| {
            (last.z, last.x) < (z, x) || (last.z, last.x) == (z, x) && last.base_y < base_y
        });
        if !ordered
            || !in_world([x, z])
            || !base_y.is_finite()
            || !min_y.is_finite()
            || !max_y.is_finite()
            || nav_len.max(detail_len) > MAX_SECTION_BYTES
            || polys == 0
            || polys as usize > MAX_NAV_POLYGONS
            || components == 0
        {
            return Err(INVALID);
        }
        first_component = first_component.checked_add(components).ok_or(INVALID)?;
        index.tiles.push(tile);
    }
    if tiles == 0 || offset != end || first_component as usize != components {
        return Err(INVALID);
    }
    index.components.reserve_exact(components);
    let (mut first_entry, mut first_cost) = (0_u32, 0_usize);
    for (number, tile) in index.tiles.iter_mut().enumerate() {
        tile.first_entry = first_entry;
        for _ in 0..tile.components {
            let island = reader.u32()?;
            let min = [reader.u16()?, reader.u16()?];
            let max = [reader.u16()?, reader.u16()?];
            let count = reader.u32()?;
            if island as usize >= components
                || (0..2).any(|axis| min[axis] >= max[axis] || max[axis] > SIDE)
                || count as usize > entries
            {
                return Err(INVALID);
            }
            index.components.push(ComponentInfo {
                tile: number as u32,
                island,
                min,
                max,
                first_entry,
                entries: count,
                first_cost: first_cost as u32,
            });
            first_entry = first_entry.checked_add(count).ok_or(INVALID)?;
            first_cost += triangle_len(count);
            if first_cost > costs {
                return Err(INVALID);
            }
        }
    }
    if first_entry as usize != entries || first_cost != costs {
        return Err(INVALID);
    }
    index.entries.reserve_exact(entries);
    for (number, component) in index.components.iter().enumerate() {
        for _ in 0..component.entries {
            let (side, start, end) = (reader.u16()?, reader.u16()?, reader.u16()?);
            reader.u16()?;
            let y = reader.f32()?;
            if side > 3 || start >= end || end > SIDE || end - start > ENTRY_CELLS || !y.is_finite()
            {
                return Err(INVALID);
            }
            index.entries.push(EntryInfo {
                component: number as u32,
                side: side as u8,
                start,
                end,
                y,
            });
        }
    }
    index.links.reserve_exact(links);
    for _ in 0..links {
        let link = Link {
            a: reader.u32()?,
            b: reader.u32()?,
            start: reader.u16()?,
            end: reader.u16()?,
        };
        let (Some(a), Some(b)) = (
            index.entries.get(link.a as usize),
            index.entries.get(link.b as usize),
        ) else {
            return Err(INVALID);
        };
        let component = |entry: &EntryInfo| &index.components[entry.component as usize];
        let tile = |entry: &EntryInfo| &index.tiles[component(entry).tile as usize];
        let step = (tile(b).x - tile(a).x, tile(b).z - tile(a).z);
        let expected = if a.side == 1 { (1, 0) } else { (0, 1) };
        if a.side % 2 == 0
            || b.side + 1 != a.side
            || step != expected
            || link.start >= link.end
            || link.start < a.start.max(b.start)
            || link.end > a.end.min(b.end)
            || component(a).island != component(b).island
        {
            return Err(INVALID);
        }
        index.links.push(link);
    }
    index.costs.reserve_exact(costs);
    for _ in 0..costs {
        index.costs.push(reader.u16()?);
    }
    index.index_links();
    Ok(index)
}

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u16s(bytes: &mut Vec<u8>, values: &[u16]) {
    bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
}

fn push_config(bytes: &mut Vec<u8>, config: NavConfig) {
    for value in [
        config.cell_size,
        config.cell_height,
        config.agent_radius,
        config.agent_height,
        config.max_climb,
        config.max_slope,
        config.edge_max_len,
        config.edge_max_error,
        config.detail_sample_distance,
        config.detail_sample_max_error,
    ] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    push_u32(bytes, config.region_min_size);
    push_u32(bytes, config.region_merge_size);
    push_u32(bytes, u32::from(config.verts_per_poly));
}

fn read_config(reader: &mut Bytes<'_>) -> Result<NavConfig, NavFormatError> {
    Ok(NavConfig {
        cell_size: reader.f32()?,
        cell_height: reader.f32()?,
        agent_radius: reader.f32()?,
        agent_height: reader.f32()?,
        max_climb: reader.f32()?,
        max_slope: reader.f32()?,
        edge_max_len: reader.f32()?,
        edge_max_error: reader.f32()?,
        detail_sample_distance: reader.f32()?,
        detail_sample_max_error: reader.f32()?,
        region_min_size: reader.u32()?,
        region_merge_size: reader.u32()?,
        verts_per_poly: reader
            .u32()?
            .try_into()
            .map_err(|_| NavFormatError::InvalidConfig)?,
    })
}

/// Непрочитанный остаток байтов.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], NavFormatError> {
        let (head, rest) = self
            .0
            .split_at_checked(count)
            .ok_or(NavFormatError::Truncated)?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], NavFormatError> {
        Ok(self
            .take(N)?
            .try_into()
            .expect("take returns the requested length"))
    }

    fn u16(&mut self) -> Result<u16, NavFormatError> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, NavFormatError> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, NavFormatError> {
        self.array().map(u64::from_le_bytes)
    }

    fn i64(&mut self) -> Result<i64, NavFormatError> {
        self.array().map(i64::from_le_bytes)
    }

    fn f32(&mut self) -> Result<f32, NavFormatError> {
        self.array().map(f32::from_le_bytes)
    }

    fn f64(&mut self) -> Result<f64, NavFormatError> {
        self.array().map(f64::from_le_bytes)
    }

    fn hash(&mut self) -> Result<[u8; 32], NavFormatError> {
        self.array()
    }
}
