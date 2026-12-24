//! OSM objects around an area. Three passes keep only references and the nodes in use.

use crate::osm_source::{Budget, Kind, Member, Source};
use crate::osm_tags::{Form, classify};
use crate::{Error, check, projection::Local};
use engine_terrain_gen::{GEO_MAX_VERTICES, GeoArea, GeoClass, GeoObject, GeoShape, LatLon};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Marks a node without a position in the file.
const MISSING: i64 = -1;
/// The projection is used only this far from the center; larger objects are lost.
const MAX_LONGITUDE: f64 = 60.0;

struct Way {
    id: i64,
    refs: Range<usize>,
    /// `None` for ways that only take part in relations.
    object: Option<(GeoClass, Form)>,
    bounds: Bounds,
}
struct Relation {
    id: i64,
    members: Range<usize>,
    class: GeoClass,
}

/// Bounds of known nodes: latitude, then longitude from the center, in degrees.
#[derive(Clone, Copy)]
struct Bounds {
    min: [f64; 2],
    max: [f64; 2],
    /// There are nodes too far for the projection; they are not in the bounds.
    far: bool,
}
impl Bounds {
    const EMPTY: Self = Self {
        min: [f64::INFINITY; 2],
        max: [f64::NEG_INFINITY; 2],
        far: false,
    };
    fn add(&mut self, p: [f64; 2]) {
        if p[1].abs() > MAX_LONGITUDE {
            self.far = true;
        } else {
            self.join(Self {
                min: p,
                max: p,
                far: false,
            });
        }
    }
    fn join(&mut self, other: Self) {
        self.far |= other.far;
        for i in 0..2 {
            self.min[i] = self.min[i].min(other.min[i]);
            self.max[i] = self.max[i].max(other.max[i]);
        }
    }
    fn is_empty(self) -> bool {
        self.min[0] > self.max[0]
    }
    fn overlaps(self, other: Self) -> bool {
        (0..2).all(|i| self.min[i] <= other.max[i] && self.max[i] >= other.min[i])
    }
}

/// Objects whose bounds overlap the area, and the number of objects lost there.
pub(crate) fn read(
    path: &Path,
    area: &GeoArea,
    memory: usize,
    mut progress: impl FnMut(f32),
    cancel: &AtomicBool,
) -> Result<(Vec<GeoObject>, usize), Error> {
    let mut source = Source::open(path)?;
    let budget = Budget::new(memory);
    let mut tick = |pass: f32, v: f32| {
        progress((pass + v) * 0.3);
        check(cancel)
    };

    let (mut relations, mut members) = (Vec::new(), Vec::new());
    source.pass(Kind::Relation, &budget, &mut |v| tick(0.0, v), &mut |r| {
        if r.tags.get("type") != "multipolygon" {
            return Ok(());
        }
        if let Some((class, _)) = classify(&r.tags, false, true) {
            let start = members.len();
            budget.reserve(&mut members, r.members.len())?;
            members.extend(&r.members);
            let relation = Relation {
                id: r.id,
                members: start..members.len(),
                class,
            };
            budget.push(&mut relations, relation)?;
        }
        Ok(())
    })?;
    let mut shared = budget.list(members.len())?;
    shared.extend(members.iter().map(|m: &Member| m.way));
    shared.sort_unstable();
    shared.dedup();

    let (mut ways, mut refs) = (Vec::new(), Vec::new());
    source.pass(Kind::Way, &budget, &mut |v| tick(1.0, v), &mut |w| {
        let closed = w.refs.len() >= 4 && w.refs.first() == w.refs.last();
        let member = shared.binary_search(&w.id).is_ok();
        // Outlines of multipolygons may repeat the area tags on their open pieces.
        let object = classify(&w.tags, closed, false)
            .filter(|(_, form)| closed || !member || *form != Form::Polygon);
        if member || object.is_some() {
            let start = refs.len();
            budget.reserve(&mut refs, w.refs.len())?;
            refs.extend(&w.refs);
            let way = Way {
                id: w.id,
                refs: start..refs.len(),
                object,
                bounds: Bounds::EMPTY,
            };
            budget.push(&mut ways, way)?;
        }
        Ok(())
    })?;
    budget.free(shared);
    // The result does not depend on the order of elements in the file.
    relations.sort_unstable_by_key(|r| (r.id, r.members.start));
    relations.dedup_by_key(|r| r.id);
    ways.sort_unstable_by_key(|w| (w.id, w.refs.start));
    ways.dedup_by_key(|w| w.id);

    let nodes = read_nodes(&mut source, &budget, &mut refs, &mut |v| tick(2.0, v))?;
    let mut collector = Collector::new(area, &nodes);
    for way in &mut ways {
        for &node in &refs[way.refs.clone()] {
            if node != MISSING {
                way.bounds.add(collector.degrees(node));
            }
        }
    }
    check(cancel)?;
    for way in &ways {
        if let Some((class, form)) = way.object {
            collector.way(class, form, &refs[way.refs.clone()], way.bounds)?;
        }
    }
    for relation in &relations {
        check(cancel)?;
        let members = &mut members[relation.members.clone()];
        // A way listed twice in one role is one piece of the outline.
        members.sort_unstable();
        collector.relation(relation.class, members, &ways, &refs, &budget, cancel)?;
    }
    Ok((collector.objects, collector.skipped))
}

