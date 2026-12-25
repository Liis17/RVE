use glam::Vec3;

use crate::NavConfig;
use crate::navmesh::{MAX_DETAIL_TRIANGLES, MAX_NAV_POLYGONS, NavMesh, NavPolygon, NavPortal};

pub const NAV_FORMAT_VERSION: u16 = 1;
const MAGIC: &[u8; 8] = b"RVENAV\0\0";
const HEADER_SIZE: usize = 140;
const MAX_NAV_VERTICES: usize = MAX_DETAIL_TRIANGLES * 3;
const MAX_NAV_PORTALS: usize = MAX_NAV_POLYGONS * 8;
const MAX_NAV_FILE_BYTES: usize = 192 * 1024 * 1024;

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
    InvalidPolygon,
    InvalidPortal,
    BudgetExceeded,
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
            Self::InvalidIndex => ".rvenav has an index out of range",
            Self::InvalidPolygon => ".rvenav has an invalid polygon",
            Self::InvalidPortal => ".rvenav has an invalid portal",
            Self::BudgetExceeded => ".rvenav exceeds the supported size",
        })
    }
}

impl std::error::Error for NavFormatError {}

#[derive(Clone, Copy)]
struct Header {
    config: NavConfig,
    bounds_min: Vec3,
    bounds_max: Vec3,
    input_hash: [u8; 32],
    vertex_count: usize,
    polygon_count: usize,
    portal_count: usize,
    detail_triangle_count: usize,
}

