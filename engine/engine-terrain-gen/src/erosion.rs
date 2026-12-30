//! Global drainage erosion and bounded local detail erosion.
#[path = "drainage.rs"]
mod drainage;
use crate::{
    BaseSettings, ErosionSettings, Error, GeneratorSettings, GeoArea, Grid, Heightmap, Noise,
    NoiseSettings, check_area,
};
use engine_terrain::{ChunkCoord, TerrainDesc, quantize_height};
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub const ITERATION_RADIUS: usize = 4;
const HALO: i64 = 256;

/// Immutable generation inputs. A heightmap source is required only for heightmap bases,
/// an area only for settings with `geo`.
pub struct Plan {
    settings: GeneratorSettings,
    grid: Grid,
    desc: TerrainDesc,
    source: Option<Heightmap>,
    area: Option<Arc<GeoArea>>,
    noise: Noise,
    offset: f64,
}
/// Completed step-four field, also usable as a draft preview.
pub struct Coarse {
    field: Field,
}
/// Completed step-sixteen draft. Continue only with the originating Plan.
pub struct Draft {
    field: Field,
}
impl Draft {
    pub fn size(&self) -> [usize; 2] {
        self.field.size
    }
    pub fn step(&self) -> i64 {
        self.field.step
    }
    /// Heights relative to Plan::height_offset.
    pub fn heights(&self) -> &[f32] {
        &self.field.h
    }
}
/// Exact row-major heights before roads relative to Plan::height_offset, including one vertex
/// around the chunk rectangle.
pub struct Relief {
    origin: [i64; 2],
    size: [usize; 2],
    heights: Vec<f32>,
}
/// Row-major quantized vertices with graded roads, including one vertex around the chunk
/// rectangle.
pub struct Tile {
    pub origin: [i64; 2],
    pub size: [usize; 2],
    pub heights: Vec<i64>,
    /// Vertices of each chunk where the slope beside a road is steeper than its setting, because
    /// the terrain is too far from the road at the end of `reach`.
    pub steep: BTreeMap<ChunkCoord, u32>,
}
/// Results of a plan outdated by `Plan::replace_rules`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalidated {
    Nothing,
    Chunks,
    /// Tiles with graded roads, and chunks.
    Roads,
}

