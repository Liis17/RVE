use super::roads::Roads;
use super::*;
use crate::rules::{Prepared, check, chunk_selected};
use engine_terrain::{ChunkCoord, Terrain, TerrainChunk};
use std::collections::BTreeMap;

/// Named generation stage and monotonic completion fraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: &'static str,
    pub fraction: f32,
}
/// Terrain with the total of `Tile::steep`.
pub struct Generated {
    pub terrain: Terrain,
    pub steep: u64,
}
/// A chunk with its count from `Tile::steep`.
type Counted = (TerrainChunk, u32);
impl Plan {
    fn prepared(&self, rect: Grid) -> Prepared<'_> {
        Prepared::new(
            &self.settings,
            self.area.as_deref(),
            self.desc.cell_size,
            &coordinates(rect),
        )
    }
    /// Exact full-resolution preview, including layers and foliage.
    pub fn chunks(
        &self,
        coarse: &Coarse,
        rect: Grid,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Vec<TerrainChunk>, Error> {
        rect.validate()?;
        let roads = self.roads(coarse, cancel)?;
        let chunks = self.chunks_except(
            coarse,
            roads.as_ref(),
            rect,
            threads,
            &mut progress,
            cancel,
            &BTreeMap::new(),
            &self.prepared(rect),
        )?;
        Ok(chunks.into_iter().map(|(chunk, _)| chunk).collect())
    }
    #[allow(clippy::too_many_arguments)]
    fn chunks_except(
        &self,
        coarse: &Coarse,
        roads: Option<&Roads>,
        rect: Grid,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
        cached: &BTreeMap<ChunkCoord, Counted>,
        prepared: &Prepared<'_>,
    ) -> Result<Vec<Counted>, Error> {
        self.settings.validate_rules(&self.desc)?;
        let relief = self.relief(coarse, rect, threads, |p| progress(p * 0.8), cancel)?;
        let tile = self.grade_with(roads, &relief, threads, cancel)?;
        drop(relief);
        let chunks = self.assemble_tile(
            &tile,
            rect,
            threads,
            |p| progress(0.8 + p * 0.2),
            cancel,
            cached,
            prepared,
        )?;
        Ok(chunks
            .into_iter()
            .map(|chunk| {
                let steep = tile.steep[&chunk.coord()];
                (chunk, steep)
            })
            .collect())
    }
    /// Assemble rules using exact heights from this plan and rectangle, without height generation.
    pub fn chunks_from_tile(
        &self,
        tile: &Tile,
        rect: Grid,
        threads: usize,
        progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Vec<TerrainChunk>, Error> {
        rect.validate()?;
        self.settings.validate_rules(&self.desc)?;
        let origin = rect.origin.map(|v| i64::from(v) * 256 - 1);
        let size = rect.size.map(|v| v as usize * 256 + 3);
        let (lo, hi) = self.bounds();
        if (0..2)
            .any(|a| origin[a] + 1 < lo[a] || origin[a] + 1 + i64::from(rect.size[a]) * 256 > hi[a])
        {
            return Err("tile: outside prepared grid".into());
        }
        if tile.origin != origin || tile.size != size || tile.heights.len() != size[0] * size[1] {
            return Err("tile: dimensions do not match rectangle".into());
        }
        self.assemble_tile(
            tile,
            rect,
            threads,
            progress,
            cancel,
            &BTreeMap::new(),
            &self.prepared(rect),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn assemble_tile(
        &self,
        tile: &Tile,
        rect: Grid,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
        cached: &BTreeMap<ChunkCoord, Counted>,
        prepared: &Prepared<'_>,
    ) -> Result<Vec<TerrainChunk>, Error> {
        let sample = |x: i64, z: i64| {
            tile.heights
                [(z - tile.origin[1]) as usize * tile.size[0] + (x - tile.origin[0]) as usize]
        };
        let coords: Vec<_> = coordinates(rect)
            .into_iter()
            .filter(|c| !cached.contains_key(c))
            .collect();
        let mut result = Vec::new();
        for batch in coords.chunks(threads.max(1)) {
            check(cancel)?;
            let built = std::thread::scope(|scope| {
                let jobs = batch
                    .iter()
                    .map(|coord| {
                        let sample = &sample;
                        scope.spawn(move || {
                            chunk_selected(
                                *coord,
                                &self.desc,
                                &self.settings,
                                sample,
                                1,
                                true,
                                [0; 2],
                                cancel,
                                true,
                                prepared,
                            )
                        })
                    })
                    .collect::<Vec<_>>();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .map_err(|_| "chunk worker panicked".to_string())?
                    })
                    .collect::<Result<Vec<_>, Error>>()
            })?;
            result.extend(built);
            progress(result.len() as f32 / coords.len() as f32);
        }
        check(cancel)?;
        Ok(result)
    }
    pub fn generate(
        &self,
        threads: usize,
        progress: impl FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Terrain, Error> {
        self.generate_with_chunks(Vec::new(), None, threads, progress, cancel)
            .map(|generated| generated.terrain)
    }
    /// Reuse exact previews produced by this plan together with their counts from `Tile::steep`.
    /// Inputs must have matching settings.
    pub fn generate_with_chunks(
        &self,
        ready: Vec<(TerrainChunk, u32)>,
        coarse: Option<&Coarse>,
        threads: usize,
        mut progress: impl FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Generated, Error> {
        self.settings.validate_rules(&self.desc)?;
        check(cancel)?;
        let mut cached = BTreeMap::new();
        let coords = coordinates(self.grid);
        let allowed: std::collections::BTreeSet<_> = coords.iter().copied().collect();
        for c in ready {
            if !allowed.contains(&c.0.coord()) || cached.insert(c.0.coord(), c).is_some() {
                return Err("ready chunks: duplicate or outside grid".into());
            }
        }
        if cached.len() == coords.len() {
            check(cancel)?;
            progress(Progress {
                stage: "chunks",
                fraction: 1.0,
            });
            check(cancel)?;
            return self.finish(coords, cached.into_values().collect());
        }
        let computed;
        let coarse = if let Some(coarse) = coarse {
            coarse
        } else {
            progress(Progress {
                stage: "draft",
                fraction: 0.0,
            });
            let draft = self.draft(
                threads,
                |p| {
                    progress(Progress {
                        stage: "draft",
                        fraction: p * 0.1,
                    })
                },
                cancel,
            )?;
            progress(Progress {
                stage: "coarse",
                fraction: 0.1,
            });
            computed = self.continue_coarse_ref(
                &draft,
                threads,
                |p| {
                    progress(Progress {
                        stage: "coarse",
                        fraction: 0.1 + p * 0.2,
                    })
                },
                cancel,
            )?;
            &computed
        };
        progress(Progress {
            stage: "chunks",
            fraction: 0.3,
        });
        let roads = self.roads(coarse, cancel)?;
        let mut result = Vec::with_capacity(coords.len());
        let prepared = &self.prepared(self.grid);
        // One step-one window and its quantized halo are live at a time.
        for z in (0..self.grid.size[1]).step_by(8) {
            for x in (0..self.grid.size[0]).step_by(8) {
                check(cancel)?;
                let rect = Grid {
                    origin: [
                        self.grid.origin[0] + x as i32,
                        self.grid.origin[1] + z as i32,
                    ],
                    size: [8.min(self.grid.size[0] - x), 8.min(self.grid.size[1] - z)],
                };
                let window = coordinates(rect);
                if window.iter().all(|c| cached.contains_key(c)) {
                    result.extend(window.iter().map(|c| cached.remove(c).unwrap()));
                } else {
                    let offset = result.len() as f32;
                    let count = window.len() as f32;
                    let fresh = self.chunks_except(
                        coarse,
                        roads.as_ref(),
                        rect,
                        threads,
                        |p| {
                            progress(Progress {
                                stage: "chunks",
                                fraction: 0.3 + 0.7 * (offset + p * count) / coords.len() as f32,
                            })
                        },
                        cancel,
                        &cached,
                        prepared,
                    )?;
                    result.extend(fresh);
                    result.extend(window.iter().filter_map(|c| cached.remove(c)));
                }
                progress(Progress {
                    stage: "chunks",
                    fraction: 0.3 + 0.7 * result.len() as f32 / coords.len() as f32,
                });
            }
        }
        check(cancel)?;
        self.finish(coords, result)
    }
    fn finish(&self, coords: Vec<ChunkCoord>, chunks: Vec<Counted>) -> Result<Generated, Error> {
        let mut desc = self.desc.clone();
        desc.chunks = coords;
        let steep = chunks.iter().map(|(_, count)| u64::from(*count)).sum();
        let chunks = chunks.into_iter().map(|(chunk, _)| chunk).collect();
        let terrain = Terrain::from_parts(desc, chunks).map_err(|e| e.to_string())?;
        Ok(Generated { terrain, steep })
    }
    /// Step-sixteen preview packed into chunks in the reduced coordinate grid.
    /// Unused cells at the far edge continue the terrain boundary. Foliage is empty.
    pub fn draft_chunks(
        &self,
        draft: &Draft,
        cancel: &AtomicBool,
    ) -> Result<Vec<TerrainChunk>, Error> {
        self.draft_chunks_rect(draft, self.grid, cancel)
    }
    /// Reduced preview of a rectangle in the prepared grid. Chunk coordinates start
    /// at zero; place them at rect.origin with sixteen-times source cell spacing.
    pub fn draft_chunks_rect(
        &self,
        draft: &Draft,
        rect: Grid,
        cancel: &AtomicBool,
    ) -> Result<Vec<TerrainChunk>, Error> {
        rect.validate()?;
        for a in 0..2 {
            if rect.origin[a] < self.grid.origin[a]
                || i64::from(rect.origin[a]) + i64::from(rect.size[a])
                    > i64::from(self.grid.origin[a]) + i64::from(self.grid.size[a])
            {
                return Err("draft rectangle: outside prepared grid".into());
            }
        }
        check(cancel)?;
        self.settings.validate_rules(&self.desc)?;
        let lo = self.grid.origin.map(|v| i64::from(v) * 256);
        let hi = [
            lo[0] + i64::from(self.grid.size[0]) * 256,
            lo[1] + i64::from(self.grid.size[1]) * 256,
        ];
        let quanta = draft
            .field
            .h
            .iter()
            .map(|h| {
                quantize_height(f64::from(*h) + self.offset, self.desc.height_step)
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let preview_lo = rect.origin.map(|v| i64::from(v) * 256);
        let sample = |x: i64, z: i64| {
            let x = x.clamp(lo[0], hi[0]);
            let z = z.clamp(lo[1], hi[1]);
            let i = ((z - lo[1]) / 16) as usize * draft.field.size[0] + ((x - lo[0]) / 16) as usize;
            quanta[i]
        };
        let grid = Grid {
            origin: [0, 0],
            size: rect.size.map(|v| v.div_ceil(16)),
        };
        let mut desc = self.desc.clone();
        // Preview cell spacing is sixteen times the source spacing.
        desc.chunks = coordinates(grid);
        let prepared = &self.prepared(rect);
        let mut chunks = Vec::new();
        for coord in &desc.chunks {
            chunks.push(chunk_selected(
                *coord,
                &self.desc,
                &self.settings,
                &sample,
                16,
                false,
                preview_lo,
                cancel,
                true,
                prepared,
            )?);
        }
        Ok(chunks)
    }
}
fn coordinates(grid: Grid) -> Vec<ChunkCoord> {
    (0..grid.size[1])
        .flat_map(|z| {
            (0..grid.size[0])
                .map(move |x| ChunkCoord::new(grid.origin[0] + x as i32, grid.origin[1] + z as i32))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FoliageRule, LayerRule};
    #[test]
    fn preview_threads_cache_negative_origin_and_cancellation() {
        for width in [2, 3] {
            let mut s = GeneratorSettings {
                grid: Some(Grid {
                    origin: [-2, -1],
                    size: [width, 2],
                }),
                ..Default::default()
            };
            s.erosion.enabled = false;
            s.layers = vec![
                LayerRule::default(),
                LayerRule {
                    layer: 1,
                    height: [0.0, 100.0],
                    noise: 0.3,
                    ..Default::default()
                },
            ];
            s.foliage = vec![FoliageRule {
                coverage: 0.5,
                patch_size: 8.0,
                ..Default::default()
            }];
            let mut desc = TerrainDesc::new(vec![
                engine_terrain::TerrainLayer::new(0, "ground", "ground.png"),
                engine_terrain::TerrainLayer::new(1, "sand", "sand.png"),
            ]);
            desc.foliage_types = vec![engine_terrain::TerrainFoliageType::new(0, "grass")];
            let p = prepare(s, desc, None, None).unwrap();
            let cancel = AtomicBool::new(false);
            let draft = p.draft(2, |_| {}, &cancel).unwrap();
            let reduced = p.draft_chunks(&draft, &cancel).unwrap();
            assert_eq!(reduced.len(), 1);
            assert_eq!(
                reduced[0].height_q(0, 0).unwrap(),
                quantize_height(f64::from(draft.heights()[0]) + p.offset, p.desc.height_step)
                    .unwrap()
            );
            assert_eq!(
                reduced[0].foliage_at(20, 20),
                Some(engine_terrain::FoliageCell::EMPTY)
            );
            let coarse = p.coarse(2, |_| {}, &cancel).unwrap();
            let preview = p
                .chunks(
                    &coarse,
                    Grid {
                        origin: [-1, -1],
                        size: [1, 1],
                    },
                    2,
                    |_| {},
                    &cancel,
                )
                .unwrap();
            let rect = Grid {
                origin: [-1, -1],
                size: [1, 1],
            };
            let mut tile = p.tile(&coarse, rect, 2, |_| {}, &cancel).unwrap();
            assert_eq!(
                preview,
                p.chunks_from_tile(&tile, rect, 2, |_| {}, &cancel).unwrap()
            );
            tile.heights.pop();
            assert!(p.chunks_from_tile(&tile, rect, 2, |_| {}, &cancel).is_err());
            let mut previous = 0.0;
            let t = p
                .generate(
                    1,
                    |v| {
                        assert!(v.fraction >= previous);
                        previous = v.fraction;
                    },
                    &cancel,
                )
                .unwrap();
            assert_eq!(t.chunk(ChunkCoord::new(-1, -1)).unwrap(), &preview[0]);
            let reused = p
                .generate_with_chunks(
                    preview.into_iter().map(|c| (c, 0)).collect(),
                    Some(&coarse),
                    3,
                    |_| {},
                    &cancel,
                )
                .unwrap()
                .terrain;
            assert_eq!(t, reused);
            let complete: Vec<_> = t.chunks().map(|(_, c)| (c.clone(), 0)).collect();
            let mut stages = Vec::new();
            assert_eq!(
                t,
                p.generate_with_chunks(complete, None, 2, |v| stages.push(v.stage), &cancel)
                    .unwrap()
                    .terrain
            );
            assert_eq!(stages, ["chunks"]);
            assert_eq!(
                t,
                p.generate_with_chunks(Vec::new(), Some(&coarse), 2, |_| {}, &cancel)
                    .unwrap()
                    .terrain
            );
            assert_eq!(
                t,
                crate::apply_layers(&t, &p.settings, None, 1, |_| {}, &cancel).unwrap()
            );
            assert_eq!(
                t,
                crate::apply_foliage(&t, &p.settings, None, 3, |_| {}, &cancel).unwrap()
            );
            let parallel = p.generate(3, |_| {}, &cancel).unwrap();
            assert_eq!(t, parallel);
            for stage in ["draft", "coarse", "chunks"] {
                cancel.store(false, std::sync::atomic::Ordering::Relaxed);
                assert!(
                    p.generate(
                        2,
                        |v| if v.stage == stage {
                            cancel.store(true, std::sync::atomic::Ordering::Relaxed)
                        },
                        &cancel
                    )
                    .is_err()
                );
            }
        }
    }
}
