//! Global drainage erosion and bounded local detail erosion.
#[path = "drainage.rs"]
mod drainage;
use crate::{
    BaseSettings, ErosionSettings, Error, GeneratorSettings, Grid, Heightmap, Noise, NoiseSettings,
};
use engine_terrain::{TerrainDesc, quantize_height};
use std::sync::atomic::{AtomicBool, Ordering};

pub const ITERATION_RADIUS: usize = 4;
const HALO: i64 = 256;

/// Immutable generation inputs. A heightmap source is required only for heightmap bases.
pub struct Plan {
    settings: GeneratorSettings,
    grid: Grid,
    desc: TerrainDesc,
    source: Option<Heightmap>,
    noise: Noise,
    offset: f64,
}
/// Completed step-four field, also usable as a draft preview.
pub struct Coarse {
    field: Field,
}
/// Row-major quantized vertices, including one vertex around the chunk rectangle.
pub struct Tile {
    pub origin: [i64; 2],
    pub size: [usize; 2],
    pub heights: Vec<i64>,
}

pub fn prepare(
    settings: GeneratorSettings,
    desc: TerrainDesc,
    source: Option<Heightmap>,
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
    };
    let noise = Noise::new(noise_settings, settings.seed, desc.cell_size)?;
    Ok(Plan {
        settings,
        grid,
        desc,
        source,
        noise,
        offset,
    })
}
impl Plan {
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
    fn initialize(&self, lo: [i64; 2], hi: [i64; 2], step: i64, parent: Option<&Field>) -> Field {
        let start = std::time::Instant::now();
        let mut f = Field::new(lo, hi, step);
        let width = f.size[0];
        rows(
            &mut f.h,
            width,
            std::thread::available_parallelism().map_or(1, |n| n.get()),
            |i| {
                let gx = lo[0] + (i % width) as i64 * step;
                let gz = lo[1] + (i / width) as i64 * step;
                self.base(gx, gz) + parent.map_or(0.0, |p| p.sample(gx, gz, |j| p.a[j]))
            },
        );
        if std::env::var_os("RVE_EROSION_PROFILE").is_some() {
            eprintln!("initialize step={step} total={:?}", start.elapsed());
        }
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
                    drainage = Some(drainage::route(f));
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
        check(cancel)?;
        if f.h
            .iter()
            .chain(&f.water)
            .chain(&f.sediment)
            .any(|v| !v.is_finite())
        {
            return Err("erosion: non-finite field".into());
        }
        for i in 0..f.h.len() {
            let (x, z) = f.position(i);
            f.a[i] = f.h[i] - self.base(x, z);
        }
        Ok(())
    }
    pub fn coarse(
        &self,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Coarse, Error> {
        check(cancel)?;
        let (lo, hi) = self.bounds();
        let k = self.iterations();
        let mut a = self.initialize(lo, hi, 16, None);
        self.run(&mut a, k[0], threads, &mut |p| progress(p * 0.5), cancel)?;
        let mut b = self.initialize(lo, hi, 4, Some(&a));
        drop(a);
        self.run(
            &mut b,
            k[1],
            threads,
            &mut |p| progress(0.5 + p * 0.5),
            cancel,
        )?;
        progress(1.0);
        Ok(Coarse { field: b })
    }
    /// `chunks` must be contained in the prepared grid. Internally uses eight-chunk windows.
    pub fn tile(
        &self,
        coarse: &Coarse,
        chunks: Grid,
        threads: usize,
        mut progress: impl FnMut(f32),
        cancel: &AtomicBool,
    ) -> Result<Tile, Error> {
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
    ) -> Result<Tile, Error> {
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
        let mut result = Tile {
            origin,
            size,
            heights: vec![0; size[0] * size[1]],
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
                let mut f = self.initialize(a, b, 1, Some(&coarse.field));
                self.run(&mut f, self.iterations()[2], threads, &mut |_| {}, cancel)?;
                for gz in z - 1..=end_z + 1 {
                    for gx in x - 1..=end_x + 1 {
                        let i = f
                            .index(
                                gx.clamp(bound_lo[0], bound_hi[0]),
                                gz.clamp(bound_lo[1], bound_hi[1]),
                            )
                            .unwrap();
                        let q =
                            quantize_height(f64::from(f.h[i]) + self.offset, self.desc.height_step)
                                .map_err(|e| e.to_string())?;
                        result.heights
                            [((gz - origin[1]) as usize) * size[0] + (gx - origin[0]) as usize] = q;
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
    fn new(lo: [i64; 2], hi: [i64; 2], step: i64) -> Self {
        let size = [
            ((hi[0] - lo[0]) / step + 1) as usize,
            ((hi[1] - lo[1]) / step + 1) as usize,
        ];
        let n = size[0] * size[1];
        Self {
            origin: lo,
            size,
            step,
            h: vec![0.0; n],
            water: vec![0.0; n],
            sediment: vec![0.0; n],
            flow: std::array::from_fn(|_| vec![0.0; n]),
            a: vec![0.0; n],
            b: vec![0.0; n],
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
        let mut rows = [0.0; 4];
        for (r, row) in rows.iter_mut().enumerate() {
            let mut v = [0.0; 4];
            for (c, out) in v.iter_mut().enumerate() {
                let x = (ix + c as i64 - 1).clamp(0, self.size[0] as i64 - 1) as usize;
                let z = (iz + r as i64 - 1).clamp(0, self.size[1] as i64 - 1) as usize;
                *out = value(z * self.size[0] + x);
            }
            *row = cubic(v, tx);
        }
        cubic(rows, tz)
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
    let stripe = count.div_ceil(threads.max(1).min(count)) * width;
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
    v[1] + 0.5
        * t
        * (v[2] - v[0]
            + t * (2.0 * v[0] - 5.0 * v[1] + 4.0 * v[2] - v[3]
                + t * (3.0 * (v[1] - v[2]) + v[3] - v[0])))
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
        let p = prepare(settings, desc, None).unwrap();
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
                .tile(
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
                None
            )
            .unwrap()
            .iterations(),
            [0; 3]
        );
        assert!(quantize_height(f64::NAN, 0.01).is_err());
    }
}
