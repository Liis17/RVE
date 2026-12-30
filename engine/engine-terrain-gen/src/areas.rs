//! Masks of area classes on a chunk's vertex lattice.
//!
//! Points are converted to global vertex units, and every value depends only on its own global
//! position, so chunks share edges exactly whatever the order and number of threads.
use crate::{Error, GeneratorSettings, GeoArea, GeoClass, GeoShape, rules::check};
use engine_terrain::ChunkCoord;
use std::{borrow::Cow, collections::BTreeMap, sync::atomic::AtomicBool};

const SIDE: usize = 257;
const WORDS: usize = SIDE.div_ceil(64);
/// Edges under one bounding box.
const RUN: usize = 32;
/// Half of the thinnest line in the step-sixteen draft, in vertices.
const DRAFT_HALF: f64 = 8.0;
/// Side of a block of points sharing the candidates for the nearest segment.
const BLOCK: usize = 16;

/// 257 x 257 points starting at a global vertex.
#[derive(Clone, Copy)]
pub(crate) struct Window {
    pub origin: [i64; 2],
    pub step: i64,
}
impl Window {
    /// Index of the first point along an axis not less than `v`.
    fn first(&self, axis: usize, v: f64) -> usize {
        let i = (v.ceil() as i64 - self.origin[axis] + self.step - 1).div_euclid(self.step);
        i.clamp(0, SIDE as i64) as usize
    }
    fn position(&self, axis: usize, i: usize) -> f64 {
        (self.origin[axis] + i as i64 * self.step) as f64
    }
    fn last(&self, axis: usize) -> f64 {
        self.position(axis, SIDE - 1)
    }
}

#[derive(Clone)]
pub(crate) struct Bits(Vec<[u64; WORDS]>);
impl Bits {
    fn new() -> Self {
        Self(vec![[0; WORDS]; SIDE])
    }
    pub(crate) fn get(&self, x: usize, z: usize) -> bool {
        self.0[z][x / 64] >> (x % 64) & 1 != 0
    }
    /// Inverts a row from column `x` to its end.
    fn flip(row: &mut [u64; WORDS], x: usize) {
        if x < SIDE {
            row[x / 64] ^= !0 << (x % 64);
            for word in &mut row[x / 64 + 1..] {
                *word ^= !0;
            }
        }
    }
    fn add(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().flatten().zip(other.0.iter().flatten()) {
            *a |= b;
        }
    }
}

/// Neighbouring edges of one ring or line; bounds leave out the line width.
struct Run<'a> {
    object: usize,
    class: GeoClass,
    /// Half of the line width in vertices; `None` for polygons.
    half: Option<f64>,
    points: &'a [[f32; 2]],
    start: usize,
    end: usize,
    min: [f64; 2],
    max: [f64; 2],
}
impl Run<'_> {
    fn half(&self, window: Window) -> f64 {
        // A thinner line would fall apart into separate vertices.
        self.half
            .map_or(0.0, |half| half.max(window.step as f64 * 0.5))
    }
}

