//! Deterministic CPU terrain brushes shared by editor tools.

use engine_terrain::{
    ChunkCoord, FoliageCell, GridRect, Terrain, TerrainChunk, TerrainError, quantize_height,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub enum Tool {
    Raise,
    Lower,
    Smooth,
    Flatten(f64),
    Noise,
    PaintLayer(u8),
    PaintFoliage(u8),
    EraseFoliage,
}

#[derive(Clone, Copy, Debug)]
pub struct Brush {
    pub tool: Tool,
    pub radius: f64,
    pub strength: f64,
    pub hardness: f64,
    pub spacing: f64,
    pub noise_scale: f64,
    pub density: u8,
}

impl Brush {
    pub fn validate(self, terrain: &Terrain) -> Result<(), String> {
        self.validate_desc(terrain.desc())
    }
    pub fn validate_desc(self, desc: &engine_terrain::TerrainDesc) -> Result<(), String> {
        if !self.radius.is_finite()
            || !(0.1..=128.0).contains(&self.radius)
            || self.radius > desc.cell_size * 128.0
            || !self.strength.is_finite()
            || !(0.0..=1.0).contains(&self.strength)
            || !self.hardness.is_finite()
            || !(0.0..=1.0).contains(&self.hardness)
            || !self.spacing.is_finite()
            || !(0.05..=2.0).contains(&self.spacing)
            || !self.noise_scale.is_finite()
            || self.noise_scale <= 0.0
            || self.density == 0
        {
            return Err("terrain brush parameters exceed the work budget".into());
        }
        match self.tool {
            Tool::Flatten(height) if !height.is_finite() => {
                return Err("invalid flatten height".into());
            }
            Tool::PaintLayer(id) if desc.layer(id).is_none() => {
                return Err("unknown terrain layer".into());
            }
            Tool::PaintFoliage(id) if desc.foliage_type(id).is_none() => {
                return Err("unknown foliage type".into());
            }
            _ => {}
        }
        Ok(())
    }
}

pub fn falloff(distance: f64, radius: f64, hardness: f64) -> f64 {
    if distance >= radius {
        return 0.0;
    }
    if distance <= hardness * radius {
        return 1.0;
    }
    let t = (distance / radius - hardness) / (1.0 - hardness);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// Carries the unused distance across segments, so subdivision and FPS do not affect dabs.
#[derive(Clone, Debug, Default)]
pub struct DabPath {
    last: Option<[f64; 2]>,
    remaining: f64,
}
impl DabPath {
    pub fn append(&mut self, point: [f64; 2], step: f64) -> Result<Vec<[f64; 2]>, String> {
        if point.iter().any(|v| !v.is_finite()) || !step.is_finite() || step <= 0.0 {
            return Err("invalid terrain brush path".into());
        }
        let Some(start) = self.last else {
            self.last = Some(point);
            self.remaining = step;
            return Ok(vec![point]);
        };
        let length = (point[0] - start[0]).hypot(point[1] - start[1]);
        if !length.is_finite() || length / step > 4096.0 {
            return Err("too many brush dabs".into());
        }
        let mut dabs = Vec::new();
        let mut distance = self.remaining;
        while distance <= length {
            let t = distance / length;
            dabs.push([
                start[0] + (point[0] - start[0]) * t,
                start[1] + (point[1] - start[1]) * t,
            ]);
            distance += step;
        }
        self.remaining = distance - length;
        self.last = Some(point);
        Ok(dabs)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    pub heights: BTreeMap<ChunkCoord, GridRect>,
    pub weights: BTreeMap<ChunkCoord, GridRect>,
    pub foliage: BTreeMap<ChunkCoord, GridRect>,
    pub warnings: Vec<String>,
}
impl Changes {
    pub fn merge(&mut self, other: &Self) {
        for (target, source) in [
            (&mut self.heights, &other.heights),
            (&mut self.weights, &other.weights),
            (&mut self.foliage, &other.foliage),
        ] {
            for (&coord, &rect) in source {
                target
                    .entry(coord)
                    .and_modify(|r| {
                        r.min_x = r.min_x.min(rect.min_x);
                        r.min_z = r.min_z.min(rect.min_z);
                        r.max_x = r.max_x.max(rect.max_x);
                        r.max_z = r.max_z.max(rect.max_z);
                    })
                    .or_insert(rect);
            }
        }
        if self.warnings.is_empty() {
            self.warnings.clone_from(&other.warnings);
        }
    }
    pub fn coords(&self) -> BTreeSet<ChunkCoord> {
        self.heights
            .keys()
            .chain(self.weights.keys())
            .chain(self.foliage.keys())
            .copied()
            .collect()
    }
}

fn noise(x: f64, z: f64) -> f64 {
    fn hash(x: i64, z: i64) -> f64 {
        let mut h = (x as u64).wrapping_mul(0x9e3779b185ebca87)
            ^ (z as u64).wrapping_mul(0xc2b2ae3d27d4eb4f);
        h ^= h >> 30;
        h = h.wrapping_mul(0xbf58476d1ce4e5b9);
        h ^= h >> 27;
        (h >> 11) as f64 / ((1u64 << 53) - 1) as f64 * 2.0 - 1.0
    }
    let mut total = 0.0;
    for octave in 0..4 {
        let frequency = 2f64.powi(octave);
        let (x, z) = (x * frequency, z * frequency);
        let (ix, iz) = (x.floor() as i64, z.floor() as i64);
        let smooth = |v: f64| v * v * (3.0 - 2.0 * v);
        let (tx, tz) = (
            smooth(x.fract().rem_euclid(1.0)),
            smooth(z.fract().rem_euclid(1.0)),
        );
        let a = hash(ix, iz) * (1.0 - tx) + hash(ix.saturating_add(1), iz) * tx;
        let b = hash(ix, iz.saturating_add(1)) * (1.0 - tx)
            + hash(ix.saturating_add(1), iz.saturating_add(1)) * tx;
        total += (a * (1.0 - tz) + b * tz) / frequency;
    }
    total / 1.875
}

fn contains(coord: ChunkCoord, x: i64, z: i64, cells: bool) -> bool {
    let (ox, oz) = (i64::from(coord.x) * 256, i64::from(coord.z) * 256);
    let side = if cells { 256 } else { 257 };
    x >= ox && x < ox + side && z >= oz && z < oz + side
}

pub fn dab(terrain: &mut Terrain, brush: Brush, center: [f64; 2]) -> Result<Changes, String> {
    dab_impl::<false>(terrain, brush, center)
}

// The test-only legacy instantiation retains the original probe and comparison paths.
fn dab_impl<const LEGACY: bool>(
    terrain: &mut Terrain,
    brush: Brush,
    center: [f64; 2],
) -> Result<Changes, String> {
    brush.validate(terrain)?;
    if center.iter().any(|v| !v.is_finite()) {
        return Err("invalid brush center".into());
    }
    let cell = terrain.desc().cell_size;
    let cells = matches!(brush.tool, Tool::PaintFoliage(_) | Tool::EraseFoliage);
    let offset = if cells { 0.5 } else { 0.0 };
    let bounds = |v: f64| {
        ((v / cell - offset).floor() as i64)
            .clamp(i64::from(i32::MIN) * 256, i64::from(i32::MAX) * 256 + 256)
    };
    let rect = GridRect::new(
        bounds(center[0] - brush.radius),
        bounds(center[1] - brush.radius),
        bounds(center[0] + brush.radius) + 1,
        bounds(center[1] + brush.radius) + 1,
    );
    let width = (rect.max_x - rect.min_x) as usize;
    let height = (rect.max_z - rect.min_z) as usize;
    if width > 4096 || height > 4096 || width.saturating_mul(height) > 1_048_576 {
        return Err("brush grid exceeds work budget".into());
    }
    let coords: Vec<_> = terrain
        .chunks()
        .filter(|(coord, _)| {
            let (x, z) = (i64::from(coord.x) * 256, i64::from(coord.z) * 256);
            x < rect.max_x && z < rect.max_z && x + 257 > rect.min_x && z + 257 > rect.min_z
        })
        .map(|(&coord, _)| coord)
        .collect();
    if coords.len() > 64 {
        return Err("stroke exceeds 64 chunks".into());
    }
    let heights = terrain.read_heights_q(rect).map_err(|e| e.to_string())?;
    let layers = if let Tool::PaintLayer(id) = brush.tool {
        terrain
            .read_layer_weight(rect, id)
            .map_err(|e| e.to_string())?
    } else {
        vec![0; heights.len()]
    };
    let foliage = if cells {
        terrain.read_foliage(rect).map_err(|e| e.to_string())?
    } else {
        vec![None; heights.len()]
    };
    let mut h: Vec<_> = heights.iter().map(|v| v.unwrap_or(0)).collect();
    let mut w = vec![0; h.len()];
    let mut f: Vec<_> = foliage
        .iter()
        .map(|v| v.unwrap_or(FoliageCell::EMPTY))
        .collect();
    for z in rect.min_z..rect.max_z {
        for x in rect.min_x..rect.max_x {
            let i = (z - rect.min_z) as usize * width + (x - rect.min_x) as usize;
            let weight = brush.strength
                * falloff(
                    ((x as f64 + offset) * cell - center[0])
                        .hypot((z as f64 + offset) * cell - center[1]),
                    brush.radius,
                    brush.hardness,
                );
            match brush.tool {
                Tool::PaintLayer(_) => {
                    let old = layers[i];
                    w[i] = (f64::from(old) + (255.0 - f64::from(old)) * weight).round() as u8;
                }
                Tool::PaintFoliage(id) if weight > 0.0 && foliage[i].is_some() => {
                    let old = if f[i].type_id == id { f[i].density } else { 0 };
                    let density = (f64::from(old)
                        + (f64::from(brush.density) - f64::from(old)) * weight)
                        .round() as u8;
                    f[i] = if density == 0 {
                        FoliageCell::EMPTY
                    } else {
                        FoliageCell {
                            type_id: id,
                            density,
                        }
                    };
                }
                Tool::EraseFoliage => {
                    f[i].density = (f64::from(f[i].density) * (1.0 - weight)).round() as u8;
                    if f[i].density == 0 {
                        f[i] = FoliageCell::EMPTY;
                    }
                }
                Tool::PaintFoliage(_) => {}
                tool => {
                    if let Some(old) = heights[i] {
                        let meters = old as f64 * terrain.desc().height_step;
                        let next = match tool {
                            Tool::Raise => meters + weight * 0.1 * brush.radius,
                            Tool::Lower => meters - weight * 0.1 * brush.radius,
                            Tool::Flatten(target) => meters + (target - meters) * weight,
                            Tool::Noise => {
                                meters
                                    + noise(
                                        x as f64 * cell / brush.noise_scale,
                                        z as f64 * cell / brush.noise_scale,
                                    ) * weight
                                        * 0.1
                                        * brush.radius
                            }
                            Tool::Smooth => {
                                let values = terrain
                                    .read_heights_q(GridRect::new(x - 1, z - 1, x + 2, z + 2))
                                    .map_err(|e| e.to_string())?;
                                let values: Vec<_> = values.into_iter().flatten().collect();
                                let mean = values.iter().map(|v| *v as f64).sum::<f64>()
                                    / values.len() as f64
                                    * terrain.desc().height_step;
                                meters + (mean - meters) * weight
                            }
                            _ => unreachable!(),
                        };
                        h[i] = quantize_height(next, terrain.desc().height_step)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
        }
    }
    let write = |target: &mut Terrain, h: &[i64], w: &[u8], f: &[FoliageCell]| match brush.tool {
        Tool::PaintLayer(id) => target.write_layer_weights(rect, id, w),
        Tool::PaintFoliage(_) | Tool::EraseFoliage => target.write_foliage(rect, f),
        _ => target.write_heights_q(rect, h),
    };
    let mut blocked = BTreeSet::new();
    let mut changes = Changes::default();
    // Probe each chunk separately before the one atomic global write. Exclude seam copies too.
    loop {
        let previous_count = blocked.len();
        for &coord in &coords {
            // An existing target slot cannot overflow, even after seam copies are excluded.
            if !LEGACY
                && let Tool::PaintLayer(id) = brush.tool
                && terrain.chunk(coord).unwrap().palette().contains(&id)
            {
                continue;
            }
            let mut desc = terrain.desc().clone();
            desc.chunks = vec![coord];
            let mut probe = Terrain::from_parts(desc, vec![terrain.chunk(coord).unwrap().clone()])
                .map_err(|e| e.to_string())?;
            match write(&mut probe, &h, &w, &f) {
                Ok(()) => {}
                Err(TerrainError::HeightSpanExceeded | TerrainError::LayerPaletteFull) => {
                    blocked.insert(coord);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        for z in rect.min_z..rect.max_z {
            for x in rect.min_x..rect.max_x {
                if blocked.iter().any(|&c| contains(c, x, z, cells)) {
                    let i = (z - rect.min_z) as usize * width + (x - rect.min_x) as usize;
                    h[i] = heights[i].unwrap_or(0);
                    f[i] = foliage[i].unwrap_or(FoliageCell::EMPTY);
                    if let Tool::PaintLayer(_) = brush.tool {
                        w[i] = layers[i];
                    }
                }
            }
        }
        if blocked.len() == previous_count {
            break;
        }
    }
    if !blocked.is_empty() {
        changes.warnings.push(
            "Some chunks and their shared vertices were skipped (height span or layer palette)."
                .into(),
        );
    }
    let before: Vec<_> = coords
        .iter()
        .map(|c| (*c, terrain.chunk(*c).unwrap().clone()))
        .collect();
    write(terrain, &h, &w, &f).map_err(|e| e.to_string())?;
    for (coord, old) in before {
        if terrain.chunk(coord) != Some(&old) {
            let map = match brush.tool {
                Tool::PaintLayer(_) => &mut changes.weights,
                Tool::PaintFoliage(_) | Tool::EraseFoliage => &mut changes.foliage,
                _ => &mut changes.heights,
            };
            let (ox, oz) = (i64::from(coord.x) * 256, i64::from(coord.z) * 256);
            let side = if cells { 256 } else { 257 };
            let current = terrain.chunk(coord).unwrap();
            let mut bounds: Option<GridRect> = None;
            for z in (rect.min_z - oz).max(0)..(rect.max_z - oz).min(side) {
                for x in (rect.min_x - ox).max(0)..(rect.max_x - ox).min(side) {
                    let (lx, lz) = (x as usize, z as usize);
                    let changed = match brush.tool {
                        Tool::PaintLayer(_) if !LEGACY && old.palette() == current.palette() => {
                            old.vertex_weights()[lz * 257 + lx]
                                != current.vertex_weights()[lz * 257 + lx]
                        }
                        Tool::PaintLayer(_) => old
                            .palette()
                            .iter()
                            .chain(current.palette())
                            .filter(|&&id| id != 255)
                            .any(|&id| {
                                old.layer_weight(lx, lz, id) != current.layer_weight(lx, lz, id)
                            }),
                        Tool::PaintFoliage(_) | Tool::EraseFoliage => {
                            old.foliage_at(lx, lz) != current.foliage_at(lx, lz)
                        }
                        _ => old.height_q(lx, lz) != current.height_q(lx, lz),
                    };
                    if changed {
                        if let Some(r) = &mut bounds {
                            r.min_x = r.min_x.min(x);
                            r.min_z = r.min_z.min(z);
                            r.max_x = r.max_x.max(x + 1);
                            r.max_z = r.max_z.max(z + 1);
                        } else {
                            bounds = Some(GridRect::new(x, z, x + 1, z + 1));
                        }
                    }
                }
            }
            // Palette compaction can change encoded bytes without changing weights.
            map.insert(coord, bounds.unwrap_or(GridRect::new(0, 0, side, side)));
        }
    }
    Ok(changes)
}

/// Validates a whole request before any CPU mutation. Callers share this path for MCP.
#[cfg(test)]
pub fn prepare_path(
    terrain: &Terrain,
    brush: Brush,
    points: &[[f64; 2]],
) -> Result<Vec<[f64; 2]>, String> {
    prepare_data_path(&terrain.clone().into(), brush, points)
}
pub fn prepare_data_path(
    terrain: &crate::terrain_edit::TerrainData,
    brush: Brush,
    points: &[[f64; 2]],
) -> Result<Vec<[f64; 2]>, String> {
    brush.validate_desc(terrain.desc())?;
    if !(1..=1024).contains(&points.len()) {
        return Err("brush path needs 1 to 1024 points".into());
    }
    let mut path = DabPath::default();
    let mut dabs = Vec::new();
    let mut chunks = BTreeSet::new();
    for &point in points {
        if point
            .iter()
            .any(|v| !(v / terrain.desc().cell_size).is_finite())
        {
            return Err("invalid terrain brush path".into());
        }
        dabs.extend(path.append(point, brush.spacing * brush.radius)?);
        if dabs.len() > 4096 {
            return Err("brush request exceeds 4096 dabs".into());
        }
    }
    for point in &dabs {
        terrain.query(
            point.map(|x| x - brush.radius),
            point.map(|x| x + brush.radius),
            65,
            |coord| {
                chunks.insert(coord);
            },
        );
        if chunks.len() > 64 {
            return Err("brush request exceeds 64 chunks".into());
        }
    }
    Ok(dabs)
}

pub type ChunkSnapshots = Vec<(ChunkCoord, Vec<u8>)>;

#[derive(Clone, Debug, Default)]
pub struct Stroke {
    before: BTreeMap<ChunkCoord, TerrainChunk>,
    pub changes: Changes,
}
impl Stroke {
    /// The caller owns a transaction and the immutable before-version.
    /// Retain only the changed rectangles and the same per-stroke budget.
    pub fn update_window(
        &mut self,
        terrain: &mut Terrain,
        brush: Brush,
        point: [f64; 2],
        core: &[ChunkCoord],
    ) -> Result<Changes, String> {
        let mut touched = self.changes.coords();
        touched.extend(core);
        if touched.len() > 64 {
            return Err("stroke exceeds 64 chunks".into());
        }
        let mut delta = dab(terrain, brush, point)?;
        if !self.changes.warnings.is_empty() {
            delta.warnings.clear();
        }
        self.changes.merge(&delta);
        Ok(delta)
    }
    pub fn update(
        &mut self,
        terrain: &mut Terrain,
        brush: Brush,
        point: [f64; 2],
    ) -> Result<Changes, String> {
        // Stage only potential chunks, so a failed budget check cannot partially edit the resource.
        brush.validate(terrain)?;
        let radius = brush.radius / terrain.desc().cell_size;
        let center = [
            point[0] / terrain.desc().cell_size,
            point[1] / terrain.desc().cell_size,
        ];
        if center.iter().any(|v| !v.is_finite()) {
            return Err("invalid brush center".into());
        }
        let candidates: BTreeMap<_, _> = terrain
            .chunks()
            .filter(|(c, _)| {
                let (x, z) = (f64::from(c.x) * 256.0, f64::from(c.z) * 256.0);
                x <= center[0] + radius
                    && z <= center[1] + radius
                    && x + 256.0 >= center[0] - radius
                    && z + 256.0 >= center[1] - radius
            })
            .map(|(&c, chunk)| (c, chunk.clone()))
            .collect();
        let count = self
            .before
            .keys()
            .chain(candidates.keys())
            .copied()
            .collect::<BTreeSet<_>>()
            .len();
        if count > 64 {
            return Err("stroke exceeds 64 chunks".into());
        }
        let mut changes = dab(terrain, brush, point)?;
        if !self.changes.warnings.is_empty() {
            changes.warnings.clear();
        }
        for coord in changes.coords() {
            self.before
                .entry(coord)
                .or_insert_with(|| candidates[&coord].clone());
        }
        self.changes.merge(&changes);
        Ok(changes)
    }
    pub(crate) fn restore(&self, terrain: &mut Terrain) -> Result<(), String> {
        terrain
            .replace_chunks(self.before.values().cloned().collect())
            .map_err(|e| e.to_string())
    }
    pub fn snapshots(&self, terrain: &Terrain) -> Result<(ChunkSnapshots, ChunkSnapshots), String> {
        let encode = |chunk: &TerrainChunk| {
            chunk
                .encode()
                .map(|bytes| (chunk.coord(), bytes))
                .map_err(|e| e.to_string())
        };
        Ok((
            self.before.values().map(encode).collect::<Result<_, _>>()?,
            self.before
                .keys()
                .map(|c| encode(terrain.chunk(*c).unwrap()))
                .collect::<Result<_, _>>()?,
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use engine_terrain::{TerrainDesc, TerrainFoliageType, TerrainLayer};

    pub fn fixture(coords: &[ChunkCoord]) -> Terrain {
        let mut desc = TerrainDesc::new(
            (0..10)
                .map(|id| TerrainLayer::new(id, format!("Layer {id}"), "a.png"))
                .collect(),
        );
        desc.chunks = coords.to_vec();
        desc.foliage_types.push(TerrainFoliageType::new(0, "Grass"));
        Terrain::new(desc).unwrap()
    }
    pub fn brush(tool: Tool) -> Brush {
        Brush {
            tool,
            radius: 4.0,
            strength: 1.0,
            hardness: 1.0,
            spacing: 0.25,
            noise_scale: 3.0,
            density: 200,
        }
    }
    fn bytes(terrain: &Terrain) -> Vec<Vec<u8>> {
        terrain.chunks().map(|(_, c)| c.encode().unwrap()).collect()
    }

    #[test]
    fn paint_layer_matches_reference_bytes_on_seeded_data() {
        let mut seed = 0x7a51_913du64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut terrain = fixture(&[
            ChunkCoord::new(-1, -1),
            ChunkCoord::new(0, -1),
            ChunkCoord::new(-1, 0),
            ChunkCoord::new(0, 0),
        ]);
        // Randomized sparse and full palettes, including independent interiors and shared seams.
        for id in 1..8 {
            for _ in 0..16 {
                let x = (random() % 80) as i64 - 40;
                let z = (random() % 80) as i64 - 40;
                terrain
                    .set_layer_weight(x, z, id, (random() % 256) as u8)
                    .unwrap();
            }
        }
        let mut reference = terrain.clone();
        for i in 0..32 {
            let mut b = brush(Tool::PaintLayer((random() % 10) as u8));
            b.radius = 2.0 + (random() % 12) as f64;
            b.strength = (random() % 101) as f64 / 100.0;
            b.hardness = (random() % 101) as f64 / 100.0;
            let point = [(random() % 24) as f64 - 12.0, (random() % 24) as f64 - 12.0];
            let actual = dab(&mut terrain, b, point).unwrap();
            let expected = dab_impl::<true>(&mut reference, b, point).unwrap();
            assert_eq!(actual, expected, "dab {i}");
            assert_eq!(bytes(&terrain), bytes(&reference), "dab {i}");
        }
    }

    #[test]
    fn falloff_boundaries_and_path_subdivision() {
        assert_eq!(falloff(0.0, 4.0, 0.5), 1.0);
        assert_eq!(falloff(2.0, 4.0, 0.5), 1.0);
        assert_eq!(falloff(3.0, 4.0, 0.5), 0.5);
        assert_eq!(falloff(4.0, 4.0, 1.0), 0.0);
        let mut a = DabPath::default();
        let mut b = a.clone();
        let mut expected = a.append([0.0, 0.0], 1.0).unwrap();
        expected.extend(a.append([4.0, 0.0], 1.0).unwrap());
        let mut actual = b.append([0.0, 0.0], 1.0).unwrap();
        for x in [0.5, 1.5, 2.5, 4.0] {
            actual.extend(b.append([x, 0.0], 1.0).unwrap());
        }
        assert_eq!(actual, expected);
    }
    #[test]
    fn raise_lower_smooth_flatten_and_noise() {
        let mut terrain = fixture(&[ChunkCoord::new(0, 0)]);
        let original = bytes(&terrain);
        dab(&mut terrain, brush(Tool::Smooth), [10.0, 10.0]).unwrap();
        assert_eq!(bytes(&terrain), original);
        dab(&mut terrain, brush(Tool::Raise), [10.0, 10.0]).unwrap();
        assert!(terrain.height_q_at(10, 10).unwrap() > 0);
        dab(&mut terrain, brush(Tool::Lower), [10.0, 10.0]).unwrap();
        assert_eq!(bytes(&terrain), original);
        dab(&mut terrain, brush(Tool::Flatten(8.0)), [10.0, 10.0]).unwrap();
        assert_eq!(terrain.height_q_at(10, 10), Some(512));
        let mut other = terrain.clone();
        dab(&mut terrain, brush(Tool::Noise), [10.0, 10.0]).unwrap();
        dab(&mut other, brush(Tool::Noise), [10.0, 10.0]).unwrap();
        assert_eq!(bytes(&terrain), bytes(&other));
        assert_ne!(terrain.height_q_at(10, 10), Some(512));
    }
    #[test]
    fn full_palette_accepts_existing_layer_and_rejects_new_layer() {
        let mut terrain = fixture(&[ChunkCoord::new(0, 0)]);
        for id in 1..8 {
            terrain
                .set_layer_weight(50 + i64::from(id), 50, id, 100)
                .unwrap();
        }
        let changes = dab(&mut terrain, brush(Tool::PaintLayer(1)), [10.0, 10.0]).unwrap();
        assert!(changes.warnings.is_empty());
        assert_eq!(
            terrain
                .read_layer_weights(GridRect::new(10, 10, 11, 11))
                .unwrap()[0]
                .as_ref()
                .unwrap()
                .iter()
                .map(|v| u32::from(v.weight))
                .sum::<u32>(),
            255
        );
        let before = bytes(&terrain);
        let changes = dab(&mut terrain, brush(Tool::PaintLayer(8)), [10.0, 10.0]).unwrap();
        assert_eq!(changes.warnings.len(), 1);
        assert_eq!(bytes(&terrain), before);
    }
    #[test]
    fn overflow_in_neighbor_protects_every_shared_copy() {
        let mut terrain = fixture(&[ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)]);
        terrain.set_height_q(270, 20, 65535).unwrap();
        let neighbor = terrain
            .chunk(ChunkCoord::new(1, 0))
            .unwrap()
            .encode()
            .unwrap();
        let changes = dab(&mut terrain, brush(Tool::Lower), [256.0, 20.0]).unwrap();
        assert_eq!(changes.warnings.len(), 1);
        assert_eq!(terrain.height_q_at(256, 20), Some(0));
        assert!(terrain.height_q_at(255, 20).unwrap() < 0);
        assert_eq!(
            terrain
                .chunk(ChunkCoord::new(1, 0))
                .unwrap()
                .encode()
                .unwrap(),
            neighbor
        );
    }
    #[test]
    fn paint_and_erase_foliage() {
        let mut terrain = fixture(&[ChunkCoord::new(0, 0)]);
        let changes = dab(&mut terrain, brush(Tool::PaintFoliage(0)), [10.5, 10.5]).unwrap();
        assert!(changes.heights.is_empty() && changes.weights.is_empty());
        assert_eq!(
            terrain.foliage_at(10, 10),
            Some(FoliageCell {
                type_id: 0,
                density: 200
            })
        );
        dab(&mut terrain, brush(Tool::EraseFoliage), [10.5, 10.5]).unwrap();
        assert_eq!(terrain.foliage_at(10, 10), Some(FoliageCell::EMPTY));
    }
    #[test]
    fn invalid_budget_leaves_terrain_unchanged() {
        let mut terrain = fixture(&[ChunkCoord::new(0, 0)]);
        let original = bytes(&terrain);
        for value in [f64::NAN, f64::INFINITY, 0.0, 129.0] {
            let mut b = brush(Tool::Raise);
            b.radius = value;
            assert!(dab(&mut terrain, b, [10.0, 10.0]).is_err());
            assert_eq!(bytes(&terrain), original);
        }
        let mut path = DabPath::default();
        path.append([0.0, 0.0], 1.0).unwrap();
        assert!(path.append([5000.0, 0.0], 1.0).is_err());
        assert_eq!(path.append([1.0, 0.0], 1.0).unwrap(), [[1.0, 0.0]]);
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    #[test]
    fn stroke_chunk_limit_and_request_budget_are_atomic() {
        let coords: Vec<_> = (0..65).map(|x| ChunkCoord::new(x, 0)).collect();
        let mut terrain = super::tests::fixture(&coords);
        let mut stroke = Stroke::default();
        let mut brush = super::tests::brush(Tool::Raise);
        brush.radius = 0.1;
        let mut points = Vec::new();
        for x in 0..64 {
            let point = [f64::from(x) * 256.0 + 10.0, 10.0];
            stroke.update(&mut terrain, brush, point).unwrap();
            points.push(point);
        }
        let last = terrain
            .chunk(ChunkCoord::new(64, 0))
            .unwrap()
            .encode()
            .unwrap();
        assert!(
            stroke
                .update(&mut terrain, brush, [64.0 * 256.0 + 10.0, 10.0])
                .is_err()
        );
        assert_eq!(
            terrain
                .chunk(ChunkCoord::new(64, 0))
                .unwrap()
                .encode()
                .unwrap(),
            last
        );
        assert_eq!(stroke.changes.coords().len(), 64);
        let wide_brush = Brush {
            radius: 128.0,
            spacing: 2.0,
            ..brush
        };
        points.push([64.0 * 256.0 + 10.0, 10.0]);
        assert!(
            prepare_path(&terrain, wide_brush, &points)
                .unwrap_err()
                .contains("64 chunks")
        );
        assert!(prepare_path(&terrain, brush, &points).is_err());
        assert!(prepare_path(&terrain, brush, &[]).is_err());
        assert!(prepare_path(&terrain, brush, &vec![[0.0, 0.0]; 1025]).is_err());
    }
}
