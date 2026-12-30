use super::*;
use engine_physics::{
    BodyChange, BodyHandle, PhysicsSceneSync, WorldBounds, query::TerrainBodyDemand,
};
use engine_terrain::{CHUNK_CELLS, SurfacePoint};
use glam::DVec3;

/// Script samples are independent of height and collision layers. Start
/// with the canonical owner (including an occupied edge next to a hole).
pub(super) fn near(
    source: &Source,
    origin: ExactPosition,
    point: DVec3,
    margin: f64,
    mut visit: impl FnMut(ChunkCoord, bool) -> bool,
) {
    let desc = source.desc();
    let at = origin.to_meters();
    let owner = SurfacePoint::locate_exact(
        at.to_array(),
        point.x,
        point.z,
        desc.cell_size,
        desc.height_step,
        |c| source.coverage.contains(c),
    )
    .map(|s| s.coord());
    if owner.is_some_and(|c| visit(c, true)) || margin == 0. {
        return;
    }
    let radius = margin.min(CHUNK_CELLS as f64 * desc.cell_size * 2.);
    let query = WorldBounds {
        min: DVec3::new(point.x - radius, f64::NEG_INFINITY, point.z - radius),
        max: DVec3::new(point.x + radius, f64::INFINITY, point.z + radius),
    };
    let mut nearby = Vec::new();
    source.index.visit(origin, query, |c, b| {
        if Some(c) != owner {
            let b = b.translated(origin);
            let d = point - point.clamp(b.min, b.max);
            nearby.push((d.x * d.x + d.z * d.z, c));
        }
        false
    });
    nearby.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, c) in nearby {
        if visit(c, false) {
            break;
        }
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub shapes: BTreeSet<Key>,
    pub trim: BTreeSet<BodyHandle>,
    pub partial: BTreeSet<Key>,
    pub complete: BTreeSet<Key>,
    cached: BTreeSet<Key>,
    pub samples: BTreeSet<Key>,
    pub order: Vec<Key>,
    pub overflow: bool,
    pub mandatory_end: usize,
    pub centers_end: usize,
    free: usize,
}