pub(crate) struct Areas<'a> {
    offset: [f64; 2],
    /// Vertices per real metre.
    scale: f64,
    cell: f64,
    runs: Vec<Run<'a>>,
    /// Runs near each row of chunks.
    bands: BTreeMap<i32, Vec<usize>>,
}
impl<'a> Areas<'a> {
    /// Objects of the classes used by the rules around the given chunks.
    pub(crate) fn new(
        settings: &GeneratorSettings,
        area: Option<&'a GeoArea>,
        cell: f64,
        chunks: &[ChunkCoord],
    ) -> Option<Self> {
        let geo = settings.geo.as_ref()?;
        let osm = area?.osm.as_ref()?;
        settings.area_rule()?;
        let layers = settings.layers.iter();
        let foliage = settings.foliage.iter();
        let used: Vec<_> = layers
            .clone()
            .flat_map(|r| r.areas.iter().chain(&r.exclude_areas))
            .chain(foliage.flat_map(|r| r.areas.iter().chain(&r.exclude_areas)))
            .collect();
        let falloff = layers.map(|r| r.area_falloff).fold(0.0, f64::max) / cell;
        // A draft chunk spans many z rows and uses the full run list.
        // Exact and partial jobs supply only their current bounded window.
        let mut areas = Self {
            offset: geo.offset,
            scale: geo.scale / cell,
            cell,
            runs: Vec::new(),
            bands: chunks.iter().map(|c| (c.z, Vec::new())).collect(),
        };
        let coordinates = |axis: usize| {
            chunks
                .iter()
                .map(move |c| i64::from([c.x, c.z][axis]) * 256)
        };
        let lo = [0, 1].map(|a| coordinates(a).min().unwrap_or(0) as f64);
        let hi = [0, 1].map(|a| coordinates(a).max().unwrap_or(0) as f64 + 256.0);
        for (object, o) in osm.iter().enumerate() {
            if !used.contains(&&o.class) {
                continue;
            }
            let first = areas.runs.len();
            let mut reach = falloff + DRAFT_HALF;
            match &o.shape {
                GeoShape::Polygon(rings) => {
                    for ring in rings {
                        areas.add(object, o.class, None, ring, ring.len());
                    }
                }
                GeoShape::Line { bridge: true, .. } => {}
                GeoShape::Line { points, width, .. } => {
                    use GeoClass::*;
                    let half = f64::from(*width) * 0.5;
                    // Roads keep their width in terrain metres, rivers scale with the area.
                    let half = match o.class {
                        Road | Track | Path | Railway => half * geo.roads.width_scale / cell,
                        _ => half * areas.scale,
                    };
                    reach += half;
                    areas.add(object, o.class, Some(half), points, points.len() - 1);
                }
            }
            let added = &areas.runs[first..];
            let outside = (0..2).any(|a| {
                added.iter().all(|r| r.max[a] + reach < lo[a])
                    || added.iter().all(|r| r.min[a] - reach > hi[a])
            });
            if outside {
                areas.runs.truncate(first);
            }
            for (offset, r) in areas.runs[first..].iter().enumerate() {
                let i = first + offset;
                let from = ((r.min[1] - reach) / 256.0).floor() as i32;
                let to = ((r.max[1] + reach) / 256.0).floor() as i32;
                for (_, band) in areas.bands.range_mut(from.saturating_sub(1)..=to) {
                    band.push(i);
                }
            }
        }
        Some(areas)
    }
    fn add(
        &mut self,
        object: usize,
        class: GeoClass,
        half: Option<f64>,
        points: &'a [[f32; 2]],
        edges: usize,
    ) {
        for start in (0..edges).step_by(RUN) {
            let end = (start + RUN).min(edges);
            let mut min = [f64::INFINITY; 2];
            let mut max = [f64::NEG_INFINITY; 2];
            for i in start..=end {
                let p = self.point(points, i, 0.0);
                for a in 0..2 {
                    min[a] = min[a].min(p[a]);
                    max[a] = max[a].max(p[a]);
                }
            }
            self.runs.push(Run {
                object,
                class,
                half,
                points,
                start,
                end,
                min,
                max,
            });
        }
    }
    fn point(&self, points: &[[f32; 2]], i: usize, shift: f64) -> [f64; 2] {
        let p = points[i % points.len()];
        [0, 1].map(|a| (f64::from(p[a]) - self.offset[a]) * self.scale - shift)
    }
    /// Classes at a chunk's points; `cells` moves them to the cell centers.
    pub(crate) fn chunk<'b>(
        &'b self,
        window: Window,
        cells: bool,
        cancel: &'b AtomicBool,
    ) -> Result<ChunkAreas<'b>, Error> {
        let near = if window.step == 1 {
            let band = window.origin[1].div_euclid(256) as i32;
            self.bands.get(&band).map_or(Cow::default(), Cow::from)
        } else {
            // A draft chunk spans many rows.
            (0..self.runs.len()).collect()
        };
        let mut chunk = ChunkAreas {
            areas: self,
            window,
            near,
            shift: if cells { 0.5 } else { 0.0 },
            classes: vec![None; GeoClass::ALL.len()],
            cancel,
        };
        chunk.rasterize()?;
        Ok(chunk)
    }
}

