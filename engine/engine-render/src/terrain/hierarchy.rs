//! Selection is local to the resident forest. Levels of data sources and CDLOD
//! levels are distinct: one L4 page supplies CDLOD levels 6..=8.
use super::*;
use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TerrainPageKey {
    pub level: u8,
    /// Tile coordinates, not chunk coordinates.
    pub coord: [i32; 2],
}
pub(crate) use TerrainPageKey as Key;
impl Key {
    pub(crate) fn origin(self) -> [i32; 2] {
        self.coord.map(|c| c << self.level)
    }
    pub(crate) fn at(c: [i32; 2], level: u8) -> Self {
        Self {
            level,
            coord: c.map(|x| x.div_euclid(1 << level)),
        }
    }
    pub(crate) fn children(self, rows: [u16; 16]) -> impl Iterator<Item = Key> {
        let n = 1usize << (self.level - 1);
        (0..4).filter_map(move |i| {
            let x = i % 2;
            let z = i / 2;
            let mask = ((1 << n) - 1) << (x * n);
            rows[z * n..z * n + n]
                .iter()
                .any(|r| r & mask != 0)
                .then_some(Self {
                    level: self.level - 1,
                    coord: [self.coord[0] * 2 + x as i32, self.coord[1] * 2 + z as i32],
                })
        })
    }
    pub(crate) fn validate(self, rows: [u16; 16]) -> Result<(), RenderError> {
        if self.level > 4 || self.coord.iter().any(|c| c.unsigned_abs() > 32767) || rows == [0; 16]
        {
            return Err(invalid_terrain("invalid page key or empty occupancy"));
        }
        let side = 1 << self.level;
        let [x, z] = self.origin();
        for (j, row) in rows.into_iter().enumerate().filter(|(_, r)| *r != 0) {
            if j >= side || u32::from(row) >> side != 0 {
                return Err(invalid_terrain("page occupancy outside key"));
            }
            for col in [row.trailing_zeros(), 15 - row.leading_zeros()] {
                validate_chunk_coord([x + col as i32, z + j as i32])?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Page {
    pub rows: [u16; 16],
    pub range: [i32; 2],
    pub heights: Box<[i32]>,
    pub table: TerrainChunkGpu,
}
pub(crate) type Pages = BTreeMap<Key, Arc<Page>>;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct TerrainCutStats {
    pub visited: usize,
    pub refused: usize,
    pub dropped_roots: usize,
    pub blocks: usize,
    pub full: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Block {
    pub key: Key,
    pub full: bool,
    pub flags: u8,
    pub patch: TerrainPatch,
    pub offset: [u32; 2],
    pub range: usize,
}
impl Block {
    pub(crate) fn packed_lod(self) -> i32 {
        i32::from(self.patch.level)
            | (i32::from(matches!(self.patch.kind, TerrainPatchKind::Quarter(_))) << 8)
            | (i32::from(self.flags) << 9)
    }
}
#[derive(Default)]
pub(crate) struct Cut {
    pub blocks: Vec<Block>,
    pub full: BTreeSet<[i32; 2]>,
    pub refined: BTreeSet<Key>,
    pub stats: TerrainCutStats,
}
type Sources = BTreeMap<Key, bool>;

fn distance(key: Key, view: TerrainView) -> f32 {
    let [x, z] = key.origin();
    node_min_distance(
        x * 256,
        z * 256,
        256 << key.level,
        view,
        view.height_above_terrain,
    )
}

fn select(
    key: Key,
    query: &Query<'_>,
    limit: f32,
    sources: &mut Sources,
    stats: &mut TerrainCutStats,
) {
    stats.visited += 1;
    let d = distance(key, query.view);
    let threshold = query.view.lod_base_distance
        * (4 << key.level) as f32
        * if query.history.contains(&key) {
            1.2
        } else {
            1.
        };
    // A requested full slot may carry grass beyond the geometric LOD threshold.
    let has_full =
        d < query.foliage_distance && query.full.iter().any(|&c| Key::at(c, key.level) == key);
    let refine = (has_full || d < threshold) && d < limit;
    if key.level == 0 {
        sources.insert(key, refine && query.full.contains(&key.coord));
        return;
    }
    let children = || key.children(query.pages[&key].rows);
    if refine && children().all(|k| query.pages.contains_key(&k)) {
        for child in children() {
            select(child, query, limit, sources, stats);
        }
    } else {
        stats.refused += usize::from(d < threshold);
        sources.insert(key, false);
    }
}

// Every retained branch has a root. Its mask remains authoritative even
// while only part of the branch has arrived.
fn live(pages: &Pages, c: [i32; 2]) -> bool {
    pages.get(&Key::at(c, 4)).is_some_and(|root| {
        root.rows[c[1].rem_euclid(16) as usize] & (1 << c[0].rem_euclid(16)) != 0
    })
}

fn owner(sources: &Sources, pages: &Pages, c: [i32; 2]) -> Option<Key> {
    if !live(pages, c) {
        return None;
    }
    (0..=4)
        .map(|l| Key::at(c, l))
        .find(|k| sources.contains_key(k))
}

/// Maximum adjacent source level and the four edge / four corner shader bits.
/// A diagonal can touch the middle of a sparse edge. Check each occupied
/// boundary chunk against the three possible neighbours across that edge.
fn contacts(key: Key, sources: &Sources, pages: &Pages) -> (Option<u8>, u8) {
    let [x, z] = key.origin();
    let n = 1 << key.level;
    let full = sources[&key];
    let mut level = None;
    let mut bits = 0;
    for i in 0..n {
        for (edge, inner, delta, corners) in [
            (0, [x, z + i], [-1, 0], [4, 6]),
            (1, [x + n - 1, z + i], [1, 0], [5, 7]),
            (2, [x + i, z], [0, -1], [4, 5]),
            (3, [x + i, z + n - 1], [0, 1], [6, 7]),
        ] {
            if !live(pages, inner) {
                continue;
            }
            for offset in -1..=1 {
                let mut c = [inner[0] + delta[0], inner[1] + delta[1]];
                c[usize::from(edge < 2)] += offset;
                let Some(other) = owner(sources, pages, c) else {
                    continue;
                };
                if other.level <= key.level && (!full || sources[&other]) {
                    continue;
                }
                level = level.max(Some(other.level));
                if (0..n).contains(&(i + offset)) {
                    bits |= 1 << edge;
                }
                if i == 0 && offset <= 0 {
                    bits |= 1 << corners[0];
                }
                if i == n - 1 && offset >= 0 {
                    bits |= 1 << corners[1];
                }
            }
        }
    }
    (level, bits)
}

fn prune(key: Key, sources: &mut Sources) {
    if sources.remove(&key).is_none() && key.level > 0 {
        for child in key.children([u16::MAX; 16]) {
            prune(child, sources);
        }
    }
}

fn balance(sources: &mut Sources, pages: &Pages) {
    // Revisit the frontier after every wave. A forced ancestor may touch a
    // previously balanced finer tile on the opposite side.
    let mut queue: VecDeque<_> = sources.keys().copied().collect();
    while let Some(key) = queue.pop_front() {
        if !sources.contains_key(&key) {
            continue;
        }
        let Some(level) = contacts(key, sources, pages).0 else {
            continue;
        };
        if level <= key.level + 1 && !(sources[&key] && level > 0) {
            continue;
        }
        let parent = Key::at(key.origin(), level - 1);
        prune(parent, sources);
        sources.insert(parent, false);
        queue.push_back(parent);
        let [x, z] = parent.origin();
        let n = 1 << parent.level;
        for i in -1..=n {
            for c in [
                [x - 1, z + i],
                [x + n, z + i],
                [x + i, z - 1],
                [x + i, z + n],
            ] {
                if let Some(k) = owner(sources, pages, c) {
                    queue.push_back(k);
                }
            }
        }
    }
}

// A patch can straddle several chunks. Only the live intervals of its
// common edge participate in splitting and edge modes.
fn live_edge(
    pages: &Pages,
    p: TerrainPatch,
    edge: TerrainEdge,
    start: i32,
    end: i32,
) -> impl Iterator<Item = (i32, i32)> + '_ {
    let (axis, fixed) = match edge {
        TerrainEdge::West => (0, p.x0),
        TerrainEdge::East => (0, p.x1()),
        TerrainEdge::North => (1, p.z0),
        TerrainEdge::South => (1, p.z1()),
    };
    (start.div_euclid(256)..=(end - 1).div_euclid(256)).filter_map(move |i| {
        let mut c = [i; 2];
        c[axis] = (fixed - 1).div_euclid(256);
        if !live(pages, c) {
            return None;
        }
        c[axis] = fixed.div_euclid(256);
        live(pages, c).then_some((start.max(i * 256), end.min((i + 1) * 256)))
    })
}

type Address = (u8, i32, i32);
type Patches = BTreeMap<Address, (Key, TerrainPatch)>;
fn address(p: TerrainPatch) -> Address {
    // A quarter occupies half the width at the same vertex spacing.
    ((p.side / 16).ilog2() as u8, p.x0, p.z0)
}
fn sides(p: TerrainPatch) -> [[i32; 2]; 4] {
    [
        [p.x0 - 1, p.z0],
        [p.x1(), p.z0],
        [p.x0, p.z0 - 1],
        [p.x0, p.z1()],
    ]
}
fn across(patches: &Patches, p: TerrainPatch, c: [i32; 2]) -> Option<Address> {
    (address(p).0..=8).find_map(|l| {
        let n = 16 << l;
        let a = (l, c[0].div_euclid(n) * n, c[1].div_euclid(n) * n);
        patches.contains_key(&a).then_some(a)
    })
}
fn split(p: TerrainPatch) -> [TerrainPatch; 4] {
    let side = p.side / 2;
    std::array::from_fn(|i| TerrainPatch {
        level: p.level - 1,
        kind: match p.kind {
            TerrainPatchKind::Full => TerrainPatchKind::Full,
            TerrainPatchKind::Quarter(_) => TerrainPatchKind::Quarter(i as u8),
        },
        side,
        x0: p.x0 + (i % 2) as i32 * side as i32,
        z0: p.z0 + (i / 2) as i32 * side as i32,
        ..p
    })
}

fn patches(
    sources: &Sources,
    pages: &Pages,
    view: TerrainView,
    cap: usize,
    coarse: bool,
) -> Option<Patches> {
    let mut out = Patches::new();
    for (&key, &full) in sources {
        let [x, z] = key.origin();
        let mut stack = vec![TerrainPatch {
            kind: TerrainPatchKind::Full,
            level: key.level + 4,
            coord: [x, z],
            x0: x * 256,
            z0: z * 256,
            side: 256 << key.level,
            edge_modes: 0,
        }];
        let lod = TerrainChunkLod::new([x, z], |c| {
            owner(sources, pages, c).is_some_and(|k| !sources[&k])
        });
        while let Some(p) = stack.pop() {
            let min = if full {
                lod.min_level([p.x0, p.z0], p.side)
            } else {
                key.level + 2
            };
            if !coarse
                && p.level > min
                && node_min_distance(p.x0, p.z0, p.side, view, view.height_above_terrain)
                    < view.lod_base_distance * (1 << (p.level - 1)) as f32
            {
                for (quadrant, mut child) in split(p).into_iter().enumerate() {
                    if node_min_distance(
                        child.x0,
                        child.z0,
                        child.side,
                        view,
                        view.height_above_terrain,
                    ) >= view.lod_base_distance * (1 << child.level) as f32
                    {
                        child.kind = TerrainPatchKind::Quarter(quadrant as u8);
                        child.level = p.level;
                        if out.len() >= cap {
                            return None;
                        }
                        out.insert(address(child), (key, child));
                    } else {
                        stack.push(child);
                    }
                }
            } else {
                if out.len() >= cap {
                    return None;
                }
                out.insert(address(p), (key, p));
            }
        }
    }
    // Only a finer patch needs to discover a split. Probe at the integer
    // exterior cell, then ascend the aligned grid instead of scanning leaves.
    let mut queue: VecDeque<_> = out.keys().copied().collect();
    while let Some(a) = queue.pop_front() {
        let Some(&(_, p)) = out.get(&a) else { continue };
        for c in sides(p) {
            if let Some(b) = across(&out, p, c)
                && out[&b].1.level > p.level + 1
                && let Some((ea, _, start, end)) = edge_overlap(p, out[&b].1)
                && live_edge(pages, p, ea, start, end).next().is_some()
            {
                if out.len() + 3 > cap {
                    return None;
                }
                let (key, big) = out.remove(&b)?;
                for child in split(big) {
                    out.insert(address(child), (key, child));
                    queue.push_back(address(child));
                }
                queue.push_back(a);
            }
        }
    }
    for a in out.keys().copied().collect::<Vec<_>>() {
        let (_, p) = out[&a];
        for c in sides(p) {
            let Some(b) = across(&out, p, c) else {
                continue;
            };
            if out[&b].1.level <= p.level {
                continue;
            }
            let (_, other) = out[&b];
            let (ea, eb, start, end) = edge_overlap(p, other)?;
            for (start, end) in live_edge(pages, p, ea, start, end) {
                for (addr, edge, mode) in [
                    (a, ea, TerrainEdgeMode::Larger),
                    (b, eb, TerrainEdgeMode::Smaller),
                ] {
                    let patch = &mut out.get_mut(&addr)?.1;
                    for segment in 0..patch.edge_segment_count() {
                        if segment_overlaps(*patch, edge, segment, start, end) {
                            set_edge_mode(patch, edge, segment, mode);
                        }
                    }
                }
            }
        }
    }
    Some(out)
}

/// A block uses the original patch's grid and morph. A mixed block is split
/// until its entire footprint is either live or absent (one cell at LOD 8).
fn blocks(block: Block, rows: [u16; 16], out: &mut Vec<Block>, cap: usize) -> Option<()> {
    let [x, z] = block.key.origin();
    let p = block.patch;
    let [dx, dz] = block.offset;
    let n = 16 >> block.range;
    let col = (p.x0 - x * 256) as usize + ((dx as usize) << p.level);
    let row = (p.z0 - z * 256) as usize + ((dz as usize) << p.level);
    let width = n << p.level;
    let mask = (((1u32 << ((col + width).div_ceil(256) - col / 256)) - 1) << (col / 256)) as u16;
    let slice = &rows[row / 256..(row + width).div_ceil(256)];
    if slice.iter().all(|r| r & mask == 0) {
        return Some(());
    }
    if slice.iter().all(|r| r & mask == mask) {
        if out.len() >= cap {
            return None;
        }
        out.push(block);
    } else {
        debug_assert!(n > 1);
        for i in 0..4 {
            let h = (n / 2) as u32;
            blocks(
                Block {
                    offset: [dx + i % 2 * h, dz + i / 2 * h],
                    range: block.range + 1,
                    ..block
                },
                rows,
                out,
                cap,
            )?;
        }
    }
    Some(())
}

pub(crate) struct Query<'a> {
    pub pages: &'a Pages,
    pub full: &'a BTreeSet<[i32; 2]>,
    pub foliage_distance: f32,
    pub view: TerrainView,
    pub history: &'a BTreeSet<Key>,
    pub cap: usize,
}
pub(crate) fn cut(query: Query<'_>) -> Cut {
    let mut roots: Vec<_> = query
        .pages
        .keys()
        .copied()
        .filter(|k| k.level == 4)
        .collect();
    roots.sort_by(|&a, &b| distance(a, query.view).total_cmp(&distance(b, query.view)));
    let mut stats = TerrainCutStats::default();
    let mut count = roots.len();
    // The last attempt uses only roots. Sparse roots still cost up to 128
    // records, so reserve their exact cost in nearest-first order.
    for scale in [f32::INFINITY, 32., 8., 2., 0.] {
        stats.refused = 0;
        let mut sources = Sources::new();
        let mut remaining = query.cap;
        for &key in &roots {
            if scale == 0. {
                let mut probe = Vec::new();
                let [x, z] = key.origin();
                let patch = TerrainPatch {
                    coord: [x, z],
                    x0: x * 256,
                    z0: z * 256,
                    level: 8,
                    kind: TerrainPatchKind::Full,
                    side: 4096,
                    edge_modes: 0,
                };
                if blocks(
                    Block {
                        key,
                        full: false,
                        flags: 0,
                        patch,
                        range: 0,
                        offset: [0; 2],
                    },
                    query.pages[&key].rows,
                    &mut probe,
                    remaining,
                )
                .is_none()
                {
                    break;
                }
                remaining -= probe.len();
            }
            select(
                key,
                &query,
                query.view.lod_base_distance * scale,
                &mut sources,
                &mut stats,
            );
        }
        balance(&mut sources, query.pages);
        if scale == 0. {
            count = sources.len();
        }
        let Some(patches) = patches(&sources, query.pages, query.view, query.cap, scale == 0.)
        else {
            continue;
        };
        let mut cut = Cut::default();
        let meta: BTreeMap<_, _> = sources
            .keys()
            .map(|&k| (k, contacts(k, &sources, query.pages).1))
            .collect();
        for (&key, &full) in &sources {
            if full {
                cut.full.insert(key.coord);
                cut.refined.insert(key);
            }
            for level in key.level + 1..=4 {
                cut.refined.insert(Key::at(key.origin(), level));
            }
        }
        if patches.into_values().any(|(key, patch)| {
            let block = Block {
                key,
                full: sources[&key],
                flags: meta[&key],
                patch,
                range: usize::from(matches!(patch.kind, TerrainPatchKind::Quarter(_))),
                offset: [0; 2],
            };
            blocks(block, query.pages[&key].rows, &mut cut.blocks, query.cap).is_none()
        }) {
            continue;
        }
        stats.blocks = cut.blocks.len();
        stats.full = cut.full.len();
        stats.dropped_roots = roots.len() - count;
        cut.stats = stats;
        return cut;
    }
    unreachable!("empty cut always fits")
}

#[cfg(test)]
mod tests;
