use crate::areas::{Areas, Window};
use crate::{Error, GeneratorSettings, GeoArea, check_area};
use engine_terrain::{ChunkCoord, FoliageCell, Terrain, TerrainChunk, TerrainDesc};
use engine_terrain::{TerrainCoverage, TerrainSeams};
use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn tangent(d: f64) -> f64 {
    if d >= 90.0 {
        return f64::INFINITY;
    }
    let x = d * (std::f64::consts::PI / 180.0);
    let mut a = 39.0;
    for n in (1..19).rev() {
        a = (2 * n + 1) as f64 - x * x / a;
    }
    x / (1.0 - x * x / a)
}
fn edge(v: f64, range: [f64; 2], falloff: f64) -> f64 {
    if v < range[0] || v > range[1] {
        return 0.0;
    }
    if falloff == 0.0 {
        return 1.0;
    }
    let t = ((v - range[0]).min(range[1] - v) / falloff).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
struct SlopeMask {
    low: f64,
    high: f64,
    low_width: f64,
    high_width: f64,
    falloff: f64,
}
impl SlopeMask {
    fn new(range: [f64; 2], falloff: f64) -> Self {
        Self {
            low: tangent(range[0]),
            high: tangent(range[1]),
            low_width: if range[0] == 0.0 {
                f64::INFINITY
            } else {
                tangent((range[0] + falloff).min(89.999)) - tangent(range[0])
            },
            high_width: if range[1] == 90.0 {
                f64::INFINITY
            } else {
                tangent(range[1]) - tangent((range[1] - falloff).max(0.0))
            },
            falloff,
        }
    }
    fn mask(&self, v: f64) -> f64 {
        if v < self.low || v > self.high {
            return 0.0;
        }
        if self.falloff == 0.0 {
            return 1.0;
        }
        let low = if self.low_width.is_infinite() {
            1.0
        } else {
            ((v - self.low) / self.low_width).clamp(0.0, 1.0)
        };
        let high = if self.high_width.is_infinite() {
            1.0
        } else {
            ((self.high - v) / self.high_width).clamp(0.0, 1.0)
        };
        let t = low.min(high);
        t * t * (3.0 - 2.0 * t)
    }
}
#[cfg(test)]
fn slope_mask(v: f64, range: [f64; 2], falloff: f64) -> f64 {
    SlopeMask::new(range, falloff).mask(v)
}
pub(crate) struct Prepared<'a> {
    layers: Vec<SlopeMask>,
    foliage: Vec<SlopeMask>,
    seeds: Vec<u32>,
    areas: Option<Areas<'a>>,
}
impl<'a> Prepared<'a> {
    /// `chunks` are the only ones assembled with the result.
    pub(crate) fn new(
        settings: &GeneratorSettings,
        area: Option<&'a GeoArea>,
        cell_size: f64,
        chunks: &[ChunkCoord],
    ) -> Self {
        Self {
            areas: Areas::new(settings, area, cell_size, chunks),
            seeds: (0..settings.layers.len().max(settings.foliage.len()))
                .map(|i| rule_seed(settings.seed, i))
                .collect(),
            layers: settings
                .layers
                .iter()
                .map(|r| SlopeMask::new(r.slope, r.slope_falloff))
                .collect(),
            foliage: settings
                .foliage
                .iter()
                .map(|r| SlopeMask::new(r.slope, 0.0))
                .collect(),
        }
    }
}
fn rule_seed(seed: u32, index: usize) -> u32 {
    (random(seed, index as i64, 7381) * f64::from(u32::MAX)) as u32
}
fn random(seed: u32, x: i64, z: i64) -> f64 {
    let mut h = (x as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (z as u64).wrapping_mul(0xbf58476d1ce4e5b9)
        ^ u64::from(seed);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
    ((h ^ (h >> 31)) >> 11) as f64 / 9007199254740992.0
}
fn patch(seed: u32, x: f64, z: f64) -> f64 {
    let ix = x.floor() as i64;
    let iz = z.floor() as i64;
    let smooth = |v: f64| v * v * (3.0 - 2.0 * v);
    let u = smooth(x - x.floor());
    let v = smooth(z - z.floor());
    let a = random(seed, ix, iz) * (1.0 - u) + random(seed, ix + 1, iz) * u;
    let b = random(seed, ix, iz + 1) * (1.0 - u) + random(seed, ix + 1, iz + 1) * u;
    a * (1.0 - v) + b * v
}
pub(crate) fn check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        Err("generation cancelled".into())
    } else {
        Ok(())
    }
}
#[cfg(test)]
pub(crate) fn chunk(
    coord: ChunkCoord,
    desc: &TerrainDesc,
    settings: &GeneratorSettings,
    sample: &(impl Fn(i64, i64) -> i64 + Sync),
    step: i64,
    foliage: bool,
    cancel: &AtomicBool,
) -> Result<TerrainChunk, Error> {
    chunk_selected(
        coord,
        desc,
        settings,
        sample,
        step,
        foliage,
        [0; 2],
        cancel,
        true,
        &Prepared::new(settings, None, desc.cell_size, &[]),
    )
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn chunk_selected(
    coord: ChunkCoord,
    desc: &TerrainDesc,
    settings: &GeneratorSettings,
    sample: &(impl Fn(i64, i64) -> i64 + Sync),
    step: i64,
    foliage: bool,
    origin: [i64; 2],
    cancel: &AtomicBool,
    layers: bool,
    prepared: &Prepared<'_>,
) -> Result<TerrainChunk, Error> {
    let mut palette = [255; 8];
    if settings.layers.is_empty() {
        palette[0] = desc
            .layers
            .iter()
            .map(|l| l.id)
            .min()
            .ok_or("layers: empty")?;
    } else {
        for (i, r) in settings.layers.iter().enumerate() {
            palette[i] = r.layer;
        }
    }
    let mut heights = Vec::with_capacity(257 * 257);
    let mut weights = Vec::with_capacity(257 * 257);
    let mut cells = Vec::with_capacity(256 * 256);
    let meters = desc.height_step;
    let distance = desc.cell_size * step as f64;
    let window = Window {
        origin: [
            origin[0] + i64::from(coord.x) * 256 * step,
            origin[1] + i64::from(coord.z) * 256 * step,
        ],
        step,
    };
    let mut layer_areas = vec![None; settings.layers.len()];
    let mut foliage_areas = vec![None; settings.foliage.len()];
    if let Some(areas) = &prepared.areas {
        if layers {
            let chunk = areas.chunk(window, false, cancel)?;
            for (out, r) in layer_areas.iter_mut().zip(&settings.layers) {
                *out = chunk.weights(&r.areas, &r.exclude_areas, r.area_falloff)?;
            }
        }
        if foliage {
            let chunk = areas.chunk(window, true, cancel)?;
            for (out, r) in foliage_areas.iter_mut().zip(&settings.foliage) {
                *out = chunk.allowed(&r.areas, &r.exclude_areas);
            }
        }
    }
    for z in 0..257 {
        check(cancel)?;
        for x in 0..257 {
            let gx = window.origin[0] + x as i64 * step;
            let gz = window.origin[1] + z as i64 * step;
            let q = sample(gx, gz);
            heights.push(q);
            if layers {
                let dx = (sample(gx + step, gz) as f64 - sample(gx - step, gz) as f64) * meters
                    / (2.0 * distance);
                let dz = (sample(gx, gz + step) as f64 - sample(gx, gz - step) as f64) * meters
                    / (2.0 * distance);
                let slope = (dx * dx + dz * dz).sqrt();
                let mut w = [0.0; 8];
                w[0] = 1.0;
                for (i, r) in settings.layers.iter().enumerate() {
                    // Eight-metre coherent patches perturb both range boundaries.
                    let jitter = if r.noise == 0.0 {
                        0.0
                    } else {
                        (patch(
                            prepared.seeds[i],
                            gx as f64 * desc.cell_size / 8.0,
                            gz as f64 * desc.cell_size / 8.0,
                        ) * 2.0
                            - 1.0)
                            * r.noise
                    };
                    let mask = edge(q as f64 * meters + jitter * 8.0, r.height, r.height_falloff)
                        * prepared.layers[i].mask((slope + jitter * 0.25).max(0.0))
                        * layer_areas[i]
                            .as_ref()
                            .map_or(1.0, |v| f64::from(v[z * 257 + x]));
                    let alpha = mask * r.strength;
                    for value in &mut w {
                        *value *= 1.0 - alpha;
                    }
                    w[i] += alpha;
                }
                let mut bytes = [0u8; 8];
                let mut rem = [0.0; 8];
                let mut total = 0;
                for i in 0..8 {
                    let value = w[i] * 255.0;
                    bytes[i] = value.floor() as u8;
                    rem[i] = value - f64::from(bytes[i]);
                    total += u32::from(bytes[i]);
                }
                for _ in total..255 {
                    let mut best = 0;
                    for i in 1..8 {
                        if rem[i] > rem[best] {
                            best = i;
                        }
                    }
                    bytes[best] += 1;
                    rem[best] = -1.0;
                }
                weights.push(bytes);
            } else {
                weights.push([255, 0, 0, 0, 0, 0, 0, 0]);
            }
            if x < 256 && z < 256 {
                let mut cell = FoliageCell::EMPTY;
                if foliage {
                    let a = q as f64 * meters;
                    let b = sample(gx + step, gz) as f64 * meters;
                    let c = sample(gx, gz + step) as f64 * meters;
                    let d = sample(gx + step, gz + step) as f64 * meters;
                    let height = (a + b + c + d) * 0.25;
                    let dx = (b + d - a - c) / (2.0 * distance);
                    let dz = (c + d - a - b) / (2.0 * distance);
                    let slope = (dx * dx + dz * dz).sqrt();
                    for (i, r) in settings.foliage.iter().enumerate() {
                        if height >= r.height[0]
                            && height <= r.height[1]
                            && slope >= prepared.foliage[i].low
                            && slope <= prepared.foliage[i].high
                            && foliage_areas[i].as_ref().is_none_or(|v| v.get(x, z))
                            && r.coverage > 0.0
                            && (r.coverage == 1.0
                                || patch(
                                    prepared.seeds[i],
                                    gx as f64 * desc.cell_size / r.patch_size,
                                    gz as f64 * desc.cell_size / r.patch_size,
                                ) < r.coverage)
                        {
                            cell = FoliageCell {
                                type_id: r.r#type,
                                density: r.density,
                            };
                        }
                    }
                }
                cells.push(cell);
            }
        }
    }
    TerrainChunk::from_parts(coord, heights, palette, weights, cells).map_err(|e| e.to_string())
}

/// Repaint current heights; foliage remains byte-identical. Settings with `geo` need the area.
pub fn apply_layers(
    terrain: &Terrain,
    settings: &GeneratorSettings,
    area: Option<&GeoArea>,
    threads: usize,
    progress: impl FnMut(crate::Progress),
    cancel: &AtomicBool,
) -> Result<Terrain, Error> {
    apply(terrain, settings, area, threads, progress, cancel, true)
}
/// Replace foliage from current heights; layers remain byte-identical. Settings with `geo` need
/// the area.
pub fn apply_foliage(
    terrain: &Terrain,
    settings: &GeneratorSettings,
    area: Option<&GeoArea>,
    threads: usize,
    progress: impl FnMut(crate::Progress),
    cancel: &AtomicBool,
) -> Result<Terrain, Error> {
    apply(terrain, settings, area, threads, progress, cancel, false)
}
fn apply(
    terrain: &Terrain,
    settings: &GeneratorSettings,
    area: Option<&GeoArea>,
    threads: usize,
    mut progress: impl FnMut(crate::Progress),
    cancel: &AtomicBool,
    layers: bool,
) -> Result<Terrain, Error> {
    crate::budget::memory(terrain.desc().chunks.len() as u128 * 800_000)?;
    let mut chunks = Vec::new();
    let coverage = TerrainCoverage::new(terrain.desc()).map_err(|e| e.to_string())?;
    let target = if layers {
        RuleTarget::Layers
    } else {
        RuleTarget::Foliage
    };
    apply_streamed(
        &coverage,
        settings,
        area,
        target,
        threads,
        &mut progress,
        cancel,
        |c| terrain.chunk(c).ok_or_else(|| format!("missing chunk {c}")),
        |chunk| {
            chunks.push(chunk);
            Ok(())
        },
    )?;
    Terrain::from_parts(terrain.desc().clone(), chunks).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleTarget {
    Layers,
    Foliage,
}

fn neighborhood(c: ChunkCoord) -> impl Iterator<Item = ChunkCoord> {
    (-1..=1).flat_map(move |dx| {
        (-1..=1)
            .filter_map(move |dz| Some(ChunkCoord::new(c.x.checked_add(dx)?, c.z.checked_add(dz)?)))
    })
}

pub(crate) fn validate_output(
    desc: &TerrainDesc,
    chunk: &TerrainChunk,
    seams: &mut BTreeMap<ChunkCoord, TerrainSeams>,
) -> Result<(), Error> {
    desc.validate_chunk(chunk).map_err(|e| e.to_string())?;
    let current = TerrainSeams::new(chunk);
    for c in neighborhood(chunk.coord()) {
        if let Some(previous) = seams.get(&c) {
            current.validate(previous).map_err(|e| e.to_string())?;
        }
    }
    seams.insert(chunk.coord(), current);
    Ok(())
}

/// Repaint actual coverage without materialising a rectangular elevation field.
/// The caller commits its provisional writes only after all chunks succeed.
#[allow(clippy::too_many_arguments)]
pub fn apply_streamed<T: Borrow<TerrainChunk> + Sync>(
    coverage: &TerrainCoverage<'_>,
    settings: &GeneratorSettings,
    area: Option<&GeoArea>,
    target: RuleTarget,
    threads: usize,
    mut progress: impl FnMut(crate::Progress),
    cancel: &AtomicBool,
    mut read: impl FnMut(ChunkCoord) -> Result<T, Error>,
    mut write: impl FnMut(TerrainChunk) -> Result<(), Error>,
) -> Result<(), Error> {
    settings.validate()?;
    let desc = coverage.description();
    settings.validate_rules(desc)?;
    let layers = target == RuleTarget::Layers;
    let coords = &desc.chunks;
    crate::budget::memory(coords.len() as u128 * 1024)?;
    let mut lo = [i64::MAX; 2];
    let mut hi = [i64::MIN; 2];
    for c in coords {
        for (a, v) in [c.x, c.z].into_iter().enumerate() {
            lo[a] = lo[a].min(i64::from(v) * 256);
            hi[a] = hi[a].max(i64::from(v) * 256 + 256);
        }
    }
    let cell_size = desc.cell_size;
    if !coords.is_empty() {
        check_area(settings, area, cell_size, lo, hi)?;
    }
    check(cancel)?;
    let stage = if layers { "layers" } else { "foliage" };
    progress(crate::Progress {
        stage,
        fraction: 0.0,
    });
    let mut seams = BTreeMap::new();
    let mut completed = 0;
    // Bound halo residency even on a host with many logical processors.
    for batch in coords.chunks(threads.clamp(1, 8)) {
        check(cancel)?;
        let prepared = &Prepared::new(settings, area, cell_size, batch);
        let mut sources = BTreeMap::new();
        for &coord in batch {
            for c in neighborhood(coord).filter(|&c| coverage.contains(c)) {
                if let std::collections::btree_map::Entry::Vacant(entry) = sources.entry(c) {
                    check(cancel)?;
                    let chunk = read(c)?;
                    let full: &TerrainChunk = chunk.borrow();
                    if full.coord() != c {
                        return Err(format!("unexpected chunk for {c}"));
                    }
                    desc.validate_chunk(full).map_err(|e| format!("{c}: {e}"))?;
                    entry.insert(chunk);
                }
            }
        }
        let neighbors: BTreeMap<_, &TerrainChunk> = sources
            .iter()
            .map(|(&c, chunk)| (c, chunk.borrow()))
            .collect();
        desc.validate_seams(&neighbors).map_err(|e| e.to_string())?;
        let sources = &neighbors;
        let built = std::thread::scope(|scope| {
            let jobs: Vec<_> = batch
                .iter()
                .map(|coord| {
                    scope.spawn(move || {
                        let old = sources[coord];
                        // Ordered (x,z) tie breaking matches the canonical sparse boundary.
                        let neighbors: Vec<_> = neighborhood(*coord)
                            .filter_map(|c| Some((c, *sources.get(&c)?)))
                            .collect();
                        let ox = i64::from(coord.x) * 256;
                        let oz = i64::from(coord.z) * 256;
                        let mut halo = vec![0; 259 * 259];
                        for z in -1..=257i64 {
                            check(cancel)?;
                            for x in -1..=257i64 {
                                let gx = ox + x;
                                let gz = oz + z;
                                halo[((z + 1) * 259 + x + 1) as usize] = if (0..=256).contains(&x)
                                    && (0..=256).contains(&z)
                                {
                                    old.height_q(x as usize, z as usize).unwrap()
                                } else {
                                    let mut best = None;
                                    for (c, chunk) in &neighbors {
                                        let lx = (gx - i64::from(c.x) * 256).clamp(0, 256);
                                        let lz = (gz - i64::from(c.z) * 256).clamp(0, 256);
                                        let dx = gx - (i64::from(c.x) * 256 + lx);
                                        let dz = gz - (i64::from(c.z) * 256 + lz);
                                        let d = dx * dx + dz * dz;
                                        if best.is_none_or(|(distance, _)| d < distance) {
                                            best = Some((
                                                d,
                                                chunk.height_q(lx as usize, lz as usize).unwrap(),
                                            ));
                                        }
                                    }
                                    best.unwrap().1
                                };
                            }
                        }
                        let sample =
                            |x: i64, z: i64| halo[((z - oz + 1) * 259 + x - ox + 1) as usize];
                        let fresh = chunk_selected(
                            *coord, desc, settings, &sample, 1, !layers, [0; 2], cancel, layers,
                            prepared,
                        )?;
                        let heights = (0..257)
                            .flat_map(|z| (0..257).map(move |x| old.height_q(x, z).unwrap()))
                            .collect();
                        let fresh_ref = &fresh;
                        let cells = (0..256)
                            .flat_map(|z| {
                                (0..256).map(move |x| {
                                    if layers {
                                        old.foliage_at(x, z).unwrap()
                                    } else {
                                        fresh_ref.foliage_at(x, z).unwrap()
                                    }
                                })
                            })
                            .collect();
                        TerrainChunk::from_parts(
                            *coord,
                            heights,
                            if layers {
                                *fresh.palette()
                            } else {
                                *old.palette()
                            },
                            if layers {
                                fresh.vertex_weights().to_vec()
                            } else {
                                old.vertex_weights().to_vec()
                            },
                            cells,
                        )
                        .map_err(|e| e.to_string())
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().map_err(|_| "rule worker panicked".to_string())?)
                .collect::<Result<Vec<_>, Error>>()
        })?;
        for chunk in built {
            check(cancel)?;
            validate_output(desc, &chunk, &mut seams)?;
            write(chunk)?;
            completed += 1;
        }
        progress(crate::Progress {
            stage,
            fraction: completed as f32 / coords.len() as f32,
        });
    }
    check(cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FoliageRule, LayerRule};
    use engine_terrain::{TerrainFoliageType, TerrainLayer};
    fn desc() -> TerrainDesc {
        let mut d = TerrainDesc::new(
            (0..8)
                .map(|i| TerrainLayer::new(i, format!("layer{i}"), "ground.png"))
                .collect(),
        );
        d.foliage_types = vec![
            TerrainFoliageType::new(0, "grass"),
            TerrainFoliageType::new(1, "flowers"),
        ];
        d
    }
    #[test]
    fn streamed_rules_read_only_occupied_neighbors_and_abort_on_a_failed_sink() {
        let mut d = desc();
        d.chunks = vec![
            ChunkCoord::new(-32767, 0),
            ChunkCoord::new(32767, 0),
            ChunkCoord::new(-32766, 1),
        ];
        let coverage = TerrainCoverage::new(&d).unwrap();
        let mut seen = Vec::new();
        let mut emitted = Vec::new();
        let settings = GeneratorSettings::default();
        for target in [RuleTarget::Layers, RuleTarget::Foliage] {
            let error = apply_streamed(
                &coverage,
                &settings,
                None,
                target,
                1,
                |_| {},
                &AtomicBool::new(false),
                |c| {
                    seen.push(c);
                    TerrainChunk::new(c, d.layers[0].id).map_err(|e| e.to_string())
                },
                |chunk| {
                    emitted.push(chunk.coord());
                    if emitted.len() == 2 {
                        return Err("disk full".into());
                    }
                    Ok(())
                },
            )
            .unwrap_err();
            assert_eq!(error, "disk full");
            assert_eq!(emitted, d.chunks[..2]);
            assert_eq!(seen, vec![d.chunks[0], d.chunks[2], d.chunks[1]]);
            seen.clear();
            emitted.clear();
        }
    }

    #[test]
    fn ordered_layers_masks_and_normalization() {
        let d = desc();
        let cancel = AtomicBool::new(false);
        let mut s = GeneratorSettings {
            layers: (0..8)
                .map(|layer| LayerRule {
                    layer,
                    strength: 0.3,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let c = chunk(ChunkCoord::new(0, 0), &d, &s, &|_, _| 0, 1, true, &cancel).unwrap();
        assert_eq!(*c.palette(), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert!(
            c.vertex_weights()
                .iter()
                .all(|w| w.iter().map(|v| u32::from(*v)).sum::<u32>() == 255)
        );
        s.layers[7].strength = 1.0;
        let c = chunk(ChunkCoord::new(0, 0), &d, &s, &|_, _| 0, 1, true, &cancel).unwrap();
        assert_eq!(c.vertex_weights()[100][7], 255);
        assert_eq!(edge(5.0, [0.0, 10.0], 10.0), 0.5);
        assert_eq!(edge(-1.0, [0.0, 10.0], 0.0), 0.0);
        assert_eq!(slope_mask(100000.0, [0.0, 90.0], 5.0), 1.0);
        assert_eq!(slope_mask(1.0, [0.0, 30.0], 0.0), 0.0);
        assert_eq!(slope_mask(1.0, [40.0, 50.0], 0.0), 1.0);
        assert!(slope_mask(tangent(42.0), [40.0, 60.0], 5.0) > 0.0);
        s.layers = vec![
            LayerRule::default(),
            LayerRule {
                layer: 1,
                slope: [40.0, 50.0],
                ..Default::default()
            },
        ];
        let c = chunk(
            ChunkCoord::new(0, 0),
            &d,
            &s,
            &|x, _| x * 64,
            1,
            false,
            &cancel,
        )
        .unwrap();
        assert_eq!(c.vertex_weights()[100][1], 255);
    }
    #[test]
    fn coherent_noise_hard_boundaries_threads_progress_and_cancel() {
        let mut d = desc();
        d.chunks = vec![
            ChunkCoord::new(-1, 0),
            ChunkCoord::new(0, 0),
            ChunkCoord::new(0, 1),
        ];
        let t = Terrain::new(d).unwrap();
        let cancel = AtomicBool::new(false);
        let mut s = GeneratorSettings {
            layers: vec![
                LayerRule::default(),
                LayerRule {
                    layer: 1,
                    height: [0.0, 100.0],
                    noise: 1.0,
                    ..Default::default()
                },
            ],
            foliage: vec![FoliageRule {
                coverage: 0.5,
                patch_size: 8.0,
                ..Default::default()
            }],
            ..Default::default()
        };
        let one = apply_layers(&t, &s, None, 1, |_| {}, &cancel).unwrap();
        let mut previous = 0.0;
        assert_eq!(
            one,
            apply_layers(
                &t,
                &s,
                None,
                3,
                |p| {
                    assert!(p.fraction >= previous);
                    previous = p.fraction;
                },
                &cancel
            )
            .unwrap()
        );
        assert_eq!(previous, 1.0);
        assert_eq!(
            apply_foliage(&t, &s, None, 1, |_| {}, &cancel).unwrap(),
            apply_foliage(&t, &s, None, 3, |_| {}, &cancel).unwrap()
        );
        let c = one.chunk(ChunkCoord::new(0, 0)).unwrap();
        let value = |x, z| c.layer_weight(x, z, 1).unwrap();
        assert!(c.vertex_weights().iter().any(|w| w[1] == 0));
        assert!(c.vertex_weights().iter().any(|w| w[1] == 255));
        for z in 1..256 {
            for x in 1..256 {
                let v = value(x, z);
                assert!(
                    [
                        value(x - 1, z),
                        value(x + 1, z),
                        value(x, z - 1),
                        value(x, z + 1)
                    ]
                    .contains(&v)
                );
            }
        }
        s.layers[1].noise = 0.0;
        assert_ne!(one, apply_layers(&t, &s, None, 1, |_| {}, &cancel).unwrap());
        for i in 0..8 {
            assert_ne!(rule_seed(10, i + 1), rule_seed(11, i));
        }
        for layers in [true, false] {
            cancel.store(false, Ordering::Relaxed);
            assert!(
                apply(
                    &t,
                    &s,
                    None,
                    2,
                    |_| cancel.store(true, Ordering::Relaxed),
                    &cancel,
                    layers
                )
                .is_err()
            );
        }
    }
    #[test]
    fn foliage_coverage_order_and_repainting_sparse_terrain() {
        let mut d = desc();
        let cancel = AtomicBool::new(false);
        let coords = [
            ChunkCoord::new(-1, -1),
            ChunkCoord::new(0, -1),
            ChunkCoord::new(-1, 0),
        ];
        d.chunks = coords.to_vec();
        let mut s = GeneratorSettings {
            foliage: vec![FoliageRule {
                r#type: 0,
                coverage: 0.0,
                ..Default::default()
            }],
            ..Default::default()
        };
        let t = Terrain::new(d).unwrap();
        let empty = apply_foliage(&t, &s, None, 2, |_| {}, &cancel).unwrap();
        assert_eq!(empty, t);
        s.foliage[0].coverage = 0.5;
        let half = apply_foliage(&t, &s, None, 2, |_| {}, &cancel).unwrap();
        let count = half
            .chunks()
            .flat_map(|(_, c)| {
                (0..256).flat_map(move |z| (0..256).map(move |x| c.foliage_at(x, z).unwrap()))
            })
            .filter(|c| c.density > 0)
            .count();
        assert!(count > 80000 && count < 120000, "{count}");
        s.foliage[0].coverage = 1.0;
        s.foliage.push(FoliageRule {
            r#type: 1,
            ..Default::default()
        });
        let full = apply_foliage(&t, &s, None, 2, |_| {}, &cancel).unwrap();
        assert!(
            full.chunks()
                .all(|(_, c)| c.foliage_at(10, 10).unwrap().type_id == 1)
        );
        s.layers = vec![LayerRule {
            layer: 2,
            ..Default::default()
        }];
        let painted = apply_layers(&full, &s, None, 2, |_| {}, &cancel).unwrap();
        for (coord, c) in painted.chunks() {
            let old = full.chunk(*coord).unwrap();
            assert_eq!(c.height_offsets(), old.height_offsets());
            assert_eq!(c.foliage_at(20, 20), old.foliage_at(20, 20));
            assert_eq!(c.layer_weight(0, 0, 2), Some(255));
        }
        s.foliage[0].r#type = 200;
        assert!(apply_layers(&t, &s, None, 2, |_| {}, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(
            apply_foliage(&t, &GeneratorSettings::default(), None, 2, |_| {}, &cancel).is_err()
        );
    }
}
