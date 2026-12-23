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
        let wx = gradient(self.seed ^ 0x8a71b39d, x + 17.31, z + 29.73);
        let wz = gradient(self.seed ^ 0x37c9e251, x + 43.19, z + 11.47);
        x += wx * s.warp;
        z += wz * s.warp;
        let mut sum = 0.0;
        let mut total = 0.0;
        let mut weight = 1.0;
        let mut frequency = self.cell_size / s.feature_size;
        for i in 0..s.octaves {
            let seed = self.seed.wrapping_add(u32::from(i));
            let ox = (hash(seed, 71, 19) & 65535) as f64 / 1024.0;
            let oz = (hash(seed, 23, 97) & 65535) as f64 / 1024.0;
            let n = gradient(seed, x + ox, z + oz);
            // Round the ridge over at least six full-resolution vertices per octave.
            let epsilon = 6.0 * frequency * (1.0 + s.warp);
            let ridge = 1.0 - 2.0 * ((n * n + epsilon * epsilon).sqrt() - epsilon);
            sum += (n + (ridge - n) * s.ridges) * weight;
            total += weight;
            weight *= s.roughness;
            frequency *= 2.0;
            x *= 2.0;
            z *= 2.0;
        }
        let n = sum / total;
        let level = n * 4.0;
        let step = level.floor();
        let t = ((level - step - 0.25) * 2.0).clamp(0.0, 1.0);
        let plateau = (step + t * t * (3.0 - 2.0 * t)) / 4.0;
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
// Equally spaced unit directions (22.5 degrees); no runtime trigonometry.
const DIRECTIONS: [(f64, f64); 16] = [
    (1.0, 0.0),
    (0.9238795325112867, 0.3826834323650898),
    (
        std::f64::consts::FRAC_1_SQRT_2,
        std::f64::consts::FRAC_1_SQRT_2,
    ),
    (0.3826834323650898, 0.9238795325112867),
    (0.0, 1.0),
    (-0.3826834323650898, 0.9238795325112867),
    (
        -std::f64::consts::FRAC_1_SQRT_2,
        std::f64::consts::FRAC_1_SQRT_2,
    ),
    (-0.9238795325112867, 0.3826834323650898),
    (-1.0, 0.0),
    (-0.9238795325112867, -0.3826834323650898),
    (
        -std::f64::consts::FRAC_1_SQRT_2,
        -std::f64::consts::FRAC_1_SQRT_2,
    ),
    (-0.3826834323650898, -0.9238795325112867),
    (0.0, -1.0),
    (0.3826834323650898, -0.9238795325112867),
    (
        std::f64::consts::FRAC_1_SQRT_2,
        -std::f64::consts::FRAC_1_SQRT_2,
    ),
    (0.9238795325112867, -0.3826834323650898),
];

fn gradient(seed: u32, x: f64, z: f64) -> f64 {
    let ix = x.floor() as i64;
    let iz = z.floor() as i64;
    let x = x - ix as f64;
    let z = z - iz as f64;
    let dot = |dx: i64, dz: i64| {
        let h = hash(seed, ix + dx, iz + dz);
        let (a, b) = DIRECTIONS[(h & 15) as usize];
        a * (x - dx as f64) + b * (z - dz as f64)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    #[test]
    fn rounded_ridges_have_bounded_curvature() {
        let n = Noise::new(
            NoiseSettings {
                ridges: 1.0,
                warp: 0.0,
                octaves: 1,
                amplitude: 1.0,
                feature_size: 800.0,
                ..Default::default()
            },
            42,
            1.0,
        )
        .unwrap();
        let mut hash = 0u64;
        for z in (-800..800).step_by(31) {
            for x in -800..800 {
                let h = n.height(x, z);
                assert!((n.height(x - 1, z) - 2.0 * h + n.height(x + 1, z)).abs() < 0.0005);
                hash = hash.wrapping_mul(31).wrapping_add(h.to_bits());
            }
        }
        assert_eq!(hash, 5674111263076159193);
    }
    #[test]
    fn feature_grid_is_not_constant() {
        let settings = NoiseSettings {
            warp: 0.0,
            ..Default::default()
        };
        let n = Noise::new(settings, 42, 1.0).unwrap();
        let values: Vec<_> = (-4..=4).map(|x| n.height(x * 800, 0).to_bits()).collect();
        assert!(values.iter().any(|v| *v != values[0]));
    }

    #[test]
    fn noise_shared_vertices_and_seed() {
        let n = Noise::new(NoiseSettings::default(), 42, 1.0).unwrap();
        let other = Noise::new(NoiseSettings::default(), 43, 1.0).unwrap();
        assert_ne!(n.height(-15, 70), other.height(-15, 70));
        let mut hash = 0u64;
        for x in -2i64..=2 {
            for z in -2i64..=2 {
                for edge in 0..=256 {
                    assert_eq!(
                        n.height(x * 256 + 256, z * 256 + edge),
                        n.height((x + 1) * 256, z * 256 + edge)
                    );
                    assert_eq!(
                        n.height(x * 256 + edge, z * 256 + 256),
                        n.height(x * 256 + edge, (z + 1) * 256)
                    );
                }
                hash = hash
                    .wrapping_mul(31)
                    .wrapping_add(n.height(x * 137, z * 191).to_bits());
            }
        }
        assert_eq!(hash, 12081779205760813051);
    }
}
