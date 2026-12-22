use crate::{Error, GeneratorSettings};
use engine_terrain::{ChunkCoord, FoliageCell, Terrain, TerrainChunk, TerrainDesc};
use std::sync::atomic::{AtomicBool, Ordering};

fn tangent(d: f64) -> f64 {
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
fn slope_mask(v: f64, range: [f64; 2], falloff: f64) -> f64 {
    if v < tangent(range[0]) || v > tangent(range[1]) {
        return 0.0;
    }
    if falloff == 0.0 {
        return 1.0;
    }
    let low = if range[0] == 0.0 {
        1.0
    } else {
        ((v - tangent(range[0])) / (tangent((range[0] + falloff).min(89.999)) - tangent(range[0])))
            .clamp(0.0, 1.0)
    };
    let high = if range[1] == 90.0 {
        1.0
    } else {
        ((tangent(range[1]) - v) / (tangent(range[1]) - tangent((range[1] - falloff).max(0.0))))
            .clamp(0.0, 1.0)
    };
    let t = low.min(high);
    t * t * (3.0 - 2.0 * t)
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
pub(crate) fn chunk(
    coord: ChunkCoord,
    desc: &TerrainDesc,
    settings: &GeneratorSettings,
    sample: &(impl Fn(i64, i64) -> i64 + Sync),
    step: i64,
    foliage: bool,
    cancel: &AtomicBool,
) -> Result<TerrainChunk, Error> {
    chunk_at(coord, desc, settings, sample, step, foliage, [0; 2], cancel)
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn chunk_at(
    coord: ChunkCoord,
    desc: &TerrainDesc,
    settings: &GeneratorSettings,
    sample: &(impl Fn(i64, i64) -> i64 + Sync),
    step: i64,
    foliage: bool,
    origin: [i64; 2],
    cancel: &AtomicBool,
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
    for z in 0..257 {
        check(cancel)?;
        for x in 0..257 {
            let gx = origin[0] + (i64::from(coord.x) * 256 + x as i64) * step;
            let gz = origin[1] + (i64::from(coord.z) * 256 + z as i64) * step;
            let q = sample(gx, gz);
            heights.push(q);
            let dx = (sample(gx + step, gz) as f64 - sample(gx - step, gz) as f64) * meters
                / (2.0 * distance);
            let dz = (sample(gx, gz + step) as f64 - sample(gx, gz - step) as f64) * meters
                / (2.0 * distance);
            let slope = (dx * dx + dz * dz).sqrt();
            let mut w = [0.0; 8];
            w[0] = 1.0;
            for (i, r) in settings.layers.iter().enumerate() {
                let mask = edge(q as f64 * meters, r.height, r.height_falloff)
                    * slope_mask(slope, r.slope, r.slope_falloff);
                let alpha = (mask
                    - r.noise
                        * random(settings.seed.wrapping_add(i as u32), gx, gz)
                        * (1.0 - mask))
                    .clamp(0.0, 1.0)
                    * r.strength;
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
                            && slope >= tangent(r.slope[0])
                            && slope <= tangent(r.slope[1])
                            && r.coverage > 0.0
                            && (r.coverage == 1.0
                                || patch(
                                    settings.seed.wrapping_add(i as u32),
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

/// Repaint current heights; foliage remains byte-identical.
pub fn apply_layers(
    terrain: &Terrain,
    settings: &GeneratorSettings,
    cancel: &AtomicBool,
) -> Result<Terrain, Error> {
    apply(terrain, settings, cancel, true)
}
/// Replace foliage from current heights; layers remain byte-identical.
pub fn apply_foliage(
    terrain: &Terrain,
    settings: &GeneratorSettings,
    cancel: &AtomicBool,
) -> Result<Terrain, Error> {
    apply(terrain, settings, cancel, false)
}
fn apply(
    terrain: &Terrain,
    settings: &GeneratorSettings,
    cancel: &AtomicBool,
    layers: bool,
) -> Result<Terrain, Error> {
    settings.validate()?;
    settings.validate_rules(terrain.desc())?;
    check(cancel)?;
    // A canonical sample is independent of the chunk being repainted. Missing neighbors
    // continue the nearest available boundary, with coordinate order breaking ties.
    let sample = |x: i64, z: i64| {
        terrain.height_q_at(x, z).unwrap_or_else(|| {
            let mut best = None;
            for (coord, c) in terrain.chunks() {
                let lx = (x - i64::from(coord.x) * 256).clamp(0, 256);
                let lz = (z - i64::from(coord.z) * 256).clamp(0, 256);
                let dx = x - (i64::from(coord.x) * 256 + lx);
                let dz = z - (i64::from(coord.z) * 256 + lz);
                let distance = i128::from(dx) * i128::from(dx) + i128::from(dz) * i128::from(dz);
                if best.is_none_or(|(d, _)| distance < d) {
                    best = Some((distance, c.height_q(lx as usize, lz as usize).unwrap()));
                }
            }
            best.unwrap().1
        })
    };
    let mut chunks = Vec::new();
    for (coord, old) in terrain.chunks() {
        let fresh = chunk(*coord, terrain.desc(), settings, &sample, 1, true, cancel)?;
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
        chunks.push(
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
            .map_err(|e| e.to_string())?,
        );
    }
    Terrain::from_parts(terrain.desc().clone(), chunks).map_err(|e| e.to_string())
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
        let empty = apply_foliage(&t, &s, &cancel).unwrap();
        assert_eq!(empty, t);
        s.foliage[0].coverage = 0.5;
        let half = apply_foliage(&t, &s, &cancel).unwrap();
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
        let full = apply_foliage(&t, &s, &cancel).unwrap();
        assert!(
            full.chunks()
                .all(|(_, c)| c.foliage_at(10, 10).unwrap().type_id == 1)
        );
        s.layers = vec![LayerRule {
            layer: 2,
            ..Default::default()
        }];
        let painted = apply_layers(&full, &s, &cancel).unwrap();
        for (coord, c) in painted.chunks() {
            let old = full.chunk(*coord).unwrap();
            assert_eq!(c.height_offsets(), old.height_offsets());
            assert_eq!(c.foliage_at(20, 20), old.foliage_at(20, 20));
            assert_eq!(c.layer_weight(0, 0, 2), Some(255));
        }
        s.foliage[0].r#type = 200;
        assert!(apply_layers(&t, &s, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(apply_foliage(&t, &GeneratorSettings::default(), &cancel).is_err());
    }
}
