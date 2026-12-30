//! Grading of the terrain under roads.
//!
//! The profile is computed once for the whole grid from the step-four heights. Every vertex is
//! then graded from its own height and position, so windows need no halo. Lengths are terrain
//! metres, heights are relative to the plan's offset.
use super::*;
use crate::{GeoClass, GeoObject, GeoShape, rules::tangent};
use std::collections::HashMap;
use std::sync::Mutex;

/// Most iterations of the profile solver.
const ITERATIONS: usize = 200;
/// Growth of the squared blend width with the squared distance from the nearest road.
const SPREAD: f64 = 2.0;
/// Side of a block of vertices sharing the candidate segments.
const BLOCK: usize = 8;
/// Side of a coarse bin of segments in vertices; a multiple of `BLOCK`.
const BIN: usize = 64;
/// Most edges of the profile. All of them take about 0.6 GB; dense streets of the largest grid at
/// a scale of one need half of the limit.
const MAX_EDGES: usize = 4_000_000;
/// Most entries in the bins of one relief, 256 MB.
const MAX_BIN_ENTRIES: usize = 32_000_000;

struct Segment {
    a: [f64; 2],
    /// Unit vector towards the other end.
    direction: [f64; 2],
    length: f64,
    half: f64,
    /// Squared blend width with overlapping roads.
    soft: f64,
    start: f64,
    grade: f64,
}
impl Segment {
    /// Position along the axis line and the squared distance from it.
    fn project(&self, p: [f64; 2]) -> (f64, f64) {
        let v = [p[0] - self.a[0], p[1] - self.a[1]];
        let d = self.direction;
        let across = v[0] * d[1] - v[1] * d[0];
        (v[0] * d[0] + v[1] * d[1], across * across)
    }
    fn distance2(&self, along: f64, across2: f64) -> f64 {
        let outside = along - along.clamp(0.0, self.length);
        outside * outside + across2
    }
}

pub(super) struct Roads {
    segments: Vec<Segment>,
    /// Segments influence nothing farther than this.
    radius: f64,
    reach: f64,
    slope: f64,
    /// Difference of squared distance and half width at `reach` from the narrowest road.
    limit: f64,
}
impl Roads {
    /// New height and how far the last quarter of `reach` returned it from the side slope.
    ///
    /// The height of the roads is an integral along their axes with weights that fall from the
    /// nearest axis point. A weight is a function of the difference of squared distances: across
    /// a straight road it is constant, so the height is too. The integral has no jumps where the
    /// nearest point has them: inside bends, between roads and at junctions.
    fn grade(&self, near: &[&Segment], p: [f64; 2], h: f64) -> Option<(f64, f64)> {
        let mut power = f64::INFINITY;
        let mut distance = f64::INFINITY;
        for s in near {
            let (along, across2) = s.project(p);
            let d2 = s.distance2(along, across2);
            power = power.min(d2 - s.half * s.half);
            distance = distance.min(d2.sqrt() - s.half);
        }
        if distance > 0.0 && distance >= self.reach {
            return None;
        }
        // Wider between roads, but nothing beyond `reach` takes part.
        let spread = (power.max(0.0) * SPREAD).min((self.limit - power).max(0.0));
        let mut total = 0.0;
        let mut sum = 0.0;
        for s in near {
            let (along, across2) = s.project(p);
            let width = s.soft + spread;
            // The weight is ((r - x^2) / width)^2 for x within the root of r.
            let r = width + power + s.half * s.half - across2;
            if r <= 0.0 {
                continue;
            }
            let root = r.sqrt();
            let from = (-along).max(-root);
            let to = (s.length - along).min(root);
            if from >= to {
                continue;
            }
            let weight = |x: f64| x * (r * r - x * x * (r * (2.0 / 3.0) - x * x * 0.2));
            let moment = |x: f64| {
                let v = (r - x * x).max(0.0);
                -v * v * v / 6.0
            };
            let area = weight(to) - weight(from);
            let scale = 1.0 / (width * width);
            total += area * scale;
            sum += ((s.start + s.grade * along) * area + s.grade * (moment(to) - moment(from)))
                * scale;
        }
        let road = sum / total;
        if distance <= 0.0 {
            return Some((road, 0.0));
        }
        let limit = distance * self.slope;
        let graded = h.clamp(road - limit, road + limit);
        let t = ((distance / self.reach - 0.75) * 4.0).max(0.0);
        let back = (h - graded) * (t * t * (3.0 - 2.0 * t));
        Some((graded + back, back.abs()))
    }

