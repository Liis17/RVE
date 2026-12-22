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
            heap.push(Reverse((key(f.h[i]), i)));
        }
    }
    while let Some(Reverse((_, i))) = heap.pop() {
        rank[i] = d.order.len();
        d.order.push(i);
        neighbors(i, f.size, |j, _| {
            if !seen[j] {
                seen[j] = true;
                d.receiver[j] = i;
                d.filled[j] = f.h[j].max(d.filled[i]);
                heap.push(Reverse((key(d.filled[j]), j)));
            }
        });
    }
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
    d
}
pub(super) fn erode(f: &mut Field, s: &ErosionSettings, cell: f32) {
    let d = route(f);
    let distance = cell * f.step as f32;
    for &i in &d.order {
        let j = d.receiver[i];
        if i == j {
            continue;
        }
        let diagonal = i % f.size[0] != j % f.size[0] && i / f.size[0] != j / f.size[0];
        let length = distance * if diagonal { 2.0_f32.sqrt() } else { 1.0 };
        let a = (d.area[i] * distance * distance).sqrt();
        let k = s.strength as f32 * s.rain as f32 * 0.09 * a / length;
        let old = f.h[i];
        // Implicit n=1 solve, downstream elevations already updated.
        let cut = (old + k * f.h[j]) / (1.0 + k);
        // Trapped sediment partly fills depressions; never raise above spill height.
        f.h[i] = if old < f.h[j] {
            old + (d.filled[i] - old).max(0.0) * 0.15 * s.strength as f32
        } else {
            cut
        };
    }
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
}
#[cfg(test)]
mod tests {
    use super::*;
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