pub(crate) fn encode(mesh: &NavMesh) -> Result<Vec<u8>, NavFormatError> {
    validate_mesh(mesh)?;
    let detail_triangle_count = mesh.detail_triangle_count();
    let encoded_len = encoded_len(mesh)?;
    if encoded_len > MAX_NAV_FILE_BYTES {
        return Err(NavFormatError::BudgetExceeded);
    }
    let mut bytes = Vec::with_capacity(encoded_len);
    bytes.extend_from_slice(MAGIC);
    push_u16(&mut bytes, NAV_FORMAT_VERSION);
    push_u16(&mut bytes, 0);
    push_u32(&mut bytes, 0);
    push_config(&mut bytes, mesh.config);
    push_vec3(&mut bytes, mesh.bounds_min);
    push_vec3(&mut bytes, mesh.bounds_max);
    bytes.extend_from_slice(&mesh.input_hash);
    push_u32(&mut bytes, mesh.vertices.len() as u32);
    push_u32(&mut bytes, mesh.polygons.len() as u32);
    push_u32(&mut bytes, mesh.portals.len() as u32);
    push_u32(&mut bytes, detail_triangle_count as u32);
    debug_assert_eq!(bytes.len(), HEADER_SIZE);

    for vertex in &mesh.vertices {
        push_vec3(&mut bytes, *vertex);
    }
    for polygon in &mesh.polygons {
        push_u32(&mut bytes, polygon.region);
        bytes.push(polygon.vertices.len() as u8);
        bytes.extend_from_slice(&[0; 3]);
        push_u32(&mut bytes, polygon.detail_triangles.len() as u32);
        for &vertex in &polygon.vertices {
            push_u32(&mut bytes, vertex);
        }
        for triangle in &polygon.detail_triangles {
            for &vertex in triangle {
                push_u32(&mut bytes, vertex);
            }
        }
    }
    for portal in &mesh.portals {
        push_u32(&mut bytes, portal.from);
        push_u32(&mut bytes, portal.to);
        push_vec3(&mut bytes, portal.left);
        push_vec3(&mut bytes, portal.right);
    }
    debug_assert_eq!(bytes.len(), encoded_len);
    Ok(bytes)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<NavMesh, NavFormatError> {
    if bytes.len() > MAX_NAV_FILE_BYTES {
        return Err(NavFormatError::BudgetExceeded);
    }
    if bytes.len() < HEADER_SIZE {
        return Err(NavFormatError::Truncated);
    }
    let (header, mut offset) = read_header(bytes)?;
    check_counts(header)?;
    let vertex_bytes = checked_mul(header.vertex_count, 12)?;
    let after_vertices = offset
        .checked_add(vertex_bytes)
        .ok_or(NavFormatError::BudgetExceeded)?;
    if after_vertices > bytes.len() {
        return Err(NavFormatError::Truncated);
    }
    for _ in 0..header.vertex_count {
        let vertex = read_vec3(bytes, &mut offset)?;
        if !vertex.is_finite() {
            return Err(NavFormatError::InvalidHeader);
        }
    }

    let mut detail_sum = 0usize;
    for _ in 0..header.polygon_count {
        let region = read_u32(bytes, &mut offset)?;
        let vertex_count = read_u8(bytes, &mut offset)? as usize;
        let reserved = read_bytes::<3>(bytes, &mut offset)?;
        let detail_count = read_u32(bytes, &mut offset)? as usize;
        if region == 0 || !(3..=6).contains(&vertex_count) || reserved != [0; 3] {
            return Err(NavFormatError::InvalidPolygon);
        }
        detail_sum = detail_sum
            .checked_add(detail_count)
            .ok_or(NavFormatError::BudgetExceeded)?;
        if detail_sum > header.detail_triangle_count {
            return Err(NavFormatError::InvalidPolygon);
        }
        for _ in 0..vertex_count {
            if read_u32(bytes, &mut offset)? as usize >= header.vertex_count {
                return Err(NavFormatError::InvalidIndex);
            }
        }
        for _ in 0..detail_count {
            for _ in 0..3 {
                if read_u32(bytes, &mut offset)? as usize >= header.vertex_count {
                    return Err(NavFormatError::InvalidIndex);
                }
            }
        }
    }
    if detail_sum != header.detail_triangle_count {
        return Err(NavFormatError::InvalidPolygon);
    }
    for _ in 0..header.portal_count {
        let from = read_u32(bytes, &mut offset)? as usize;
        let to = read_u32(bytes, &mut offset)? as usize;
        let left = read_vec3(bytes, &mut offset)?;
        let right = read_vec3(bytes, &mut offset)?;
        if from >= header.polygon_count || to >= header.polygon_count || from == to {
            return Err(NavFormatError::InvalidPortal);
        }
        if !left.is_finite() || !right.is_finite() {
            return Err(NavFormatError::InvalidPortal);
        }
    }
    if offset != bytes.len() {
        return Err(NavFormatError::TrailingBytes);
    }

    let mut offset = HEADER_SIZE;
    let mut vertices = Vec::with_capacity(header.vertex_count);
    for _ in 0..header.vertex_count {
        vertices.push(read_vec3(bytes, &mut offset)?);
    }
    let mut polygons = Vec::with_capacity(header.polygon_count);
    for _ in 0..header.polygon_count {
        let region = read_u32(bytes, &mut offset)?;
        let vertex_count = read_u8(bytes, &mut offset)? as usize;
        offset += 3;
        let detail_count = read_u32(bytes, &mut offset)? as usize;
        let mut polygon_vertices = Vec::with_capacity(vertex_count);
        for _ in 0..vertex_count {
            polygon_vertices.push(read_u32(bytes, &mut offset)?);
        }
        let mut detail_triangles = Vec::with_capacity(detail_count);
        for _ in 0..detail_count {
            detail_triangles.push([
                read_u32(bytes, &mut offset)?,
                read_u32(bytes, &mut offset)?,
                read_u32(bytes, &mut offset)?,
            ]);
        }
        polygons.push(NavPolygon {
            vertices: polygon_vertices,
            region,
            detail_triangles,
        });
    }
    let mut portals = Vec::with_capacity(header.portal_count);
    for _ in 0..header.portal_count {
        portals.push(NavPortal {
            from: read_u32(bytes, &mut offset)?,
            to: read_u32(bytes, &mut offset)?,
            left: read_vec3(bytes, &mut offset)?,
            right: read_vec3(bytes, &mut offset)?,
        });
    }
    Ok(NavMesh {
        config: header.config,
        bounds_min: header.bounds_min,
        bounds_max: header.bounds_max,
        input_hash: header.input_hash,
        vertices,
        polygons,
        portals,
    })
}

fn validate_mesh(mesh: &NavMesh) -> Result<(), NavFormatError> {
    mesh.config
        .validate()
        .map_err(|_| NavFormatError::InvalidConfig)?;
    if !mesh.bounds_min.is_finite()
        || !mesh.bounds_max.is_finite()
        || mesh.bounds_min.cmpgt(mesh.bounds_max).any()
    {
        return Err(NavFormatError::InvalidHeader);
    }
    if mesh.vertices.len() > MAX_NAV_VERTICES
        || mesh.polygons.len() > MAX_NAV_POLYGONS
        || mesh.portals.len() > MAX_NAV_PORTALS
        || mesh.detail_triangle_count() > MAX_DETAIL_TRIANGLES
    {
        return Err(NavFormatError::BudgetExceeded);
    }
    if mesh.vertices.iter().any(|vertex| !vertex.is_finite()) {
        return Err(NavFormatError::InvalidHeader);
    }
    for polygon in &mesh.polygons {
        if polygon.region == 0
            || !(3..=6).contains(&polygon.vertices.len())
            || polygon
                .vertices
                .iter()
                .any(|&index| index as usize >= mesh.vertices.len())
            || polygon
                .detail_triangles
                .iter()
                .flatten()
                .any(|&index| index as usize >= mesh.vertices.len())
        {
            return Err(NavFormatError::InvalidIndex);
        }
    }
    for portal in &mesh.portals {
        if portal.from as usize >= mesh.polygons.len()
            || portal.to as usize >= mesh.polygons.len()
            || portal.from == portal.to
            || !portal.left.is_finite()
            || !portal.right.is_finite()
        {
            return Err(NavFormatError::InvalidPortal);
        }
    }
    Ok(())
}

fn encoded_len(mesh: &NavMesh) -> Result<usize, NavFormatError> {
    let mut len = HEADER_SIZE;
    len = len
        .checked_add(checked_mul(mesh.vertices.len(), 12)?)
        .ok_or(NavFormatError::BudgetExceeded)?;
    for polygon in &mesh.polygons {
        len = len
            .checked_add(12)
            .and_then(|len| len.checked_add(polygon.vertices.len().checked_mul(4)?))
            .and_then(|len| len.checked_add(polygon.detail_triangles.len().checked_mul(12)?))
            .ok_or(NavFormatError::BudgetExceeded)?;
    }
    len.checked_add(checked_mul(mesh.portals.len(), 32)?)
        .ok_or(NavFormatError::BudgetExceeded)
}

fn read_header(bytes: &[u8]) -> Result<(Header, usize), NavFormatError> {
    if bytes.get(..8) != Some(MAGIC.as_slice()) {
        return Err(NavFormatError::InvalidMagic);
    }
    let mut offset = 8;
    if read_u16(bytes, &mut offset)? != NAV_FORMAT_VERSION {
        return Err(NavFormatError::UnsupportedVersion);
    }
    if read_u16(bytes, &mut offset)? != 0 || read_u32(bytes, &mut offset)? != 0 {
        return Err(NavFormatError::InvalidHeader);
    }
    let config = read_config(bytes, &mut offset)?;
    config
        .validate()
        .map_err(|_| NavFormatError::InvalidConfig)?;
    let bounds_min = read_vec3(bytes, &mut offset)?;
    let bounds_max = read_vec3(bytes, &mut offset)?;
    if !bounds_min.is_finite() || !bounds_max.is_finite() || bounds_min.cmpgt(bounds_max).any() {
        return Err(NavFormatError::InvalidHeader);
    }
    let input_hash = read_bytes::<32>(bytes, &mut offset)?;
    let header = Header {
        config,
        bounds_min,
        bounds_max,
        input_hash,
        vertex_count: read_u32(bytes, &mut offset)? as usize,
        polygon_count: read_u32(bytes, &mut offset)? as usize,
        portal_count: read_u32(bytes, &mut offset)? as usize,
        detail_triangle_count: read_u32(bytes, &mut offset)? as usize,
    };
    if offset != HEADER_SIZE {
        return Err(NavFormatError::InvalidHeader);
    }
    Ok((header, offset))
}

fn check_counts(header: Header) -> Result<(), NavFormatError> {
    if header.vertex_count > MAX_NAV_VERTICES
        || header.polygon_count > MAX_NAV_POLYGONS
        || header.portal_count > MAX_NAV_PORTALS
        || header.detail_triangle_count > MAX_DETAIL_TRIANGLES
    {
        return Err(NavFormatError::BudgetExceeded);
    }
    Ok(())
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
    ] {
        push_f32(bytes, value);
    }
    push_u32(bytes, config.region_min_size);
    push_u32(bytes, config.region_merge_size);
    bytes.push(config.verts_per_poly);
    bytes.extend_from_slice(&[0; 3]);
    push_f32(bytes, config.detail_sample_distance);
    push_f32(bytes, config.detail_sample_max_error);
}