    /// Adds the segments that can take part at some point of the rectangle, in their order.
    fn candidates<'a>(
        &self,
        bin: &[&'a Segment],
        from: [f64; 2],
        to: [f64; 2],
        out: &mut Vec<&'a Segment>,
    ) {
        let middle = [0, 1].map(|a| (from[a] + to[a]) * 0.5);
        let size = [0, 1].map(|a| (to[a] - from[a]) * 0.5);
        let radius = (size[0] * size[0] + size[1] * size[1]).sqrt() + 1e-3;
        let distance = |s: &Segment| {
            let (along, across2) = s.project(middle);
            s.distance2(along, across2).sqrt()
        };
        let mut nearest = f64::INFINITY;
        let mut power = f64::INFINITY;
        for s in bin {
            let d = distance(s);
            nearest = nearest.min(d - s.half);
            power = power.min((d + radius) * (d + radius) - s.half * s.half);
        }
        if nearest - radius > self.reach {
            return;
        }
        let power = power + SPREAD * power.max(0.0);
        out.extend(bin.iter().filter(|s| {
            let d = distance(s);
            let least = (d - radius).max(0.0);
            d - s.half <= nearest + radius * 2.0
                || least * least - s.half * s.half <= power + s.soft
        }));
    }
}

/// Straight pieces of all graded roads in an order that does not depend on the file.
fn pieces(objects: &[GeoObject]) -> Vec<[f32; 5]> {
    let mut result = Vec::new();
    for o in objects {
        let GeoShape::Line {
            points,
            width,
            bridge: false,
        } = &o.shape
        else {
            continue;
        };
        if o.class != GeoClass::Road {
            continue;
        }
        for pair in points.windows(2) {
            // Adding zero turns -0 into 0.
            let mut ends = [pair[0], pair[1]].map(|p| p.map(|v| v + 0.0));
            if ends[0] == ends[1] {
                continue;
            }
            ends.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
            let [a, b] = ends;
            result.push([a[0], a[1], b[0], b[1], *width]);
        }
    }
    result.sort_unstable_by(|a, b| {
        a.iter()
            .zip(b)
            .map(|(a, b)| a.total_cmp(b))
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    result
}

struct Edge {
    nodes: [usize; 2],
    length: f64,
    half: f64,
}

/// Minimizes the squared change of `heights` plus `spread` times the squared grade, integrated
/// along the roads. Free ends keep their heights: a level end would lift a short road on a slope
/// off the ground.
fn smooth(
    heights: &mut [f64],
    edges: &[Edge],
    spread: f64,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let mut mass = vec![0.0; heights.len()];
    for e in edges {
        for n in e.nodes {
            mass[n] += e.length * 0.5;
        }
    }
    let mut diagonal = mass.clone();
    let mut degree = vec![0; heights.len()];
    for e in edges {
        for n in e.nodes {
            diagonal[n] += spread / e.length;
            degree[n] += 1;
        }
    }
    for (d, degree) in diagonal.iter_mut().zip(degree) {
        if degree == 1 {
            // The solver never moves such a node.
            *d = f64::INFINITY;
        }
    }
    let flow = |v: &[f64], out: &mut [f64]| {
        for e in edges {
            let [a, b] = e.nodes;
            let f = (v[a] - v[b]) * spread / e.length;
            out[a] += f;
            out[b] -= f;
        }
    };
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let scaled = |r: &[f64]| -> Vec<f64> { r.iter().zip(&diagonal).map(|(r, d)| r / d).collect() };
    // Conjugate gradients from the original heights.
    let mut residual = vec![0.0; heights.len()];
    flow(heights, &mut residual);
    residual.iter_mut().for_each(|v| *v = -*v);
    let mut step = scaled(&residual);
    let mut energy = dot(&residual, &step);
    let enough = energy * 1e-13;
    for _ in 0..ITERATIONS {
        check(cancel)?;
        if energy <= enough {
            break;
        }
        let mut image: Vec<_> = mass.iter().zip(&step).map(|(m, v)| m * v).collect();
        flow(&step, &mut image);
        let size = energy / dot(&step, &image);
        for (h, s) in heights.iter_mut().zip(&step) {
            *h += s * size;
        }
        for (r, i) in residual.iter_mut().zip(&image) {
            *r -= i * size;
        }
        let next = scaled(&residual);
        let new = dot(&residual, &next);
        for (s, n) in step.iter_mut().zip(next) {
            *s = n + *s * (new / energy);
        }
        energy = new;
    }
    Ok(())
}

impl Plan {
    /// Profiles of the graded roads, `None` when there are none.
    pub(super) fn roads(
        &self,
        coarse: &Coarse,
        cancel: &AtomicBool,
    ) -> Result<Option<Roads>, Error> {
        let (Some(geo), Some(area)) = (&self.settings.geo, &self.area) else {
            return Ok(None);
        };
        let s = &geo.roads;
        if !s.enabled {
            return Ok(None);
        }
        let pieces = pieces(area.osm.as_deref().unwrap_or_default());
        let half = |piece: &[f32; 5]| f64::from(piece[4]) * 0.5 * s.width_scale;
        let soft = |half: f64| (half + 2.0) * (half + 2.0);
        let widest = pieces.iter().map(half).fold(0.0, f64::max);
        let narrowest = pieces.iter().map(half).fold(f64::INFINITY, f64::min);
        let radius = ((s.reach + widest) * (s.reach + widest) + soft(widest)).sqrt() + 1.0;
        let cell = self.desc.cell_size;
        let (lo, hi) = self.bounds();
        let lo = lo.map(|v| v as f64 * cell);
        let hi = hi.map(|v| v as f64 * cell);
        let spacing = (s.smoothing / 4.0).clamp(4.0, 16.0);
        let point = |piece: &[f32; 5], i: usize| {
            [0, 1].map(|a| (f64::from(piece[i + a]) - geo.offset[a]) * geo.scale)
        };
        // Division of a piece into edges and the range of nodes near the grid.
        let divide = |piece: &[f32; 5]| {
            let (a, b) = (point(piece, 0), point(piece, 2));
            let d = [b[0] - a[0], b[1] - a[1]];
            // The part near the grid; roads end behind it.
            let mut part = [0.0_f64, 1.0];
            for axis in 0..2 {
                let near = [lo[axis] - radius, hi[axis] + radius];
                if d[axis] != 0.0 {
                    let t = near.map(|v| (v - a[axis]) / d[axis]);
                    part[0] = part[0].max(t[0].min(t[1]));
                    part[1] = part[1].min(t[0].max(t[1]));
                } else if a[axis] < near[0] || a[axis] > near[1] {
                    part[1] = -1.0;
                }
            }
            if part[0] >= part[1] {
                return None;
            }
            let length = (d[0] * d[0] + d[1] * d[1]).sqrt();
            let count = (length / spacing).ceil().max(1.0);
            let first = (part[0] * count).floor() as usize;
            let last = (part[1] * count).ceil() as usize;
            Some((a, d, length, count, first, last))
        };
        let mut total = 0_usize;
        for piece in &pieces {
            check(cancel)?;
            if let Some((.., first, last)) = divide(piece) {
                total = total.saturating_add(last - first);
            }
        }
        if total > MAX_EDGES {
            return Err(format!(
                "geo.roads: roads near the grid need {total} profile segments, the limit is \
                 {MAX_EDGES}; increase geo.roads.smoothing (up to 64) or geo.scale, reduce the \
                 grid or disable geo.roads"
            ));
        }
        let mut ends = HashMap::new();
        let mut nodes: Vec<[f64; 2]> = Vec::with_capacity(total);
        let mut edges: Vec<Edge> = Vec::with_capacity(total);
        for piece in &pieces {
            check(cancel)?;
            let Some((a, d, length, count, first, last)) = divide(piece) else {
                continue;
            };
            let mut node = |i: usize| {
                // Roads meet at equal points of the file.
                let end = match i {
                    0 => 0,
                    i if i == count as usize => 2,
                    _ => {
                        let t = i as f64 / count;
                        nodes.push([a[0] + d[0] * t, a[1] + d[1] * t]);
                        return nodes.len() - 1;
                    }
                };
                *ends
                    .entry([piece[end], piece[end + 1]].map(f32::to_bits))
                    .or_insert_with(|| {
                        nodes.push(point(piece, end));
                        nodes.len() - 1
                    })
            };
            let mut previous = node(first);
            for i in first + 1..=last {
                let next = node(i);
                edges.push(Edge {
                    nodes: [previous, next],
                    length: length / count,
                    half: half(piece),
                });
                previous = next;
            }
        }
        if edges.is_empty() {
            return Ok(None);
        }
        // Outside of the grid the terrain continues with the height of its nearest edge.
        let mut heights: Vec<_> = nodes
            .iter()
            .map(|p| {
                let [x, z] = [0, 1].map(|a| p[a].clamp(lo[a], hi[a]) / cell);
                f64::from(coarse.field.sample_at(x, z))
            })
            .collect();
        if s.smoothing > 0.0 {
            // A pass averages with weights exp(-distance / width) and the variance 2 width^2;
            // together two passes have the deviation `smoothing`.
            let spread = s.smoothing * s.smoothing * 0.25;
            for _ in 0..2 {
                smooth(&mut heights, &edges, spread, cancel)?;
            }
        }
        let segments = edges
            .iter()
            .map(|e| {
                let [a, b] = e.nodes;
                Segment {
                    a: nodes[a],
                    direction: [0, 1].map(|i| (nodes[b][i] - nodes[a][i]) / e.length),
                    length: e.length,
                    half: e.half,
                    soft: soft(e.half),
                    start: heights[a],
                    grade: (heights[b] - heights[a]) / e.length,
                }
            })
            .collect();
        Ok(Some(Roads {
            segments,
            radius,
            reach: s.reach,
            slope: tangent(s.slope),
            limit: s.reach * (s.reach + 2.0 * narrowest),
        }))
    }

    /// Grade the exact relief of this plan under roads and quantize it.
    pub fn grade(
        &self,
        coarse: &Coarse,
        relief: &Relief,
        threads: usize,
        cancel: &AtomicBool,
    ) -> Result<Tile, Error> {
        let roads = self.roads(coarse, cancel)?;
        self.grade_with(roads.as_ref(), relief, threads, cancel)
    }
    pub(super) fn grade_with(
        &self,
        roads: Option<&Roads>,
        relief: &Relief,
        threads: usize,
        cancel: &AtomicBool,
    ) -> Result<Tile, Error> {
        let [width, height] = relief.size;
        let grading = roads
            .map(|roads| Grading::new(self, roads, relief, cancel))
            .transpose()?;
        crate::budget::memory(width as u128 * height as u128 * 8)?;
        let mut heights = vec![0; width * height];
        let work = Mutex::new(heights.chunks_mut(BLOCK * width).enumerate());
        let counts = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..threads.clamp(1, 64).min(height.div_ceil(BLOCK)))
                .map(|_| {
                    scope.spawn(|| {
                        let mut steep = BTreeMap::new();
                        loop {
                            check(cancel)?;
                            let next = work.lock().unwrap().next();
                            let Some((i, out)) = next else {
                                return Ok(steep);
                            };
                            let start = i * BLOCK * width;
                            let source = &relief.heights[start..start + out.len()];
                            let mut row: Vec<_> = source.iter().map(|h| f64::from(*h)).collect();
                            if let Some(grading) = &grading {
                                grading.row(i * BLOCK, &mut row, &mut steep);
                            }
                            for (out, h) in out.iter_mut().zip(row) {
                                *out = quantize_height(h + self.offset, self.desc.height_step)
                                    .map_err(|e| e.to_string())?;
                            }
                        }
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().map_err(|_| "road worker panicked".to_string())?)
                .collect::<Result<Vec<BTreeMap<ChunkCoord, u32>>, Error>>()
        })?;
        // Vertices around the rectangle belong to other chunks.
        let first = relief.origin.map(|v| (v + 1).div_euclid(256) as i32);
        let steep = (0..(height / 256) as i32)
            .flat_map(|z| (0..(width / 256) as i32).map(move |x| [x, z]))
            .map(|[x, z]| {
                let coord = ChunkCoord::new(first[0] + x, first[1] + z);
                let count = counts.iter().filter_map(|c| c.get(&coord)).sum();
                (coord, count)
            })
            .collect();
        Ok(Tile {
            origin: relief.origin,
            size: relief.size,
            heights,
            steep,
        })
    }
}

/// Roads around one relief.
struct Grading<'a> {
    roads: &'a Roads,
    origin: [i64; 2],
    width: usize,
    lo: [i64; 2],
    hi: [i64; 2],
    cell: f64,
    step: f64,
    columns: usize,
    bins: Vec<Vec<&'a Segment>>,
}
impl<'a> Grading<'a> {
    fn new(
        plan: &Plan,
        roads: &'a Roads,
        relief: &Relief,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        let (lo, hi) = plan.bounds();
        let cell = plan.desc.cell_size;
        let size = relief.size.map(|v| v.div_ceil(BIN));
        let near = |s: &Segment| {
            // One vertex more for those around the grid.
            let radius = roads.radius + cell;
            [0, 1].map(|axis| {
                let end = s.a[axis] + s.direction[axis] * s.length;
                let index = |v: f64| (v / cell - relief.origin[axis] as f64) / BIN as f64;
                let first = index(s.a[axis].min(end) - radius).max(0.0) as usize;
                let last = index(s.a[axis].max(end) + radius).floor() + 1.0;
                first..(last.max(0.0) as usize).min(size[axis])
            })
        };
        let mut total = 0_usize;
        for s in &roads.segments {
            let [columns, rows] = near(s);
            total = total.saturating_add(columns.len().saturating_mul(rows.len()));
        }
        if total > MAX_BIN_ENTRIES {
            return Err(
                "geo.roads: too many wide roads in one place; reduce geo.roads.reach or \
                 geo.roads.width_scale, or disable geo.roads"
                    .into(),
            );
        }
        check(cancel)?;
        let mut bins = vec![Vec::new(); size[0] * size[1]];
        for s in &roads.segments {
            let [columns, rows] = near(s);
            for z in rows {
                for x in columns.clone() {
                    bins[z * size[0] + x].push(s);
                }
            }
        }
        Ok(Self {
            roads,
            origin: relief.origin,
            width: relief.size[0],
            lo,
            hi,
            cell,
            step: plan.desc.height_step,
            columns: size[0],
            bins,
        })
    }
    /// Position of a vertex; those around the grid repeat its edge.
    fn position(&self, axis: usize, i: usize) -> f64 {
        (self.origin[axis] + i as i64).clamp(self.lo[axis], self.hi[axis]) as f64 * self.cell
    }
    /// Grades rows of one block starting at `z0`.
    fn row(&self, z0: usize, heights: &mut [f64], steep: &mut BTreeMap<ChunkCoord, u32>) {
        let rows = heights.len() / self.width;
        let mut near = Vec::new();
        for x0 in (0..self.width).step_by(BLOCK) {
            let x1 = (x0 + BLOCK).min(self.width);
            near.clear();
            self.roads.candidates(
                &self.bins[z0 / BIN * self.columns + x0 / BIN],
                [self.position(0, x0), self.position(1, z0)],
                [self.position(0, x1 - 1), self.position(1, z0 + rows - 1)],
                &mut near,
            );
            if near.is_empty() {
                continue;
            }
            for z in 0..rows {
                for x in x0..x1 {
                    let h = &mut heights[z * self.width + x];
                    let p = [self.position(0, x), self.position(1, z0 + z)];
                    let Some((graded, back)) = self.roads.grade(&near, p, *h) else {
                        continue;
                    };
                    *h = graded;
                    let g = [self.origin[0] + x as i64, self.origin[1] + (z0 + z) as i64];
                    if back > self.step && (0..2).all(|a| (self.lo[a]..=self.hi[a]).contains(&g[a]))
                    {
                        // The far edge of the grid belongs to its last chunk.
                        let [x, z] =
                            [0, 1].map(|a| g[a].min(self.hi[a] - 1).div_euclid(256) as i32);
                        *steep.entry(ChunkCoord::new(x, z)).or_default() += 1;
                    }
                }
            }
        }
    }
}
