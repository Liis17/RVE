use crate::{Error, NoiseSettings, range};
/// Validated base noise, sampled at any global vertex index (including coarse levels).
pub struct Noise {
    settings: NoiseSettings,
    seed: u32,
    cell_size: f64,
}
impl Noise {
    pub fn new(settings: NoiseSettings, seed: u32, cell_size: f64) -> Result<Self, Error> {
        let all = crate::GeneratorSettings {
            base: crate::BaseSettings::Noise(settings.clone()),
            ..Default::default()
        };
        all.validate()?;
        range("cell_size", cell_size, 0.25, 4.0)?;
        Ok(Self {
            settings,
            seed,
            cell_size,
        })
    }
    pub fn height(&self, x: i64, z: i64) -> f64 {
        let s = &self.settings;
        let mut x = x as f64 * self.cell_size / s.feature_size;
        let mut z = z as f64 * self.cell_size / s.feature_size;
        x += gradient(self.seed.wrapping_add(1), x, z) * s.warp;
        z += gradient(self.seed.wrapping_add(2), x, z) * s.warp;
        let mut sum = 0.0;
        let mut total = 0.0;
        let mut weight = 1.0;
        for i in 0..s.octaves {
            let n = gradient(self.seed.wrapping_add(u32::from(i)), x, z);
            let ridge = 1.0 - 2.0 * n.abs();
            sum += (n + (ridge - n) * s.ridges) * weight;
            total += weight;
            weight *= s.roughness;
            x *= 2.0;
            z *= 2.0;
        }
        let n = sum / total;
        let plateau = n * n * (if n < 0.0 { -1.0 } else { 1.0 });
        s.base_height + s.amplitude * (n + (plateau - n) * s.plateaus)
    }
}
fn hash(seed: u32, x: i64, z: i64) -> u64 {
    let mut h = (x as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (z as u64).wrapping_mul(0xbf58476d1ce4e5b9)
        ^ u64::from(seed);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
    h ^ (h >> 31)
}
fn gradient(seed: u32, x: f64, z: f64) -> f64 {
    let ix = x.floor() as i64;
    let iz = z.floor() as i64;
    let x = x - ix as f64;
    let z = z - iz as f64;
    let dot = |dx: i64, dz: i64| {
        let h = hash(seed, ix + dx, iz + dz);
        let a = if h & 1 == 0 { 1.0 } else { -1.0 };
        let b = if h & 2 == 0 { 1.0 } else { -1.0 };
        (a * (x - dx as f64) + b * (z - dz as f64)) / 2.0_f64.sqrt()
    };
    let fade = |t: f64| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let u = fade(x);
    let v = fade(z);
    let a = dot(0, 0);
    let b = dot(1, 0);
    let c = dot(0, 1);
    let d = dot(1, 1);
    let low = a + (b - a) * u;
    let high = c + (d - c) * u;
    low + (high - low) * v
}
