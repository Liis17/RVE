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
        crate::budget::exact(rect)?;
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
        crate::budget::exact(rect)?;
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
        for batch in coords.chunks(threads.clamp(1, 64)) {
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
        progress: impl FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Generated, Error> {
        let mut chunks = Vec::new();
        let count = self.grid.chunk_count()?;
        crate::budget::memory(count as u128 * 800_000)?;
        let steep = self.generate_streamed(ready, coarse, threads, progress, cancel, |chunk| {
            chunks.push(chunk);
            Ok(())
        })?;
        let mut desc = self.desc.clone();
        desc.chunks = coordinates(self.grid);
        let terrain = Terrain::from_parts(desc, chunks).map_err(|e| e.to_string())?;
        Ok(Generated { terrain, steep })
    }

    /// Emit one exact 8x8 window at a time in z/x order. The sink is provisional
    /// until this call succeeds, including seam checks across window boundaries.
    pub fn generate_streamed(
        &self,
        ready: Vec<(TerrainChunk, u32)>,
        coarse: Option<&Coarse>,
        threads: usize,
        mut progress: impl FnMut(Progress),
        cancel: &AtomicBool,
        mut write: impl FnMut(TerrainChunk) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        self.settings.validate_rules(&self.desc)?;
        check(cancel)?;
        let mut cached = BTreeMap::new();
        let total = self.grid.chunk_count()?;
        crate::budget::memory(total as u128 * 1024)?;
        for c in ready {
            if !self.grid.contains(c.0.coord()) || cached.insert(c.0.coord(), c).is_some() {
                return Err("ready chunks: duplicate or outside grid".into());
            }
        }
        let mut steep = 0u64;
        let mut seams = BTreeMap::new();
        let mut emit = |(chunk, count): Counted| {
            check(cancel)?;
            crate::rules::validate_output(&self.desc, &chunk, &mut seams)?;
            write(chunk)?;
            steep = steep
                .checked_add(u64::from(count))
                .ok_or("steep count overflow")?;
            Ok::<_, Error>(())
        };
        if cached.len() == total {
            for c in self.grid.coordinates()? {
                emit(cached.remove(&c).unwrap())?;
            }
            progress(Progress {
                stage: "chunks",
                fraction: 1.0,
            });
            check(cancel)?;
            return Ok(steep);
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
        let mut completed = 0;
        for z in (0..self.grid.size[1]).step_by(8) {
            for x in (0..self.grid.size[0]).step_by(8) {
                check(cancel)?;
                let rect = Grid {
                    origin: [
                        self.grid.origin[0].wrapping_add_unsigned(x),
                        self.grid.origin[1].wrapping_add_unsigned(z),
                    ],
                    size: [8.min(self.grid.size[0] - x), 8.min(self.grid.size[1] - z)],
                };
                let window = coordinates(rect);
                let count = window.len();
                if !window.iter().all(|c| cached.contains_key(c)) {
                    let fresh = self.chunks_except(
                        coarse,
                        roads.as_ref(),
                        rect,
                        threads,
                        |p| {
                            progress(Progress {
                                stage: "chunks",
                                fraction: 0.3
                                    + 0.7 * (completed as f32 + p * count as f32) / total as f32,
                            })
                        },
                        cancel,
                        &cached,
                        &self.prepared(rect),
                    )?;
                    cached.extend(fresh.into_iter().map(|v| (v.0.coord(), v)));
                }
                for c in window {
                    emit(cached.remove(&c).unwrap())?;
                }
                completed += count;
                progress(Progress {
                    stage: "chunks",
                    fraction: 0.3 + 0.7 * completed as f32 / total as f32,
                });
            }
        }
        check(cancel)?;
        Ok(steep)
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
        crate::budget::memory(grid.chunk_count()? as u128 * 800_000)?;
        desc.chunks = coordinates(grid);
        let mut chunks = Vec::new();
        for coord in &desc.chunks {
            // A draft chunk samples only 16x16 full chunks. Index OSM bands
            // only for this footprint, including a partial last row/column.
            let offset = [coord.x, coord.z].map(|v| v as u32 * 16);
            let footprint = Grid {
                origin: std::array::from_fn(|a| rect.origin[a].wrapping_add_unsigned(offset[a])),
                size: std::array::from_fn(|a| (rect.size[a] - offset[a]).min(16)),
            };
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
                &self.prepared(footprint),
            )?);
        }
        Ok(chunks)
    }
}
fn coordinates(grid: Grid) -> Vec<ChunkCoord> {
    grid.coordinates().expect("validated grid").collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FoliageRule, LayerRule};
    #[test]
    fn streamed_windows_preserve_global_sampling_order_seams_and_cached_preview() {
        let grid = Grid {
            origin: [-9, -1],
            size: [9, 1],
        };
        let mut s = GeneratorSettings {
            grid: Some(grid),
            ..Default::default()
        };
        s.erosion.duration = 0.;
        let desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "soil",
            "ground.png",
        )]);
        let p = prepare(s, desc, None, None).unwrap();
        let cancel = AtomicBool::new(false);
        let coarse = p.coarse(2, |_| {}, &cancel).unwrap();
        let expected = p.chunks(&coarse, grid, 1, |_| {}, &cancel).unwrap();
        let ready = vec![(expected[1].clone(), 3), (expected[8].clone(), 2)];
        let mut emitted = Vec::new();
        let mut last = 0.;
        let steep = p
            .generate_streamed(
                ready,
                Some(&coarse),
                3,
                |p| {
                    assert!(p.fraction >= last);
                    last = p.fraction;
                },
                &cancel,
                |chunk| {
                    emitted.push(chunk);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(expected, emitted);
        assert_eq!(last, 1.);
        assert_eq!(steep, 5);
        let mut count = 0;
        let result = p.generate_streamed(
            expected.into_iter().map(|c| (c, 0)).collect(),
            None,
            1,
            |_| {},
            &cancel,
            |_| {
                count += 1;
                cancel.store(true, Ordering::Relaxed);
                Ok(())
            },
        );
        assert!(result.unwrap_err().contains("cancel"));
        assert_eq!(count, 1);
    }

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