/// Positions of all referenced nodes. References become indices of positions or `MISSING`.
fn read_nodes(
    source: &mut Source,
    budget: &Budget,
    refs: &mut [i64],
    tick: &mut dyn FnMut(f32) -> Result<(), Error>,
) -> Result<Vec<[i32; 2]>, Error> {
    const UNKNOWN: [i32; 2] = [i32::MAX; 2];
    let mut ids = budget.list(refs.len())?;
    ids.extend_from_slice(refs);
    ids.sort_unstable();
    ids.dedup();
    let mut positions = budget.list(ids.len())?;
    positions.resize(ids.len(), UNKNOWN);
    // Files are usually sorted, so the next node is searched near the last one.
    let mut next = 0;
    source.pass(Kind::Node, budget, tick, &mut |node| {
        let after = next == 0 || ids[next - 1] < node.id;
        if !after || ids.get(next).is_some_and(|id| *id < node.id) {
            next = ids.partition_point(|id| *id < node.id);
        }
        if ids.get(next) == Some(&node.id) {
            positions[next] = node.position;
            next += 1;
        }
        Ok(())
    })?;
    for node in refs {
        *node = match ids.binary_search(node) {
            Ok(i) if positions[i] != UNKNOWN => i as i64,
            _ => MISSING,
        };
    }
    budget.free(ids);
    Ok(positions)
}