impl Plan {
    fn sample(&mut self, k: Key) {
        if self.samples.len() < SAMPLES
            && self.samples.insert(k)
            && (!self.shapes.contains(&k) || self.cached.contains(&k))
        {
            self.order.push(k);
        }
    }
    fn shape(&mut self, k: Key, copies: usize) -> bool {
        if copies == 0 || self.shapes.contains(&k) {
            return true;
        }
        if self.free < copies {
            return false;
        }
        self.free -= copies;
        self.shapes.insert(k);
        if !self.samples.contains(&k) && !self.cached.contains(&k) {
            self.order.push(k);
        }
        true
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan(
    sources: &[Arc<Source>],
    sync: &PhysicsSceneSync,
    world: &World,
    changes: &[BodyChange],
    moving: &[TerrainBodyDemand],
    observers: &[(u32, engine_scene::WorldPosition)],
    resident: &BTreeSet<Key>,
    failed: &BTreeSet<Key>,
) -> Plan {
    let mut plan = Plan {
        free: capacity(sync.bindings().len()),
        ..Default::default()
    };
    // Script startup and update may both stage inserts before this step.
    // Only rank live bindings (at most 4096), and only if the final ordinary
    // count has reduced the available capacity below their combined cost.
    let excess = sync
        .terrain_bindings()
        .values()
        .map(Vec::len)
        .sum::<usize>()
        .saturating_sub(plan.free);
    let mut candidates = Vec::new();
    let mut added = BTreeSet::new();
    if excess > 0 {
        for change in changes {
            if let BodyChange::Insert { handle, .. } = change {
                added.insert(*handle);
            }
        }
    }
    let mut instances = vec![BTreeMap::new(); sources.len()];
    let mut copies = vec![0usize; sources.len()];
    let mut installed = BTreeMap::<Key, usize>::new();
    for o in world.objects() {
        let Some(t) = &o.terrain else { continue };
        let Ok(i) = sources.binary_search_by(|s| s.path().cmp(t.terrain.as_str())) else {
            continue;
        };
        if world.active_in_hierarchy(o.handle) != Some(true) {
            continue;
        }
        let Some(origin) = world.current_exact_world_position(o.handle) else {
            continue;
        };
        let mut layer = 0;
        if let Some(chunks) = sync.terrain_bindings().get(&o.handle) {
            copies[i] += 1;
            layer = 1u32 << o.layer;
            for &(c, body) in chunks {
                *installed.entry((i, c)).or_default() += 1;
                if excess > 0 {
                    let bounds = sources[i].revisions[&c]
                        .field
                        .bounds
                        .translated(origin.into());
                    let needed = moving
                        .iter()
                        .any(|d| d.motion.mask & layer != 0 && bounds.overlaps(d.motion.bounds));
                    candidates.push((
                        !added.contains(&body),
                        needed,
                        std::cmp::Reverse(body),
                        (i, c),
                    ));
                }
            }
        }
        // Count every binding but query coincident placements just once.
        let (sector, offset) = origin.parts();
        instances[i]
            .entry((sector, offset.map(f32::to_bits)))
            .or_insert((ExactPosition::from(origin), 0u32))
            .1 |= layer;
    }

    if excess > 0 {
        // Undo new bindings first, then idle copies, then the newest live
        // support if unavoidable. Keep the shared field for remaining copies.
        candidates.sort_unstable();
        for (_, _, std::cmp::Reverse(body), key) in candidates.into_iter().take(excess) {
            plan.trim.insert(body);
            *installed.get_mut(&key).unwrap() -= 1;
        }
        installed.retain(|_, count| *count != 0);
    }

    // Protect installed supports before admitting new sweeps. Counting
    // distinct coordinates after XYZ filtering bounds even a world-wide cast.
    let mut required = BTreeSet::new();
    for (i, source) in sources.iter().enumerate() {
        if copies[i] == 0 {
            continue;
        }
        let limit = capacity(sync.bindings().len()) / copies[i];
        let mut local = BTreeSet::new();
        'placements: for &(origin, layer) in instances[i].values() {
            for m in moving
                .iter()
                .map(|d| &d.motion)
                .filter(|m| m.mask & layer != 0)
            {
                if source.index.visit(origin, m.bounds, |c, _| {
                    if !failed.contains(&(i, c)) {
                        local.insert(c);
                    }
                    local.len() > limit
                }) {
                    plan.overflow = true;
                    break 'placements;
                }
            }
        }
        // If the search was truncated, also check the bounded live set.
        for (&(path, c), &count) in installed
            .range((i, ChunkCoord::new(i32::MIN, i32::MIN))..)
            .take_while(|(k, _)| k.0 == i)
        {
            plan.cached.insert((i, c));
            if count == copies[i] {
                plan.complete.insert((i, c));
            }
            let live = local.contains(&c)
                || (plan.overflow
                    && instances[path].values().any(|&(origin, layer)| {
                        let b = source.revisions[&c].field.bounds.translated(origin);
                        moving
                            .iter()
                            .any(|d| d.motion.mask & layer != 0 && b.overlaps(d.motion.bounds))
                    }));
            if live && count <= plan.free {
                plan.free -= count;
                if count == copies[i] {
                    plan.shapes.insert((i, c));
                } else {
                    plan.partial.insert((i, c));
                }
            }
        }
        // Round-robin across paths. Keep at most a scene's worth of
        // candidates even if many independent sweeps span entire maps.
        for (rank, c) in local.into_iter().enumerate() {
            required.insert((rank, (i, c)));
            if required.len() > MAX_TERRAIN_BODIES {
                required.pop_last();
                plan.overflow = true;
            }
        }
    }
    for (_, k) in required {
        if plan.partial.contains(&k) {
            let extra = copies[k.0] - installed[&k];
            if extra <= plan.free {
                plan.free -= extra;
                plan.partial.remove(&k);
                plan.shapes.insert(k);
            } else {
                plan.overflow = true;
            }
        } else if !plan.shape(k, copies[k.0]) {
            plan.overflow = true;
        }
    }

    // Shapes already present in the cache (including partial bindings)
    // never spend a slot ahead of a missing mandatory support.
    plan.mandatory_end = plan.order.len();
    let mut centers = Groups::default();
    let mut neighbors = Groups::default();
    for (i, source) in sources.iter().enumerate() {
        let side = source.desc().cell_size * CHUNK_CELLS as f64;
        for &(origin, _) in instances[i].values() {
            let mut collect = |peer, point: DVec3| {
                near(source, origin, point, side + 32., |c, owner| {
                    let key = (i, c);
                    if failed.contains(&key) {
                        return false;
                    }
                    if owner {
                        centers.add(peer, key);
                    } else {
                        let b = source.revisions[&c].field.bounds.translated(origin);
                        let d = point - point.clamp(b.min, b.max);
                        let keep = if resident.contains(&key) || installed.contains_key(&key) {
                            32.
                        } else {
                            0.
                        };
                        if d.x.abs().max(d.z.abs()) <= side + keep {
                            neighbors.add(peer, key);
                        }
                    }
                    false
                });
            };
            for &(peer, p) in observers {
                collect(peer, DVec3::from_array(p.to_meters()));
            }
            for m in moving {
                collect(0, m.current.center());
            }
        }
    }
    centers.admit(&mut plan, &copies);
    plan.centers_end = plan.order.len();
    if !plan.overflow {
        for (i, source) in sources.iter().enumerate() {
            if copies[i] == 0 {
                continue;
            }
            'placements: for &(origin, layer) in instances[i].values() {
                for m in moving.iter().filter(|m| m.motion.mask & layer != 0) {
                    if plan.free < copies[i] {
                        break 'placements;
                    }
                    source.index.visit(
                        origin,
                        m.current.swept(m.motion.velocity).expanded(32.),
                        |c, _| {
                            if !failed.contains(&(i, c)) {
                                plan.shape((i, c), copies[i]);
                            }
                            plan.free < copies[i]
                        },
                    );
                }
            }
        }
    }
    neighbors.admit(&mut plan, &copies);
    plan
}