fn read_config(bytes: &[u8], offset: &mut usize) -> Result<NavConfig, NavFormatError> {
    let cell_size = read_f32(bytes, offset)?;
    let cell_height = read_f32(bytes, offset)?;
    let agent_radius = read_f32(bytes, offset)?;
    let agent_height = read_f32(bytes, offset)?;
    let max_climb = read_f32(bytes, offset)?;
    let max_slope = read_f32(bytes, offset)?;
    let edge_max_len = read_f32(bytes, offset)?;
    let edge_max_error = read_f32(bytes, offset)?;
    let region_min_size = read_u32(bytes, offset)?;
    let region_merge_size = read_u32(bytes, offset)?;
    let verts_per_poly = read_u8(bytes, offset)?;
    if read_bytes::<3>(bytes, offset)? != [0; 3] {
        return Err(NavFormatError::InvalidHeader);
    }
    let detail_sample_distance = read_f32(bytes, offset)?;
    let detail_sample_max_error = read_f32(bytes, offset)?;
    Ok(NavConfig {
        cell_size,
        cell_height,
        agent_radius,
        agent_height,
        max_climb,
        max_slope,
        region_min_size,
        region_merge_size,
        edge_max_len,
        edge_max_error,
        verts_per_poly,
        detail_sample_distance,
        detail_sample_max_error,
    })
}