struct Collector<'a> {
    nodes: &'a [[i32; 2]],
    center: LatLon,
    local: Local,
    half: f32,
    /// Bounds of the area in the same degrees as those of objects.
    area: Bounds,
    vertices: usize,
    objects: Vec<GeoObject>,
    skipped: usize,
}
impl<'a> Collector<'a> {
    fn new(area: &GeoArea, nodes: &'a [[i32; 2]]) -> Self {
        const POINTS: u32 = 16;
        let local = Local::new(area.center);
        let mut bounds = Bounds::EMPTY;
        for i in 0..=POINTS {
            let along = area.size * (f64::from(i) / f64::from(POINTS) - 0.5);
            let edge = area.size * 0.5;
            for p in [[along, -edge], [along, edge], [-edge, along], [edge, along]] {
                let p = local.to_geographic(p);
                bounds.add([p.lat, p.lon - area.center.lon]);
            }
        }
        // Room for the curvature between the points and for the widest line.
        let margin = 0.002 + (bounds.max[0] - bounds.min[0]) * 0.01;
        let lat = bounds.max[0].abs().max(bounds.min[0].abs());
        let margin = [margin, margin / lat.to_radians().cos()];
        for (i, margin) in margin.into_iter().enumerate() {
            bounds.min[i] -= margin;
            bounds.max[i] += margin;
        }
        Self {
            nodes,
            center: area.center,
            local,
            half: (area.size * 0.5) as f32,
            area: bounds,
            vertices: 0,
            objects: Vec::new(),
            skipped: 0,
        }
    }
    /// Latitude and the nearest longitude from the center.
    fn degrees(&self, node: i64) -> [f64; 2] {
        let [lat, lon] = self.nodes[node as usize].map(|v| f64::from(v) / 1e7);
        let lon = lon - self.center.lon;
        [lat, lon - 360.0 * (lon / 360.0).round()]
    }
    /// Depends only on the node, so objects that share it have equal points.
    fn point(&self, node: i64) -> [f32; 2] {
        let [lat, lon] = self.degrees(node);
        let lon = lon + self.center.lon;
        self.local.to_local(LatLon { lat, lon }).map(|v| v as f32)
    }
    /// Whether an object may touch the area; unknown bounds may.
    fn near(&self, bounds: Bounds) -> bool {
        if bounds.is_empty() {
            !bounds.far
        } else {
            bounds.overlaps(self.area)
        }
    }
    fn push(&mut self, points: &mut Vec<[f32; 2]>, node: i64) -> Result<(), Error> {
        let point = self.point(node);
        if points.last() != Some(&point) {
            self.vertices += 1;
            if self.vertices > GEO_MAX_VERTICES {
                return Err(format!(
                    "more than {GEO_MAX_VERTICES} points in the area; reduce it"
                ));
            }
            points.push(point);
        }
        Ok(())
    }
    /// Keeps the object when its exact bounds overlap the area.
    fn add(&mut self, class: GeoClass, shape: GeoShape) {
        let (points, margin, count) = match &shape {
            GeoShape::Polygon(rings) => (rings.as_slice(), 0.0, rings.iter().map(Vec::len).sum()),
            GeoShape::Line { points, width, .. } => {
                (std::slice::from_ref(points), width * 0.5, points.len())
            }
        };
        let limit = self.half + margin;
        let inside = (0..2).all(|axis| {
            let values = || points.iter().flatten().map(|p| p[axis]);
            values().any(|v| v >= -limit) && values().any(|v| v <= limit)
        });
        if inside {
            self.objects.push(GeoObject { class, shape });
        } else {
            self.vertices -= count;
        }
    }

    fn way(
        &mut self,
        class: GeoClass,
        form: Form,
        refs: &[i64],
        bounds: Bounds,
    ) -> Result<(), Error> {
        if !self.near(bounds) {
            return Ok(());
        }
        if bounds.far {
            self.skipped += 1;
            return Ok(());
        }
        match form {
            Form::Polygon => {
                let ring = if refs.len() >= 4 && refs.first() == refs.last() {
                    self.ring(refs.iter().copied())?
                } else {
                    None
                };
                match ring {
                    Some(ring) => self.add(class, GeoShape::Polygon(vec![ring])),
                    None => self.skipped += 1,
                }
            }
            Form::Line { width, bridge } => {
                let mut lost = true;
                for run in refs.split(|node| *node == MISSING) {
                    let mut points = Vec::new();
                    for &node in run {
                        self.push(&mut points, node)?;
                    }
                    if points.len() < 2 {
                        self.vertices -= points.len();
                        continue;
                    }
                    lost = false;
                    let shape = GeoShape::Line {
                        points,
                        width,
                        bridge,
                    };
                    self.add(class, shape);
                }
                self.skipped += usize::from(lost || refs.contains(&MISSING));
            }
        }
        Ok(())
    }

    /// Unclosed points of a closed chain, `None` for missing nodes and rings without an area.
    fn ring(&mut self, nodes: impl Iterator<Item = i64>) -> Result<Option<Vec<[f32; 2]>>, Error> {
        let start = self.vertices;
        let mut points = Vec::new();
        for node in nodes {
            if node == MISSING {
                self.vertices = start;
                return Ok(None);
            }
            self.push(&mut points, node)?;
        }
        while points.len() > 1 && points.first() == points.last() {
            points.pop();
            self.vertices -= 1;
        }
        if points.len() < 3 {
            self.vertices = start;
            return Ok(None);
        }
        Ok(Some(points))
    }

