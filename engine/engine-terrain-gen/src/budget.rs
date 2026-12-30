//! Size arithmetic for the global drainage fields and one bounded output window.
use crate::{Error, GeneratorSettings, Grid};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenerationEstimate {
    pub chunks: usize,
    /// Includes the global flood queue, one fine window and the assembly workers.
    /// The caller accounts separately for input files and retained previews.
    pub working_bytes: u64,
    /// Space for a complete provisional version of encoded chunks.
    pub version_bytes: u64,
}

impl GeneratorSettings {
    pub fn estimate(&self, threads: usize) -> Result<GenerationEstimate, Error> {
        let grid = self
            .grid
            .ok_or("grid: resolve the terrain bounds before estimating")?;
        let chunks = grid.chunk_count()?;
        let [x, z] = grid.size.map(u128::from);
        let draft = (x * 16 + 1) * (z * 16 + 1);
        let coarse = (x * 64 + 1) * (z * 64 + 1);
        let fine = (x.min(10) * 256 + 1) * (z.min(10) * 256 + 1);
        let output = x.min(8) * z.min(8);
        let erosion = self.erosion.enabled && self.erosion.strength != 0.;
        // h/a/b, receiver, order, filled, rank and up to two 16-byte
        // heap entries per vertex including Vec capacity growth.
        let global = draft * 8 + coarse * if erosion { 72 } else { 4 };
        let roads = if self.geo.as_ref().is_some_and(|g| g.roads.enabled) {
            1024u128 << 20
        } else {
            0
        };
        let workers = (threads.clamp(1, 64) as u128).min(output);
        let window = fine * if erosion { 36 } else { 4 }
            + output * (800_000 + 259 * 259 * 12)
            + workers * (8 << 20);
        let streamed = (draft + coarse) * 8 + window + roads;
        let bytes = global.max(streamed) + chunks as u128 * 1024;
        // A 791570-byte RVTC payload, frame overhead and filesystem rounding.
        let version = chunks as u128 * 819_200;
        Ok(GenerationEstimate {
            chunks,
            working_bytes: u64::try_from(bytes).map_err(|_| "grid: working memory overflow")?,
            version_bytes: u64::try_from(version).map_err(|_| "grid: version storage overflow")?,
        })
    }
}

impl GenerationEstimate {
    pub fn check_memory(self) -> Result<(), Error> {
        memory(self.working_bytes.into())
    }
}

pub(super) fn exact(rect: Grid) -> Result<(), Error> {
    memory(rect.chunk_count()? as u128 * (800_000 + 259 * 259 * 12))
}

pub(super) fn memory(bytes: u128) -> Result<(), Error> {
    if bytes > isize::MAX as u128 {
        return Err("grid: allocation exceeds addressable storage".into());
    }
    // Small windows still have fixed codec, rule and worker budgets.
    if bytes < 64 << 20 {
        return Ok(());
    }
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let available = system.available_memory();
    if bytes > u128::from(available) * 3 / 4 {
        return Err(format!(
            "terrain generation needs about {} MiB of working memory, {} MiB available; reduce the grid or free memory",
            bytes.div_ceil(1 << 20),
            available >> 20
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_include_global_fields_and_reject_unaddressable_or_unaffordable_inputs() {
        let mut s = GeneratorSettings {
            grid: Some(Grid {
                origin: [-32, -32],
                size: [64, 64],
            }),
            ..Default::default()
        };
        let cost = s.estimate(4).unwrap();
        assert_eq!(cost.chunks, 4096);
        assert!(cost.working_bytes > 4096 * 4096 * 64);
        assert!(cost.version_bytes > 4096 * 791_570);
        s.grid.as_mut().unwrap().size = [1_000_000, 1_000_000];
        assert!(s.estimate(4).unwrap().check_memory().is_err());
        s.grid = Some(Grid {
            origin: [i32::MIN; 2],
            size: [u32::MAX; 2],
        });
        assert!(s.estimate(4).is_err());
        assert!(s.grid.unwrap().coordinates().is_err());
    }
}