fn push_vec3(bytes: &mut Vec<u8>, vector: Vec3) {
    push_f32(bytes, vector.x);
    push_f32(bytes, vector.y);
    push_f32(bytes, vector.z);
}

fn read_vec3(bytes: &[u8], offset: &mut usize) -> Result<Vec3, NavFormatError> {
    Ok(Vec3::new(
        read_f32(bytes, offset)?,
        read_f32(bytes, offset)?,
        read_f32(bytes, offset)?,
    ))
}

fn push_f32(bytes: &mut Vec<u8>, value: f32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn read_f32(bytes: &[u8], offset: &mut usize) -> Result<f32, NavFormatError> {
    Ok(f32::from_le_bytes(read_bytes(bytes, offset)?))
}

fn read_u8(bytes: &[u8], offset: &mut usize) -> Result<u8, NavFormatError> {
    Ok(read_bytes::<1>(bytes, offset)?[0])
}

fn read_u16(bytes: &[u8], offset: &mut usize) -> Result<u16, NavFormatError> {
    Ok(u16::from_le_bytes(read_bytes(bytes, offset)?))
}

fn read_u32(bytes: &[u8], offset: &mut usize) -> Result<u32, NavFormatError> {
    Ok(u32::from_le_bytes(read_bytes(bytes, offset)?))
}

fn read_bytes<const N: usize>(bytes: &[u8], offset: &mut usize) -> Result<[u8; N], NavFormatError> {
    let end = offset.checked_add(N).ok_or(NavFormatError::Truncated)?;
    let slice = bytes.get(*offset..end).ok_or(NavFormatError::Truncated)?;
    *offset = end;
    slice.try_into().map_err(|_| NavFormatError::Truncated)
}

fn checked_mul(left: usize, right: usize) -> Result<usize, NavFormatError> {
    left.checked_mul(right)
        .ok_or(NavFormatError::BudgetExceeded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Triangle, bake_navmesh};
    use glam::Vec3;

    fn fixture() -> NavMesh {
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(4.0, 0.0, 0.0);
        let c = Vec3::new(4.0, 0.0, 4.0);
        let d = Vec3::new(0.0, 0.0, 4.0);
        bake_navmesh(
            &[Triangle::new(a, c, b), Triangle::new(a, d, c)],
            &[],
            NavConfig {
                agent_radius: 0.0,
                region_min_size: 1,
                region_merge_size: 1,
                ..NavConfig::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn format_round_trip_is_bit_exact_and_serialization_is_deterministic() {
        let first = fixture();
        let second = fixture();
        let first_bytes = first.to_bytes().unwrap();
        let second_bytes = second.to_bytes().unwrap();
        assert_eq!(first_bytes, second_bytes);
        assert_eq!(NavMesh::from_bytes(&first_bytes).unwrap(), first);
    }

    #[test]
    fn format_rejects_bad_magic_version_truncation_and_trailing_bytes() {
        let bytes = fixture().to_bytes().unwrap();
        let mut bad_magic = bytes.clone();
        bad_magic[0] ^= 1;
        assert_eq!(
            NavMesh::from_bytes(&bad_magic),
            Err(NavFormatError::InvalidMagic)
        );
        let mut bad_version = bytes.clone();
        bad_version[8..10].copy_from_slice(&(NAV_FORMAT_VERSION + 1).to_le_bytes());
        assert_eq!(
            NavMesh::from_bytes(&bad_version),
            Err(NavFormatError::UnsupportedVersion)
        );
        assert_eq!(
            NavMesh::from_bytes(&bytes[..bytes.len() - 1]),
            Err(NavFormatError::Truncated)
        );
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(
            NavMesh::from_bytes(&trailing),
            Err(NavFormatError::TrailingBytes)
        );
    }

    #[test]
    fn format_checks_indices_before_allocating_decoded_mesh() {
        let mut bytes = fixture().to_bytes().unwrap();
        let vertex_count = u32::from_le_bytes(bytes[124..128].try_into().unwrap()) as usize;
        let polygon_offset = HEADER_SIZE + vertex_count * 12;
        let polygon_vertex_count = bytes[polygon_offset + 4] as usize;
        let first_index_offset = polygon_offset + 12;
        bytes[first_index_offset..first_index_offset + 4]
            .copy_from_slice(&(vertex_count as u32).to_le_bytes());
        assert_eq!(
            NavMesh::from_bytes(&bytes),
            Err(NavFormatError::InvalidIndex)
        );
        assert!(polygon_vertex_count >= 3);
    }

    #[test]
    fn format_rejects_oversized_counts_before_vector_allocation() {
        let mut bytes = fixture().to_bytes().unwrap();
        bytes[128..132].copy_from_slice(&((MAX_NAV_POLYGONS as u32) + 1).to_le_bytes());
        assert_eq!(
            NavMesh::from_bytes(&bytes),
            Err(NavFormatError::BudgetExceeded)
        );
    }
}