    fn relation(
        &mut self,
        class: GeoClass,
        members: &[Member],
        ways: &[Way],
        refs: &[i64],
        budget: &Budget,
        cancel: &AtomicBool,
    ) -> Result<(), Error> {
        let find = |m: &Member| ways.binary_search_by_key(&m.way, |w| w.id).ok();
        let mut bounds = Bounds::EMPTY;
        for i in members.iter().filter_map(find) {
            bounds.join(ways[i].bounds);
        }
        if !self.near(bounds) {
            return Ok(());
        }
        if bounds.far {
            self.skipped += 1;
            return Ok(());
        }
        let (outer, inner) = members.split_at(members.partition_point(|m| !m.inner));
        let mut broken = false;
        let mut roles = [Vec::new(), Vec::new()];
        for (rings, members) in roles.iter_mut().zip([outer, inner]) {
            let mut pieces: Vec<&[i64]> = budget.list(members.len())?;
            for (i, member) in members.iter().enumerate() {
                if i > 0 && members[i - 1] == *member {
                    continue;
                }
                match find(member).map(|i| &refs[ways[i].refs.clone()]) {
                    Some(piece) if piece.len() >= 2 && !piece.contains(&MISSING) => {
                        pieces.push(piece);
                    }
                    _ => broken = true,
                }
            }
            for chain in chains(&pieces, budget)? {
                let ring = match chain {
                    Some(chain) => self.ring(chain.iter().flat_map(|&(piece, reversed)| {
                        let nodes = pieces[piece as usize];
                        let last = nodes.len() - 1;
                        (0..=last).map(move |i| nodes[if reversed { last - i } else { i }])
                    }))?,
                    None => None,
                };
                match ring {
                    Some(ring) => rings.push(ring),
                    None => broken = true,
                }
            }
            budget.free(pieces);
        }
        let [mut rings, holes] = roles;
        let outer = rings.len();
        for hole in holes {
            check(cancel)?;
            // A hole of a lost ring would become filled.
            if !broken || contains(&rings[..outer], hole[0]) {
                rings.push(hole);
            } else {
                self.vertices -= hole.len();
            }
        }
        self.skipped += usize::from(broken || outer == 0);
        if outer > 0 {
            self.add(class, GeoShape::Polygon(rings));
        } else {
            self.vertices -= rings.iter().map(Vec::len).sum::<usize>();
        }
        Ok(())
    }
}

/// Pieces of a closed chain with their direction, `None` for a chain that does not close.
type Chain = Option<Vec<(u32, bool)>>;

/// Joins pieces by their end nodes. The result depends only on the order of pieces.
fn chains(pieces: &[&[i64]], budget: &Budget) -> Result<Vec<Chain>, Error> {
    let mut ends = budget.list(pieces.len() * 2)?;
    for (i, piece) in pieces.iter().enumerate() {
        let (first, last) = (piece[0], piece[piece.len() - 1]);
        // Closed pieces are rings of their own even when others touch them.
        if first != last {
            ends.extend([(first, i as u32), (last, i as u32)]);
        }
    }
    ends.sort_unstable();
    // Used ends of the node whose entries start at the index.
    let mut passed = budget.list(ends.len())?;
    passed.resize(ends.len(), 0_u32);
    let mut used = vec![false; pieces.len()];
    let mut chains = Vec::new();
    for first in 0..pieces.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut chain = vec![(first as u32, false)];
        let start = pieces[first][0];
        let mut end = pieces[first][pieces[first].len() - 1];
        while end != start {
            let group = ends.partition_point(|(node, _)| *node < end);
            let next = loop {
                let i = group + passed[group] as usize;
                match ends.get(i) {
                    Some(&(node, piece)) if node == end => {
                        passed[group] += 1;
                        if !used[piece as usize] {
                            break Some(piece);
                        }
                    }
                    _ => break None,
                }
            };
            let Some(piece) = next else { break };
            used[piece as usize] = true;
            let nodes = pieces[piece as usize];
            let reversed = nodes[0] != end;
            end = nodes[if reversed { 0 } else { nodes.len() - 1 }];
            chain.push((piece, reversed));
        }
        chains.push((end == start).then_some(chain));
    }
    budget.free(ends);
    budget.free(passed);
    Ok(chains)
}

/// Even-odd test.
fn contains(rings: &[Vec<[f32; 2]>], [x, z]: [f32; 2]) -> bool {
    let mut inside = false;
    for ring in rings {
        let mut a = ring[ring.len() - 1];
        for &b in ring {
            if (a[1] > z) != (b[1] > z)
                && f64::from(x - a[0])
                    < f64::from(b[0] - a[0]) * f64::from(z - a[1]) / f64::from(b[1] - a[1])
            {
                inside = !inside;
            }
            a = b;
        }
    }
    inside
}