// Choose a stable window, one coordinate per peer each round, rotating the
// first path between peers. A full window must not churn on an unchanged tick.
#[derive(Default)]
pub(super) struct Groups(BTreeMap<u32, BTreeMap<usize, Vec<Key>>>);
impl Groups {
    pub(super) fn add(&mut self, peer: u32, k: Key) {
        let keys = self.0.entry(peer).or_default().entry(k.0).or_default();
        if keys.len() < SAMPLES && !keys.contains(&k) {
            keys.push(k);
        }
    }

    pub(super) fn admit(self, plan: &mut Plan, copies: &[usize]) {
        let mut queues = Vec::new();
        for (offset, (peer, paths)) in self.0.into_iter().enumerate() {
            let mut paths = paths.into_values().collect::<Vec<_>>();
            let first = offset % paths.len();
            paths.rotate_left(first);
            let rounds = paths.iter().map(Vec::len).max().unwrap_or_default();
            let mut queue = std::collections::VecDeque::new();
            for rank in 0..rounds {
                queue.extend(paths.iter().filter_map(|path| path.get(rank).copied()));
            }
            queues.push((peer, queue));
        }
        while !queues.is_empty() {
            queues.retain_mut(|(peer, queue)| {
                if let Some(k) = queue.pop_front() {
                    plan.sample(k);
                    if !plan.overflow && *peer != 0 && !plan.shapes.contains(&k) {
                        plan.shape(k, copies[k.0]);
                    }
                }
                !queue.is_empty()
            });
        }
    }
}
