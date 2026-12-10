use std::fmt;

pub const CHUNK_CELLS: usize = 256;
pub const CHUNK_VERTICES: usize = CHUNK_CELLS + 1;
const MAX_REGION_SIDE: usize = 4_096;
const MAX_REGION_ELEMENTS: usize = 1_048_576;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ChunkCoord {
    pub x: i32,
    pub z: i32,
}

impl ChunkCoord {
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    pub fn vertex_index(self, local_x: u16, local_z: u16) -> Option<(i64, i64)> {
        if usize::from(local_x) > CHUNK_CELLS || usize::from(local_z) > CHUNK_CELLS {
            return None;
        }
        Some((
            i64::from(self.x) * CHUNK_CELLS as i64 + i64::from(local_x),
            i64::from(self.z) * CHUNK_CELLS as i64 + i64::from(local_z),
        ))
    }

    pub fn cell_index(self, local_x: u8, local_z: u8) -> (i64, i64) {
        (
            i64::from(self.x) * CHUNK_CELLS as i64 + i64::from(local_x),
            i64::from(self.z) * CHUNK_CELLS as i64 + i64::from(local_z),
        )
    }
}

impl fmt::Display for ChunkCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.z)
    }
}

/// Maps a global vertex index to its canonical chunk and local vertex.
/// A boundary vertex is represented by local coordinate 0 of the positive-side chunk.
pub fn global_vertex_location(index: i64) -> Option<(i32, u16)> {
    let chunk = index.div_euclid(CHUNK_CELLS as i64);
    let local = index.rem_euclid(CHUNK_CELLS as i64);
    if chunk == i64::from(i32::MAX) + 1 && local == 0 {
        return Some((i32::MAX, CHUNK_CELLS as u16));
    }
    Some((i32::try_from(chunk).ok()?, local as u16))
}

/// Maps a global cell index to its chunk and local cell.
pub fn global_cell_location(index: i64) -> Option<(i32, u8)> {
    let chunk = index.div_euclid(CHUNK_CELLS as i64);
    let local = index.rem_euclid(CHUNK_CELLS as i64);
    Some((i32::try_from(chunk).ok()?, local as u8))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GridRect {
    pub min_x: i64,
    pub min_z: i64,
    pub max_x: i64,
    pub max_z: i64,
}

impl GridRect {
    pub const fn new(min_x: i64, min_z: i64, max_x: i64, max_z: i64) -> Self {
        Self {
            min_x,
            min_z,
            max_x,
            max_z,
        }
    }

    pub(crate) fn dimensions(self) -> Option<(usize, usize, usize)> {
        if self.max_x < self.min_x || self.max_z < self.min_z {
            return None;
        }
        let width = usize::try_from(self.max_x.checked_sub(self.min_x)?).ok()?;
        let height = usize::try_from(self.max_z.checked_sub(self.min_z)?).ok()?;
        if width > MAX_REGION_SIDE || height > MAX_REGION_SIDE {
            return None;
        }
        let len = width.checked_mul(height)?;
        if len > MAX_REGION_ELEMENTS {
            return None;
        }
        Some((width, height, len))
    }
}

#[cfg(test)]
mod tests {
    use super::GridRect;

    #[test]
    fn grid_rect_rejects_oversized_sides_and_area() {
        assert_eq!(GridRect::new(0, 0, i64::MAX, 1).dimensions(), None);
        assert_eq!(GridRect::new(0, 0, 0, i64::MAX).dimensions(), None);
        assert_eq!(GridRect::new(0, 0, 4_096, 4_096).dimensions(), None);
    }
}
