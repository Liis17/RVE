//! Deterministic priority flood and implicit stream-power integration.
use super::{ErosionSettings, Field, tan_degrees};
use std::{cmp::Reverse, collections::BinaryHeap};

pub(super) struct Drainage {
    receiver: Vec<usize>,
    order: Vec<usize>,
    pub area: Vec<f32>,
    filled: Vec<f32>,
}
fn neighbors(i: usize, size: [usize; 2], mut visit: impl FnMut(usize, f32)) {
    let w = size[0];
    let x = i % w;
    let z = i / w;
    for dz in -1_isize..=1 {
        for dx in -1_isize..=1 {
            if dx == 0 && dz == 0 {
                continue;
            }
            let nx = x as isize + dx;
            let nz = z as isize + dz;
            if nx >= 0 && nz >= 0 && nx < w as isize && nz < size[1] as isize {
                visit(
                    nz as usize * w + nx as usize,
                    if dx != 0 && dz != 0 {
                        2.0_f32.sqrt()
                    } else {
                        1.0
                    },
                );
            }
        }
    }
}
fn key(h: f32) -> u32 {
    let b = h.to_bits();
    if b >> 31 != 0 { !b } else { b ^ 0x80000000 }
}
fn hash(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x.wrapping_mul(0x94d049bb133111eb) ^ (x >> 31)
}
pub(super) fn route(f: &Field) -> Drainage {
    let start = std::time::Instant::now();
    let n = f.h.len();
    let w = f.size[0];
    let mut d = Drainage {
        receiver: (0..n).collect(),
        order: Vec::with_capacity(n),
        area: vec![1.0; n],
        filled: f.h.clone(),
    };
    let mut seen = vec![false; n];
    let mut rank = vec![0; n];
    let mut heap = BinaryHeap::new();
    for (i, seen) in seen.iter_mut().enumerate() {
        if i < w || i + w >= n || i % w == 0 || i % w + 1 == w {
            *seen = true;
            heap.push(Reverse((key(f.h[i]), key(f.h[i]), i)));
        }
    }
    let flood = std::time::Instant::now();
    while let Some(Reverse((_, _, i))) = heap.pop() {
        rank[i] = d.order.len();
        d.order.push(i);
        neighbors(i, f.size, |j, _| {
            if !seen[j] {
                seen[j] = true;
                d.receiver[j] = i;
                d.filled[j] = f.h[j].max(d.filled[i]);
                heap.push(Reverse((key(d.filled[j]), key(f.h[j]), j)));
            }
        });
    }
    let heap_time = flood.elapsed();
    for &i in &d.order {
        if d.receiver[i] == i {
            continue;
        }
        let (gx, gz) = f.position(i);
        let seed = hash(gx as u64 ^ (gz as u64).rotate_left(32));
        let mut best = 0.0;
        neighbors(i, f.size, |j, distance| {
            if rank[j] < rank[i] {
                let jitter = 0.65 + (hash(seed ^ j as u64) & 65535) as f32 / 65535.0 * 0.7;
                let slope = (d.filled[i] - d.filled[j]) / distance * jitter;
                if slope > best {
                    best = slope;
                    d.receiver[i] = j;
                }
            }
        });
    }
    for &i in d.order.iter().rev() {
        let j = d.receiver[i];
        if i != j {
            d.area[j] += d.area[i];
        }
    }
    if std::env::var_os("RVE_EROSION_PROFILE").is_some() {
        eprintln!(
            "route step={} heap={:?} total={:?}",
            f.step,
            heap_time,
            start.elapsed()
        );
    }
    d
}
pub(super) fn erode(f: &mut Field, s: &ErosionSettings, cell: f32, d: &Drainage) -> [f64; 2] {
    let incision = std::time::Instant::now();
    let distance = cell * f.step as f32;
    // Cut spill barriers along the acyclic receiver graph, never fill a basin
    // with material that has not actually arrived from upstream.
    let mut target = f.h.clone();
    for &i in d.order.iter().rev() {
        let j = d.receiver[i];
        if i != j && d.filled[i] > f.h[i] {
            target[j] = target[j]
                .min(target[i] - distance * 0.005)
                .max(f.h[j] - distance * 0.03 * s.strength as f32);
        }
    }
    let mut removed = vec![0.0_f32; f.h.len()];
    for &i in &d.order {
        let j = d.receiver[i];
        if i == j {
            continue;
        }
        let diagonal = i % f.size[0] != j % f.size[0] && i / f.size[0] != j / f.size[0];
        let length = distance * if diagonal { 2.0_f32.sqrt() } else { 1.0 };
        let slope = ((target[i] - target[j]) / length).max(0.0);
        let a = d.area[i].sqrt();
        let k = s.strength as f32 * s.rain as f32 * 0.09 * a * slope / (slope + 0.002);
        let cut = ((target[i] + k * target[j]) / (1.0 + k)).min(target[i]);
        removed[i] = (f.h[i] - cut).max(0.0);
        target[i] = cut;
    }
    // A normalized footprint widens incision with sqrt(catchment area).
    // Scatter is deliberately serial: accumulation order is independent of threads.
    let mut cuts: Vec<f32> = removed.iter().map(|v| v * 0.8).collect();
    for (i, &cut) in removed.iter().enumerate() {
        if cut == 0.0 {
            continue;
        }
        let radius = (1.0 + d.area[i].sqrt() * 0.04).min(3.0);
        let x = (i % f.size[0]) as isize;
        let z = (i / f.size[0]) as isize;
        let mut weight = 0.0;
        for dz in -1_isize..=1 {
            for dx in -1_isize..=1 {
                if x + dx >= 0
                    && z + dz >= 0
                    && x + dx < f.size[0] as isize
                    && z + dz < f.size[1] as isize
                {
                    weight += (radius + 1.0 - ((dx * dx + dz * dz) as f32).sqrt()).max(0.0);
                }
            }
        }
        for dz in -1_isize..=1 {
            for dx in -1_isize..=1 {
                if x + dx >= 0
                    && z + dz >= 0
                    && x + dx < f.size[0] as isize
                    && z + dz < f.size[1] as isize
                {
                    let j = (z + dz) as usize * f.size[0] + (x + dx) as usize;
                    cuts[j] +=
                        cut * 0.2 * (radius + 1.0 - ((dx * dx + dz * dz) as f32).sqrt()).max(0.0)
                            / weight;
                }
            }
        }
    }
    let mut sediment = cuts.clone();
    let mut budget = [0.0_f64; 2];
    for (h, &cut) in f.h.iter_mut().zip(&cuts) {
        budget[0] += cut as f64;
        *h -= cut;
    }
    for &i in d.order.iter().rev() {
        let j = d.receiver[i];
        if i == j {
            continue;
        }
        let slope = ((f.h[i] - f.h[j]) / distance).max(0.0);
        let fraction = 0.01 / (1.0 + slope * 20.0);
        let deposit = (sediment[i] * fraction).min((d.filled[i] - f.h[i]).max(0.0) * 0.02);
        budget[1] += deposit as f64;
        f.h[i] += deposit;
        sediment[j] += sediment[i] - deposit;
    }
    let cut_time = incision.elapsed();
    let hillslope = std::time::Instant::now();
    let talus = tan_degrees(s.talus_angle as f32) * distance;
    for i in 0..f.h.len() {
        let mut change = 0.0;
        neighbors(i, f.size, |j, length| {
            let diff = f.h[j] - f.h[i];
            change += diff * 0.065 * s.strength as f32 / length;
            change +=
                diff.signum() * (diff.abs() - talus * length).max(0.0) * 0.06 * s.thermal as f32
                    / length;
        });
        f.b[i] = f.h[i] + change;
    }
    std::mem::swap(&mut f.h, &mut f.b);
    if std::env::var_os("RVE_EROSION_PROFILE").is_some() {
        eprintln!(
            "profile step={} erode={:?} hillslope={:?}",
            f.step,
            cut_time,
            hillslope.elapsed()
        );
    }
    budget
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flat_stays_flat_and_sediment_does_not_create_material() {
        let mut f = Field::new([0, 0], [16, 16], 1);
        f.h.fill(12.0);
        let s = ErosionSettings::default();
        let d = route(&f);
        erode(&mut f, &s, 1.0, &d);
        assert!(f.h.iter().all(|&h| h == 12.0));
        for z in 0..17 {
            for x in 0..17 {
                f.h[z * 17 + x] = (x + z) as f32;
            }
        }
        f.h[8 * 17 + 8] = -10.0;
        for _ in 0..8 {
            let before: f64 = f.h.iter().map(|&h| h as f64).sum();
            let d = route(&f);
            let [cut, deposited] = erode(&mut f, &s, 1.0, &d);
            assert!(deposited <= cut + 0.001);
            let after: f64 = f.h.iter().map(|&h| h as f64).sum();
            assert!(
                after <= before + 0.001,
                "sediment created material: {before} -> {after}"
            );
        }
    }
    #[test]
    fn drainage_conserves_area_and_escapes_depressions() {
        let mut f = Field::new([0, 0], [32, 32], 1);
        for z in 0..33 {
            for x in 0..33 {
                f.h[z * 33 + x] =
                    x as f32 + z as f32 + (hash((z * 33 + x) as u64) % 100) as f32 * 0.002;
            }
        }
        f.h[16 * 33 + 16] = -20.0;
        let d = route(&f);
        let mut outlets = 0.0;
        for i in 0..f.h.len() {
            let mut j = i;
            for _ in 0..f.h.len() {
                if d.receiver[j] == j {
                    break;
                }
                assert!(d.area[d.receiver[j]] >= d.area[j]);
                j = d.receiver[j];
            }
            assert_eq!(d.receiver[j], j);
            assert!(j < 33 || j + 33 >= f.h.len() || j % 33 == 0 || j % 33 == 32);
            if d.receiver[i] == i {
                outlets += d.area[i];
            }
        }
        assert_eq!(outlets, f.h.len() as f32);
        assert_ne!(d.receiver[16 * 33 + 16], 16 * 33 + 16);
        assert!(d.area.iter().copied().fold(0.0_f32, f32::max) > 20.0);
    }
}