pub fn prepare(
    settings: GeneratorSettings,
    desc: TerrainDesc,
    source: Option<Heightmap>,
    area: Option<Arc<GeoArea>>,
) -> Result<Plan, Error> {
    settings.validate()?;
    desc.validate().map_err(|e| e.to_string())?;
    let grid = settings
        .grid
        .ok_or("grid: resolve the terrain bounds before prepare")?;
    let (noise_settings, offset) = match &settings.base {
        BaseSettings::Noise(n) => (n.clone(), n.base_height),
        BaseSettings::Heightmap(h) => {
            if source.is_none() {
                return Err("base.path: heightmap source required".into());
            }
            (
                NoiseSettings {
                    amplitude: h.detail,
                    ..Default::default()
                },
                h.min_height,
            )
        }
        BaseSettings::Geo(b) => (
            NoiseSettings {
                amplitude: b.detail,
                ..Default::default()
            },
            0.0,
        ),
    };
    let noise = Noise::new(noise_settings, settings.seed, desc.cell_size)?;
    let plan = Plan {
        settings,
        grid,
        desc,
        source,
        area,
        noise,
        offset,
    };
    plan.check_area(&plan.settings, plan.area.as_deref())?;
    Ok(plan)
}
impl Plan {
    /// Replace settings and the area without invalidating height stages or decoding the source
    /// again. `GeneratorSettings::height_inputs` must stay equal, and so must the heights of the
    /// area when they are the base. Reports which results of the plan are outdated.
    pub fn replace_rules(
        &mut self,
        settings: GeneratorSettings,
        area: Option<Arc<GeoArea>>,
    ) -> Result<Invalidated, Error> {
        settings.validate()?;
        settings.validate_rules(&self.desc)?;
        if settings.height_inputs() != self.settings.height_inputs() {
            return Err("replace_rules: height settings differ".into());
        }
        self.check_area(&settings, area.as_deref())?;
        let same_area = match (&self.area, &area) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        // Settings and placement of the roads that are graded.
        let roads = |s: &GeneratorSettings| {
            let geo = s.geo.as_ref().filter(|geo| geo.roads.enabled)?;
            Some((geo.scale, geo.offset, geo.roads.clone()))
        };
        let new = roads(&settings);
        let result = if new != roads(&self.settings) || !same_area && new.is_some() {
            Invalidated::Roads
        } else if !same_area || settings != self.settings {
            Invalidated::Chunks
        } else {
            Invalidated::Nothing
        };
        self.settings = settings;
        self.area = area;
        Ok(result)
    }
    fn check_area(
        &self,
        settings: &GeneratorSettings,
        area: Option<&GeoArea>,
    ) -> Result<(), Error> {
        let (lo, hi) = self.bounds();
        check_area(settings, area, self.desc.cell_size, lo, hi)
    }
    fn bounds(&self) -> ([i64; 2], [i64; 2]) {
        let lo = self.grid.origin.map(|v| i64::from(v) * 256);
        (
            lo,
            [
                lo[0] + i64::from(self.grid.size[0]) * 256,
                lo[1] + i64::from(self.grid.size[1]) * 256,
            ],
        )
    }
    fn base(&self, x: i64, z: i64) -> f32 {
        let (lo, hi) = self.bounds();
        let x = x.clamp(lo[0], hi[0]);
        let z = z.clamp(lo[1], hi[1]);
        let h = match &self.settings.base {
            BaseSettings::Noise(_) => self.noise.height(x, z),
            BaseSettings::Heightmap(h) => {
                h.min_height
                    + self
                        .source
                        .as_ref()
                        .unwrap()
                        .sample(self.grid, x, z)
                        .expect("validated grid")
                        * (h.max_height - h.min_height)
                    + self.noise.height(x, z)
            }
            BaseSettings::Geo(_) => {
                let geo = self.settings.geo.as_ref().expect("validated geo");
                let heights = self.area.as_ref().and_then(|a| a.heights.as_ref());
                let real = |v: i64, axis: usize| {
                    v as f64 * self.desc.cell_size / geo.scale + geo.offset[axis]
                };
                (heights
                    .expect("validated heights")
                    .sample(real(x, 0), real(z, 1))
                    - geo.base_height)
                    * geo.height_scale.unwrap_or(geo.scale)
                    + self.noise.height(x, z)
            }
        };
        (h - self.offset) as f32
    }
    pub fn iterations(&self) -> [usize; 3] {
        if !self.settings.erosion.enabled || self.settings.erosion.strength == 0.0 {
            return [0; 3];
        }
        let k = 1 + (self.settings.erosion.duration * 49.0).round() as usize;
        [k, k, k.div_ceil(8)]
    }
    fn initialize(
        &self,
        lo: [i64; 2],
        hi: [i64; 2],
        step: i64,
        parent: Option<&Field>,
        threads: usize,
        cancel: &AtomicBool,
    ) -> Field {
        let enabled = self.iterations()[0] != 0;
        let mut f = Field::allocate(lo, hi, step, enabled);
        let parent = parent.filter(|p| !p.a.is_empty());
        let width = f.size[0];
        rows(&mut f.h, width, threads, |i| {
            if cancel.load(Ordering::Relaxed) {
                return 0.;
            }
            let gx = lo[0] + (i % width) as i64 * step;
            let gz = lo[1] + (i / width) as i64 * step;
            self.base(gx, gz) + parent.map_or(0.0, |p| p.sample(gx, gz, |j| p.a[j]))
        });
        f
    }
    fn run(
        &self,
        f: &mut Field,
        k: usize,
        threads: usize,
        progress: &mut impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<(), Error> {
        let mut drainage = None;
        for i in 0..k {
            check(cancel)?;
            if f.step > 1 {
                if i % 4 == 0 {
                    // Drop the old graph before allocating the flood queue for its replacement.
                    drop(drainage.take());
                    drainage = Some(drainage::route_checked(f, cancel)?);
                }
                drainage::erode(
                    f,
                    &self.settings.erosion,
                    self.desc.cell_size as f32,
                    drainage.as_ref().unwrap(),
                );
            } else {
                let mut settings = self.settings.erosion.clone();
                settings.strength *= 0.005;
                f.iterate(&settings, self.desc.cell_size as f32, threads);
            }
            progress((i + 1) as f32 / k as f32);
        }
        drop(drainage);
        check(cancel)?;
        if f.h
            .iter()
            .chain(&f.water)
            .chain(&f.sediment)
            .any(|v| !v.is_finite())
        {
            return Err("erosion: non-finite field".into());
        }
        // The local window has no finer successor. Cached global fields need
        // only heights and their spline deltas after the final iteration.
        if f.step > 1 && k > 0 {
            for i in 0..f.h.len() {
                if i.is_multiple_of(65536) {
                    check(cancel)?;
                }
                let (x, z) = f.position(i);
                f.a[i] = f.h[i] - self.base(x, z);
            }
            if f.step == 4 {
                f.smooth_delta();
            }
        }
        f.b = Vec::new();
        Ok(())
    }
    pub fn coarse(
        &self,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Coarse, Error> {
        let draft = self.draft(threads, |p| progress(p * 0.5), cancel)?;
        self.continue_coarse_ref(&draft, threads, |p| progress(0.5 + p * 0.5), cancel)
    }
    /// Compute only step sixteen, with cancellation and per-iteration progress.
    pub fn draft(
        &self,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Draft, Error> {
        check(cancel)?;
        let (lo, hi) = self.bounds();
        let [x, z] = self.grid.size.map(u128::from);
        crate::budget::memory(
            (x * 16 + 1) * (z * 16 + 1) * if self.iterations()[0] == 0 { 4 } else { 72 },
        )?;
        let mut field = self.initialize(lo, hi, 16, None, threads, cancel);
        self.run(
            &mut field,
            self.iterations()[0],
            threads,
            &mut progress,
            cancel,
        )?;
        progress(1.0);
        Ok(Draft { field })
    }
    pub fn continue_coarse(
        &self,
        draft: Draft,
        threads: usize,
        progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Coarse, Error> {
        self.continue_coarse_ref(&draft, threads, progress, cancel)
    }
    /// Borrow this plan's draft and compute step four without repeating step sixteen.
    pub fn continue_coarse_ref(
        &self,
        draft: &Draft,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Coarse, Error> {
        check(cancel)?;
        let (lo, hi) = self.bounds();
        self.settings.estimate(threads)?.check_memory()?;
        let mut field = self.initialize(lo, hi, 4, Some(&draft.field), threads, cancel);

        self.run(
            &mut field,
            self.iterations()[1],
            threads,
            &mut progress,
            cancel,
        )?;
        progress(1.0);
        Ok(Coarse { field })
    }
    /// Exact heights with graded roads: `relief` followed by `grade`.
    pub fn tile(
        &self,
        coarse: &Coarse,
        chunks: Grid,
        threads: usize,
        progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Tile, Error> {
        let relief = self.relief(coarse, chunks, threads, progress, cancel)?;
        self.grade(coarse, &relief, threads, cancel)
    }
    /// `chunks` must be contained in the prepared grid. Internally uses eight-chunk windows.
    pub fn relief(
        &self,
        coarse: &Coarse,
        chunks: Grid,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Relief, Error> {
        self.tile_windows(coarse, chunks, 8, threads, &mut progress, cancel)
    }
    fn tile_windows(
        &self,
        coarse: &Coarse,
        chunks: Grid,
        window: u32,
        threads: usize,
        progress: &mut impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Relief, Error> {
        chunks.validate()?;
        check(cancel)?;
        let (bound_lo, bound_hi) = self.bounds();
        let lo = chunks.origin.map(|v| i64::from(v) * 256);
        let hi = [
            lo[0] + i64::from(chunks.size[0]) * 256,
            lo[1] + i64::from(chunks.size[1]) * 256,
        ];
        if (0..2).any(|a| lo[a] < bound_lo[a] || hi[a] > bound_hi[a]) {
            return Err("tile: outside prepared grid".into());
        }
        let origin = [lo[0] - 1, lo[1] - 1];
        let size = [(hi[0] - lo[0] + 3) as usize, (hi[1] - lo[1] + 3) as usize];
        crate::budget::memory(size[0] as u128 * size[1] as u128 * 12)?;
        let mut result = Relief {
            origin,
            size,
            heights: vec![0.0; size[0] * size[1]],
        };
        let span = i64::from(window) * 256;
        let mut z = lo[1];
        while z < hi[1] {
            let end_z = (z + span).min(hi[1]);
            let mut x = lo[0];
            while x < hi[0] {
                check(cancel)?;
                let end_x = (x + span).min(hi[0]);
                let a = [(x - HALO).max(bound_lo[0]), (z - HALO).max(bound_lo[1])];
                let b = [
                    (end_x + HALO).min(bound_hi[0]),
                    (end_z + HALO).min(bound_hi[1]),
                ];
                let mut f = self.initialize(a, b, 1, Some(&coarse.field), threads, cancel);
                self.run(&mut f, self.iterations()[2], threads, &mut |_| {}, cancel)?;
                for gz in z - 1..=end_z + 1 {
                    for gx in x - 1..=end_x + 1 {
                        let i = f
                            .index(
                                gx.clamp(bound_lo[0], bound_hi[0]),
                                gz.clamp(bound_lo[1], bound_hi[1]),
                            )
                            .unwrap();
                        result.heights
                            [((gz - origin[1]) as usize) * size[0] + (gx - origin[0]) as usize] =
                            f.h[i];
                    }
                }
                x = end_x;
            }
            z = end_z;
            progress((z - lo[1]) as f32 / (hi[1] - lo[1]) as f32);
        }
        Ok(result)
    }
}
impl Coarse {
    pub fn size(&self) -> [usize; 2] {
        self.field.size
    }
    /// Drainage area in vertices, recomputed from the completed step-four heights.
    pub fn drainage_area(&self) -> Vec<f32> {
        drainage::route(&self.field).area
    }
    /// Step-four heights relative to `Plan::height_offset`.
    pub fn heights(&self) -> &[f32] {
        &self.field.h
    }
}
impl Plan {
    pub fn height_offset(&self) -> f64 {
        self.offset
    }
}
fn check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        Err("generation cancelled".into())
    } else {
        Ok(())
    }
}

struct Field {
    origin: [i64; 2],
    size: [usize; 2],
    step: i64,
    h: Vec<f32>,
    water: Vec<f32>,
    sediment: Vec<f32>,
    flow: [Vec<f32>; 4],
    a: Vec<f32>,
    b: Vec<f32>,
}
impl Field {
    #[cfg(test)]
    fn new(lo: [i64; 2], hi: [i64; 2], step: i64) -> Self {
        Self::allocate(lo, hi, step, true)
    }

    fn allocate(lo: [i64; 2], hi: [i64; 2], step: i64, enabled: bool) -> Self {
        let size = [
            ((hi[0] - lo[0]) / step + 1) as usize,
            ((hi[1] - lo[1]) / step + 1) as usize,
        ];
        let n = size[0] * size[1];
        let local = if enabled && step == 1 { n } else { 0 };
        let scratch = if enabled { n } else { 0 };
        Self {
            origin: lo,
            size,
            step,
            h: vec![0.0; n],
            water: vec![0.0; local],
            sediment: vec![0.0; local],
            flow: std::array::from_fn(|_| vec![0.0; local]),
            a: vec![0.0; scratch],
            b: vec![0.0; scratch],
        }
    }
    fn position(&self, i: usize) -> (i64, i64) {
        (
            self.origin[0] + (i % self.size[0]) as i64 * self.step,
            self.origin[1] + (i / self.size[0]) as i64 * self.step,
        )
    }
    fn index(&self, x: i64, z: i64) -> Option<usize> {
        let x = (x - self.origin[0]) / self.step;
        let z = (z - self.origin[1]) / self.step;
        if x < 0 || z < 0 || x >= self.size[0] as i64 || z >= self.size[1] as i64 {
            None
        } else {
            Some(z as usize * self.size[0] + x as usize)
        }
    }
    fn neighbor(&self, i: usize, d: usize) -> Option<usize> {
        let w = self.size[0];
        match d {
            0 => (!i.is_multiple_of(w)).then(|| i - 1),
            1 => (i % w + 1 < w).then(|| i + 1),
            2 => (i >= w).then(|| i - w),
            _ => (i + w < self.h.len()).then(|| i + w),
        }
    }
    fn sample(&self, x: i64, z: i64, value: impl Fn(usize) -> f32) -> f32 {
        let ix = (x - self.origin[0]).div_euclid(self.step);
        let iz = (z - self.origin[1]).div_euclid(self.step);
        let tx = (x - self.origin[0]).rem_euclid(self.step) as f32 / self.step as f32;
        let tz = (z - self.origin[1]).rem_euclid(self.step) as f32 / self.step as f32;
        self.spline([ix, iz], [tx, tz], value)
    }
    /// Smooth height between vertices.
    fn sample_at(&self, x: f64, z: f64) -> f32 {
        let x = (x - self.origin[0] as f64) / self.step as f64;
        let z = (z - self.origin[1] as f64) / self.step as f64;
        self.spline(
            [x.floor() as i64, z.floor() as i64],
            [(x - x.floor()) as f32, (z - z.floor()) as f32],
            |i| self.h[i],
        )
    }
    fn spline(&self, [ix, iz]: [i64; 2], [tx, tz]: [f32; 2], value: impl Fn(usize) -> f32) -> f32 {
        let mut rows = [0.0; 4];
        for (r, row) in rows.iter_mut().enumerate() {
            let mut v = [0.0; 4];
            for (c, out) in v.iter_mut().enumerate() {
                *out = self.extended(ix + c as i64 - 1, iz + r as i64 - 1, &value);
            }
            *row = cubic(v, tx);
        }
        cubic(rows, tz)
    }
    // Linear edge continuation keeps affine deltas unchanged at level boundaries.
    fn extended(&self, x: i64, z: i64, value: &impl Fn(usize) -> f32) -> f32 {
        let w = self.size[0];
        let h = self.size[1];
        let row = |z: usize| {
            if x < 0 {
                2.0 * value(z * w) - value(z * w + 1)
            } else if x >= w as i64 {
                2.0 * value(z * w + w - 1) - value(z * w + w - 2)
            } else {
                value(z * w + x as usize)
            }
        };
        if z < 0 {
            2.0 * row(0) - row(1)
        } else if z >= h as i64 {
            2.0 * row(h - 1) - row(h - 2)
        } else {
            row(z as usize)
        }
    }
    fn smooth_delta(&mut self) {
        for i in 0..self.a.len() {
            let x = i % self.size[0];
            let z = i / self.size[0];
            let mut sum = 0.0;
            for dz in -1i64..=1 {
                for dx in -1i64..=1 {
                    let weight = if dx == 0 { 4.0 } else { 1.0 } * if dz == 0 { 4.0 } else { 1.0 };
                    sum += self.extended(x as i64 + dx, z as i64 + dz, &|i| self.a[i]) * weight;
                }
            }
            self.b[i] = sum / 36.0;
        }
        std::mem::swap(&mut self.a, &mut self.b);
    }
    fn iterate(&mut self, s: &ErosionSettings, cell: f32, threads: usize) {
        let rain = s.rain as f32 * 0.04;
        let distance = cell * self.step as f32;
        // Pipes: accumulated radius 1. Scale all four outflows by available water.
        for d in 0..4 {
            let mut out = std::mem::take(&mut self.flow[d]);
            rows(&mut out, self.size[0], threads, |i| {
                let water = self.water[i] + rain;
                let surface = self.h[i] + water;
                let mut raw = [0.0; 4];
                for (j, r) in raw.iter_mut().enumerate() {
                    let other = self
                        .neighbor(i, j)
                        .map_or(self.h[i], |n| self.h[n] + self.water[n] + rain);
                    *r = (surface - other).max(0.0) * 0.2;
                }
                raw[d] * (water / (raw.iter().sum::<f32>() + 0.000001)).min(1.0)
            });
            self.flow[d] = out;
        }
        // Water and speed, then erosion/deposition: accumulated radius 2.
        let mut a = std::mem::take(&mut self.a);
        let mut b = std::mem::take(&mut self.b);
        rows(&mut a, self.size[0], threads, |i| {
            let out = self.flow.iter().map(|f| f[i]).sum::<f32>();
            let incoming = (0..4)
                .map(|d| self.neighbor(i, d).map_or(0.0, |n| self.flow[d ^ 1][n]))
                .sum::<f32>();
            ((self.water[i] + rain - out + incoming) * 0.98).max(0.0)
        });
        rows(&mut b, self.size[0], threads, |i| {
            let mut speed = 0.0;
            let mut slope = 0.0_f32;
            for d in 0..4 {
                speed += self.flow[d][i] + self.neighbor(i, d).map_or(0.0, |n| self.flow[d ^ 1][n]);
                slope = slope.max(
                    self.neighbor(i, d)
                        .map_or(0.0, |n| (self.h[i] - self.h[n]).abs() / distance),
                );
            }
            let capacity = speed * slope * 2.0;
            (capacity - self.sediment[i]) * 0.15 * s.strength as f32
        });
        std::mem::swap(&mut self.water, &mut a);
        rows(&mut a, self.size[0], threads, |i| self.sediment[i] + b[i]);
        std::mem::swap(&mut self.sediment, &mut a);
        rows(&mut a, self.size[0], threads, |i| self.h[i] - b[i]);
        std::mem::swap(&mut self.h, &mut a);
        // Conservative nearest-neighbor sediment transport: accumulated radius 3.
        rows(&mut b, self.size[0], threads, |i| {
            let sum = self.flow.iter().map(|f| f[i]).sum::<f32>();
            let mut v = self.sediment[i] * (1.0 - sum / (1.0 + sum));
            for d in 0..4 {
                if let Some(n) = self.neighbor(i, d) {
                    let sum = self.flow.iter().map(|f| f[n]).sum::<f32>();
                    v += self.sediment[n] * self.flow[d ^ 1][n] / (1.0 + sum);
                }
            }
            v
        });
        std::mem::swap(&mut self.sediment, &mut b);
        // Symmetric thermal exchange: accumulated radius 3 for height, 4 overall.
        // Real edges continue height; artificial edges are outside the dependency cone.
        let talus = tan_degrees(s.talus_angle as f32) * distance;
        rows(&mut a, self.size[0], threads, |i| {
            let mut change = 0.0;
            for d in 0..4 {
                if let Some(n) = self.neighbor(i, d) {
                    let diff = self.h[n] - self.h[i];
                    let amount = (diff.abs() - talus).max(0.0)
                        * 0.125
                        * s.thermal as f32
                        * s.strength as f32;
                    change += if diff > 0.0 { amount } else { -amount };
                }
            }
            self.h[i] + change
        });
        std::mem::swap(&mut self.h, &mut a);
        self.a = a;
        self.b = b;
    }
}
fn rows(out: &mut [f32], width: usize, threads: usize, f: impl Fn(usize) -> f32 + Sync) {
    let count = out.len() / width;
    let stripe = count.div_ceil(threads.clamp(1, 64).min(count)) * width;
    std::thread::scope(|scope| {
        for (part, chunk) in out.chunks_mut(stripe).enumerate() {
            let f = &f;
            scope.spawn(move || {
                for (j, v) in chunk.iter_mut().enumerate() {
                    *v = f(part * stripe + j);
                }
            });
        }
    });
}
fn cubic(v: [f32; 4], t: f32) -> f32 {
    // Cubic B-spline: nonnegative weights suppress unresolved one-cell incisions.
    let u = 1.0 - t;
    (u * u * u * v[0]
        + (4.0 - 6.0 * t * t + 3.0 * t * t * t) * v[1]
        + (1.0 + 3.0 * t + 3.0 * t * t - 3.0 * t * t * t) * v[2]
        + t * t * t * v[3])
        / 6.0
}
// Lambert's continued fraction for tan(x), evaluated through x^2/19.
// On 5..85 degrees its relative error is below 2e-6 (see test).
fn tan_degrees(degrees: f32) -> f32 {
    let x = degrees * (std::f32::consts::PI / 180.0);
    let xx = x * x;
    let mut d = 19.0;
    for n in (1..9).rev() {
        d = (2 * n + 1) as f32 - xx / d;
    }
    x / (1.0 - xx / d)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(lo: [i64; 2], hi: [i64; 2]) -> Field {
        let mut f = Field::new(lo, hi, 1);
        for i in 0..f.h.len() {
            let (x, z) = f.position(i);
            f.h[i] = ((x * 17 + z * 31).rem_euclid(97)) as f32 * 0.2;
        }
        f
    }
    fn bits(f: &Field) -> Vec<u32> {
        f.h.iter()
            .chain(&f.water)
            .chain(&f.sediment)
            .flat_map(|x| [x.to_bits()])
            .collect()
    }
    #[test]
    fn spline_preserves_affine_fields_and_smooths_diagonal_channel() {
        let mut f = Field::new([0, 0], [64, 64], 4);
        for i in 0..f.a.len() {
            let (x, z) = f.position(i);
            f.a[i] = 7.0 + x as f32 * 0.25 - z as f32 * 0.5;
        }
        f.smooth_delta();
        for z in 0..=64 {
            for x in 0..=64 {
                let sample = f.sample(x, z, |i| f.a[i]);
                assert!((sample - (7.0 + x as f32 * 0.25 - z as f32 * 0.5)).abs() < 0.00001);
            }
        }
        let channel = |i: usize| {
            let (x, z) = (i % 17, i / 17);
            if x == z { -1.0 } else { 0.0 }
        };
        for i in 0..f.a.len() {
            let value = channel(i);
            f.a[i] = value;
        }
        f.smooth_delta();
        let samples: Vec<_> = (16..=20).map(|x| f.sample(x, x, |i| f.a[i])).collect();
        // Catmull-Rom oscillates from -1 to -0.641 at mid-cell (36% beads).
        let min = samples.iter().copied().fold(f32::INFINITY, f32::min);
        let max = samples.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!((max - min) / min.abs() < 0.05);
    }
    #[test]
    fn draft_resume_and_cancellation() {
        let p = prepare(
            GeneratorSettings {
                grid: Some(Grid {
                    origin: [-1, 0],
                    size: [1, 1],
                }),
                ..Default::default()
            },
            TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                0,
                "ground",
                "ground.png",
            )]),
            None,
            None,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let mut progress = Vec::new();
        let draft = p.draft(2, |v| progress.push(v), &cancel).unwrap();
        assert_eq!(draft.size(), [17, 17]);
        assert_eq!(draft.step(), 16);
        assert_eq!(draft.heights().len(), 289);
        assert_eq!(progress.last(), Some(&1.0));
        assert!(progress.windows(2).all(|p| p[0] <= p[1]));
        let resumed = p.continue_coarse_ref(&draft, 2, |_| {}, &cancel).unwrap();
        let direct = p.coarse(1, |_| {}, &cancel).unwrap();
        assert_eq!(
            resumed
                .heights()
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            direct
                .heights()
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
        assert!(p.draft(1, |_| {}, &AtomicBool::new(true)).is_err());
        assert!(
            p.draft(1, |_| cancel.store(true, Ordering::Relaxed), &cancel)
                .is_err()
        );
    }
    #[test]
    fn threads_and_locality() {
        let s = ErosionSettings::default();
        let mut a = fixture([0, 0], [48, 48]);
        let mut b = fixture([0, 0], [48, 48]);
        for _ in 0..4 {
            a.iterate(&s, 1.0, 1);
            b.iterate(&s, 1.0, 4);
        }
        assert_eq!(bits(&a), bits(&b));
        let mut a = fixture([0, 0], [48, 48]);
        let mut b = fixture([0, 0], [48, 48]);
        b.h[24 * 49 + 24] += 10.0;
        for _ in 0..3 {
            a.iterate(&s, 1.0, 1);
            b.iterate(&s, 1.0, 1);
        }
        for i in 0..a.h.len() {
            let (x, z) = a.position(i);
            if (x - 24).abs().max((z - 24).abs()) > 12 {
                assert_eq!(a.h[i].to_bits(), b.h[i].to_bits());
                assert_eq!(a.sediment[i].to_bits(), b.sediment[i].to_bits());
            }
        }
    }
    #[test]
    fn maximum_iterations_windows_and_edges() {
        let s = ErosionSettings::default();
        let mut whole = fixture([0, 0], [768, 8]);
        for _ in 0..50 {
            whole.iterate(&s, 1.0, 1);
        }
        for (lo, hi, inner_lo, inner_hi) in
            [(0, 512, 0, 256), (0, 640, 200, 384), (128, 768, 384, 768)]
        {
            let mut window = fixture([lo, 0], [hi, 8]);
            for _ in 0..50 {
                window.iterate(&s, 1.0, 2);
            }
            for z in 0..=8 {
                for x in inner_lo..=inner_hi {
                    let a = whole.index(x, z).unwrap();
                    let b = window.index(x, z).unwrap();
                    assert_eq!(whole.h[a].to_bits(), window.h[b].to_bits(), "{x},{z}");
                    assert_eq!(whole.sediment[a].to_bits(), window.sediment[b].to_bits());
                }
            }
        }
    }
    #[test]
    fn flat_and_material_balance() {
        let s = ErosionSettings::default();
        let mut flat = Field::new([0, 0], [16, 16], 1);
        flat.h.fill(42.0);
        for _ in 0..10 {
            flat.iterate(&s, 1.0, 2);
        }
        assert!(flat.h.iter().all(|h| *h == 42.0));
        let mut s = s;
        s.strength = 0.0;
        let mut f = fixture([0, 0], [16, 16]);
        f.sediment.fill(1.0);
        let before =
            f.h.iter()
                .chain(&f.sediment)
                .map(|v| f64::from(*v))
                .sum::<f64>();
        let mut lost = 0.0_f64;
        for _ in 0..10 {
            let previous = f.sediment.clone();
            f.iterate(&s, 1.0, 1);
            for (i, sediment) in previous.iter().copied().enumerate() {
                let total = f.flow.iter().map(|v| v[i]).sum::<f32>();
                for d in 0..4 {
                    if f.neighbor(i, d).is_none() {
                        lost += f64::from(sediment * f.flow[d][i] / (1.0 + total));
                    }
                }
            }
        }
        let after =
            f.h.iter()
                .chain(&f.sediment)
                .map(|v| f64::from(*v))
                .sum::<f64>();
        assert!(lost > 0.0);
        assert!((after + lost - before).abs() < 0.001);
    }

    #[test]
    fn public_tiles_match_whole_at_maximum_duration() {
        let grid = Grid {
            origin: [-1, -1],
            size: [2, 2],
        };
        let mut settings = GeneratorSettings {
            grid: Some(grid),
            ..Default::default()
        };
        settings.erosion.duration = 1.0;
        let desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "ground",
            "ground.png",
        )]);
        let p = prepare(settings, desc, None, None).unwrap();
        let cancel = AtomicBool::new(false);
        let coarse = p.coarse(2, |_| {}, &cancel).unwrap();
        let single = p.coarse(1, |_| {}, &cancel).unwrap();
        assert_eq!(coarse.heights(), single.heights());
        let whole = p
            .tile_windows(&coarse, grid, 8, 1, &mut |_| {}, &cancel)
            .unwrap();
        let split = p
            .tile_windows(&coarse, grid, 1, 3, &mut |_| {}, &cancel)
            .unwrap();
        assert_eq!(whole.heights, split.heights);
        for origin in [[-1, -1], [0, -1], [-1, 0], [0, 0]] {
            let tile = p
                .relief(
                    &coarse,
                    Grid {
                        origin,
                        size: [1, 1],
                    },
                    2,
                    |_| {},
                    &cancel,
                )
                .unwrap();
            for z in 0..tile.size[1] {
                for x in 0..tile.size[0] {
                    let wx = (tile.origin[0] - whole.origin[0]) as usize + x;
                    let wz = (tile.origin[1] - whole.origin[1]) as usize + z;
                    assert_eq!(
                        tile.heights[z * tile.size[0] + x],
                        whole.heights[wz * whole.size[0] + wx]
                    );
                }
            }
        }
    }
    #[test]
    fn talus_rational_error() {
        for i in 50..=850 {
            let d = i as f32 / 10.0;
            let exact = d.to_radians().tan();
            assert!((tan_degrees(d) / exact - 1.0).abs() < 0.000002);
        }
    }
    #[test]
    fn parameters_and_cancel() {
        let baseline = ErosionSettings::default();
        let evaluate = |s: &ErosionSettings| {
            let mut f = fixture([0, 0], [16, 16]);
            for _ in 0..8 {
                f.iterate(s, 0.25, 1);
            }
            bits(&f)
        };
        let expected = evaluate(&baseline);
        for field in 0..4 {
            let mut s = baseline.clone();
            match field {
                0 => s.rain = 0.1,
                1 => s.strength = 0.1,
                2 => s.thermal = 0.9,
                _ => s.talus_angle = 80.0,
            }
            assert_ne!(evaluate(&s), expected);
        }
        let mut settings = GeneratorSettings {
            grid: Some(Grid {
                origin: [-1, 0],
                size: [1, 1],
            }),
            ..Default::default()
        };
        let p = prepare(
            settings.clone(),
            TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                0,
                "ground",
                "ground.png",
            )]),
            None,
            None,
        )
        .unwrap();
        assert_eq!(p.iterations(), [26, 26, 4]);
        assert!(p.coarse(1, |_| {}, &AtomicBool::new(true)).is_err());
        settings.erosion.duration = 1.0;
        assert_eq!(
            prepare(
                settings.clone(),
                TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                    0,
                    "ground",
                    "ground.png"
                )]),
                None,
                None
            )
            .unwrap()
            .iterations(),
            [50, 50, 7]
        );
        settings.erosion.enabled = false;
        assert_eq!(
            prepare(
                settings,
                TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                    0,
                    "ground",
                    "ground.png"
                )]),
                None,
                None
            )
            .unwrap()
            .iterations(),
            [0; 3]
        );
        assert!(quantize_height(f64::NAN, 0.01).is_err());
    }
}

#[path = "generate.rs"]
mod generate;
#[path = "roads.rs"]
mod roads;
pub use generate::{Generated, Progress};