pub(crate) struct ChunkAreas<'a> {
    areas: &'a Areas<'a>,
    window: Window,
    /// Runs of one object are adjacent.
    near: Cow<'a, [usize]>,
    shift: f64,
    classes: Vec<Option<Bits>>,
    cancel: &'a AtomicBool,
}
impl ChunkAreas<'_> {
    fn rasterize(&mut self) -> Result<(), Error> {
        let window = self.window;
        let mut parity = Bits::new();
        let runs = &self.areas.runs;
        for group in self
            .near
            .chunk_by(|a, b| runs[*a].object == runs[*b].object)
        {
            // One vertex of slack covers the shift.
            let reach = runs[group[0]].half(window) + 1.0;
            let all = |test: &dyn Fn(&Run) -> bool| group.iter().all(|i| test(&runs[*i]));
            if (0..2).any(|a| {
                all(&|r| r.max[a] + reach < window.origin[a] as f64)
                    || all(&|r| r.min[a] - reach > window.last(a))
            }) {
                continue;
            }
            let bits = self.classes[runs[group[0]].class as usize].get_or_insert_with(Bits::new);
            for i in group {
                check(self.cancel)?;
                let run = &runs[*i];
                if run.half.is_some() {
                    let half = reach - 1.0;
                    for segment in self.areas.segments(run, self.shift) {
                        segment.near(window, half, |x, z| {
                            bits.0[z][x / 64] |= 1 << (x % 64);
                        });
                    }
                } else {
                    self.areas.cross(run, window, self.shift, &mut parity);
                }
            }
            if runs[group[0]].half.is_none() {
                bits.add(&parity);
                parity.0.fill([0; WORDS]);
            }
        }
        Ok(())
    }
    fn union(&self, classes: &[GeoClass]) -> Bits {
        let mut result = Bits::new();
        for class in classes {
            if let Some(bits) = &self.classes[*class as usize] {
                result.add(bits);
            }
        }
        result
    }
    /// Points allowed by both lists.
    pub(crate) fn allowed(&self, areas: &[GeoClass], exclude: &[GeoClass]) -> Option<Bits> {
        if areas.is_empty() && exclude.is_empty() {
            return None;
        }
        let mut result = self.union(areas);
        let exclude = self.union(exclude);
        for (a, b) in result
            .0
            .iter_mut()
            .flatten()
            .zip(exclude.0.iter().flatten())
        {
            *a = if areas.is_empty() { !b } else { *a & !b };
        }
        Some(result)
    }
    /// Row-major weights: one inside `areas`, zero inside `exclude`, smooth `falloff` metres
    /// outside of their boundaries.
    pub(crate) fn weights(
        &self,
        areas: &[GeoClass],
        exclude: &[GeoClass],
        falloff: f64,
    ) -> Result<Option<Vec<f32>>, Error> {
        let Some(allowed) = self.allowed(areas, exclude) else {
            return Ok(None);
        };
        if falloff == 0.0 {
            return Ok(Some(
                (0..SIDE * SIDE)
                    .map(|i| f32::from(u8::from(allowed.get(i % SIDE, i / SIDE))))
                    .collect(),
            ));
        }
        let falloff = falloff / self.areas.cell;
        let mut result = if areas.is_empty() {
            vec![1.0; SIDE * SIDE]
        } else {
            self.fade(areas, falloff)?
        };
        if !exclude.is_empty() {
            for (a, b) in result.iter_mut().zip(self.fade(exclude, falloff)?) {
                *a *= 1.0 - b;
            }
        }
        Ok(Some(result))
    }
    /// One inside the classes, zero from `falloff` vertices away.
    fn fade(&self, classes: &[GeoClass], falloff: f64) -> Result<Vec<f32>, Error> {
        let inside = self.union(classes);
        let mut distance: Vec<f32> = (0..SIDE * SIDE)
            .map(|i| {
                if inside.get(i % SIDE, i / SIDE) {
                    0.0
                } else {
                    falloff as f32
                }
            })
            .collect();
        let window = self.window;
        let mut near = Vec::new();
        for i in self.near.iter() {
            let run = &self.areas.runs[*i];
            let half = run.half(window);
            let reach = half + falloff + 1.0;
            let outside = (0..2).any(|a| {
                run.max[a] + reach < window.origin[a] as f64 || run.min[a] - reach > window.last(a)
            });
            if classes.contains(&run.class) && !outside {
                near.extend(
                    self.areas
                        .segments(run, self.shift)
                        .map(|segment| (segment, half)),
                );
            }
        }
        // Only the segments nearest to a block can be nearest to a point in it.
        let mut nearest = Vec::new();
        let radius = (BLOCK as i64 * window.step) as f64 * std::f64::consts::FRAC_1_SQRT_2;
        let starts = || (0..SIDE).step_by(BLOCK);
        for [x0, z0] in starts().flat_map(|z| starts().map(move |x| [x, z])) {
            check(self.cancel)?;
            let middle = [(0, x0), (1, z0)]
                .map(|(a, i)| window.position(a, i) + (BLOCK as i64 * window.step) as f64 * 0.5);
            nearest.clear();
            let mut limit = falloff + radius;
            for (segment, half) in &near {
                let distance = segment.distance2(middle).sqrt() - half;
                if distance <= limit {
                    limit = limit.min(distance + radius * 2.0 + 1.0);
                    nearest.push((distance, segment, half));
                }
            }
            nearest.retain(|(distance, ..)| *distance <= limit);
            for z in z0..(z0 + BLOCK).min(SIDE) {
                for x in x0..(x0 + BLOCK).min(SIDE) {
                    let point = [window.position(0, x), window.position(1, z)];
                    let value = &mut distance[z * SIDE + x];
                    for (_, segment, half) in &nearest {
                        let limit = f64::from(*value) + *half;
                        let d2 = segment.distance2(point);
                        if d2 < limit * limit {
                            *value = (d2.sqrt() - *half).max(0.0) as f32;
                        }
                    }
                }
            }
        }
        for v in &mut distance {
            let t = (*v / falloff as f32).min(1.0);
            *v = 1.0 - t * t * (3.0 - 2.0 * t);
        }
        Ok(distance)
    }
}
impl Areas<'_> {
    /// Even-odd crossings of a run with the rows.
    fn cross(&self, run: &Run, window: Window, shift: f64, parity: &mut Bits) {
        if run.min[0] - 1.0 > window.last(0) {
            return;
        }
        let mut edge = |a: [f64; 2], b: [f64; 2], left: bool| {
            // The same order for both neighbours of a shared edge leaves no gap between them.
            let (a, b) = if a[1] <= b[1] { (a, b) } else { (b, a) };
            let rows = parity.0.iter_mut().enumerate();
            for (z, row) in rows.take(window.first(1, b[1])).skip(window.first(1, a[1])) {
                let x = if left {
                    0
                } else {
                    let t = (window.position(1, z) - a[1]) / (b[1] - a[1]);
                    let x = a[0] + (b[0] - a[0]) * t;
                    window.first(0, x.clamp(a[0].min(b[0]), a[0].max(b[0])))
                };
                Bits::flip(row, x);
            }
        };
        if run.max[0] + 1.0 < window.origin[0] as f64 {
            // Crossings of a whole chain to the left differ from its chord by an even number.
            let a = self.point(run.points, run.start, shift);
            edge(a, self.point(run.points, run.end, shift), true);
            return;
        }
        for Segment { a, b } in self.segments(run, shift) {
            edge(a, b, false);
        }
    }
    fn segments(&self, run: &Run, shift: f64) -> impl Iterator<Item = Segment> {
        (run.start..run.end).map(move |i| Segment {
            a: self.point(run.points, i, shift),
            b: self.point(run.points, i + 1, shift),
        })
    }
}

struct Segment {
    a: [f64; 2],
    b: [f64; 2],
}
impl Segment {
    fn distance2(&self, p: [f64; 2]) -> f64 {
        let d = [self.b[0] - self.a[0], self.b[1] - self.a[1]];
        let p = [p[0] - self.a[0], p[1] - self.a[1]];
        let length = d[0] * d[0] + d[1] * d[1];
        let t = if length > 0.0 {
            ((p[0] * d[0] + p[1] * d[1]) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let e = [p[0] - d[0] * t, p[1] - d[1] * t];
        e[0] * e[0] + e[1] * e[1]
    }
    /// Visits the points not farther than `reach`.
    fn near(&self, window: Window, reach: f64, mut point: impl FnMut(usize, usize)) {
        let range = |axis: usize| {
            window.first(axis, self.a[axis].min(self.b[axis]) - reach)
                ..window.first(axis, self.a[axis].max(self.b[axis]) + reach + 1.0)
        };
        for z in range(1) {
            for x in range(0) {
                let p = [window.position(0, x), window.position(1, z)];
                if self.distance2(p) <= reach * reach {
                    point(x, z);
                }
            }
        }
    }
}
