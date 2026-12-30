//! Continuous collision detection within one fixed step.
use super::*;
use crate::{
    DistanceResult,
    narrow::{MAX_MESH_CANDIDATES, convex_triangle_distance, single_contact},
    triangles::Triangles,
};
use engine_scene::CcdMode;

const MAX_IMPACTS: usize = 8;
const EPS: f32 = 1.0e-5;
struct Motion<'a> {
    body: &'a Body,
    linear_velocity: Vec3,
    angular_velocity: Vec3,
    radius: f32,
    threshold: f32,
    bounds: WorldBounds,
}

impl<'a> Motion<'a> {
    fn new(body: &'a Body, dt: f32) -> Result<Self, GeometryError> {
        let local = body.collider.shape.local_aabb()?;
        let offset = body.collider.offset - body.center_of_mass_local;
        let radius = if matches!(body.collider.shape, Shape::Sphere { .. }) {
            offset.length()
        } else {
            ((local.center() + offset).abs() + local.half_extents()).length()
        };
        let start = match body.aabb {
            Some(bounds) => bounds,
            None => body.collider_aabb()?,
        };
        let (linear_velocity, angular_velocity) = if body.held {
            (Vec3::ZERO, Vec3::ZERO)
        } else {
            (body.linear_velocity, body.angular_velocity)
        };
        let delta = linear_velocity * dt;
        let turn = (angular_velocity.length() * dt).min(2.) * radius;
        if !(delta.is_finite() && turn.is_finite()) {
            return Err(GeometryError::NonFiniteInput);
        }
        let bounds = start.swept(delta).expanded(turn + CCD_SKIN);
        Ok(Self {
            body,
            linear_velocity,
            angular_velocity,
            radius,
            threshold: local.half_extents().min_element() * CCD_MOTION_FRACTION,
            bounds,
        })
    }
    fn angular_speed(&self) -> f32 {
        self.radius * self.angular_velocity.length()
    }
    fn relative_speed(&self, other: &Self) -> f32 {
        (self.linear_velocity - other.linear_velocity).length()
            + self.angular_speed()
            + other.angular_speed()
    }
    // For every point within radius r, n·(ω×p) is bounded by r|n×ω|.
    fn angular_bound(&self, normal: Vec3) -> f32 {
        self.radius * self.angular_velocity.cross(normal).length()
    }
    fn initiates(&self, path: f32) -> bool {
        self.body.is_movable()
            && match self.body.ccd {
                CcdMode::Off => false,
                CcdMode::On => path > 0.,
                CcdMode::Auto => path > self.threshold,
            }
    }
    /// Поза коллайдера через `t` относительно опоры.
    fn pose(&self, t: f32, origin: ExactPosition) -> Pose {
        let b = self.body;
        b.predicted_pose(t).offset(b.collider.offset).local(origin)
    }
    fn mesh(&self) -> Option<Triangles<'_>> {
        match &self.body.collider.shape {
            Shape::TriMesh(m) => Some(Triangles::Mesh(m)),
            Shape::HeightField(f) => Some(Triangles::HeightField(f)),
            _ => None,
        }
    }
}

struct Sweep<'a> {
    /// Опора поз и точек контакта.
    origin: ExactPosition,
    a: &'a Motion<'a>,
    b: &'a Motion<'a>,
    triangle: Option<[Vec3; 3]>,
}
impl Sweep<'_> {
    fn distance(&self, t: f32) -> Result<DistanceResult, QueryError> {
        let a = self.a.pose(t, self.origin);
        let b = self.b.pose(t, self.origin);
        let shape = &self.a.body.collider.shape;
        if let Some(vertices) = self.triangle {
            let world = vertices.map(|v| b.position + b.rotation * v);
            let mut d = convex_triangle_distance(shape, a, world)?;
            if d.distance <= CCD_SKIN + EPS {
                let n = (world[1] - world[0])
                    .cross(world[2] - world[0])
                    .normalize_or_zero();
                if d.distance == 0. || n.dot(d.normal).abs() > 0.99 {
                    d.normal = if n.dot(a.position - world[0]) > 0. {
                        -n
                    } else {
                        n
                    };
                }
            }
            Ok(d)
        } else {
            let other = &self.b.body.collider.shape;
            let mut d = crate::distance(shape, a, other, b)?;
            // At overlap GJK only knows a center direction. Use the actual
            // contact normal so sliding along a wide floor stays tangential.
            if d.distance == 0.
                && !self.a.body.collider.trigger
                && !self.b.body.collider.trigger
                && let Some(m) = collide(shape, a, other, b)?
                && let Some(c) = m.contacts.first()
            {
                d.normal = m.normal;
                d.point_a = c.point_a;
                d.point_b = c.point_b;
            }
            Ok(d)
        }
    }

    fn depth(&self, t: f32) -> Result<f32, QueryError> {
        let a = self.a.pose(t, self.origin);
        let b = self.b.pose(t, self.origin);
        let shape = &self.a.body.collider.shape;
        if let Some(vertices) = self.triangle {
            return Ok(crate::narrow::triangle_depth(
                shape,
                a,
                vertices.map(|v| b.position + b.rotation * v),
            )?);
        }
        Ok(
            collide(shape, a, &self.b.body.collider.shape, b)?.map_or(0., |m| {
                m.contacts
                    .iter()
                    .map(|c| c.penetration)
                    .fold(0.0_f32, f32::max)
            }),
        )
    }

    fn approaching(&self, t: f32, d: DistanceResult) -> bool {
        let velocity = |m: &Motion<'_>, point: Vec3| {
            m.linear_velocity
                + m.angular_velocity.cross(
                    point
                        - m.body.center_of_mass_world().local(self.origin)
                        - m.linear_velocity * t,
                )
        };
        (velocity(self.a, d.point_a) - velocity(self.b, d.point_b)).dot(d.normal) > EPS
    }

    // The distance to separation bounds travel from inside as well. Probe
    // across the boundary only within EPS, then bisect every transition.
    fn rotating_intervals(
        &self,
        dt: f32,
        intervals: &mut Vec<(f32, f32)>,
    ) -> Result<(), QueryError> {
        let speed = self.a.relative_speed(self.b);
        let mut t = 0.;
        let mut distance = self.distance(t)?.distance;
        let mut enter = (distance <= EPS).then_some(t);
        for _ in 0..4096 {
            let clearance = if distance == 0. {
                self.depth(t)? + EPS
            } else {
                (distance - EPS).abs()
            };
            let next = (t + clearance.max(EPS) / speed).min(dt);
            if next <= t {
                return Err(QueryError::ShapeCastIterationLimit);
            }
            distance = self.distance(next)?.distance;
            let inside = distance <= EPS;
            if inside != enter.is_some() {
                let (mut lo, mut hi) = (t, next);
                for _ in 0..20 {
                    let mid = lo + (hi - lo) * 0.5;
                    if mid == lo || mid == hi {
                        break;
                    }
                    if (self.distance(mid)?.distance <= EPS) == inside {
                        hi = mid
                    } else {
                        lo = mid
                    }
                }
                if let Some(start) = enter.take() {
                    intervals.push((start, hi));
                } else {
                    enter = Some(hi);
                }
            }
            t = next;
            if t == dt {
                if let Some(start) = enter
                    && start < dt
                {
                    intervals.push((start, dt));
                }
                return Ok(());
            }
        }
        Err(QueryError::ShapeCastIterationLimit)
    }

    // Project translation on the separating axis. The angular bound covers
    // every support point, including a collider offset from the mass center.
    fn first(
        &self,
        start: f32,
        end: f32,
        trigger: bool,
    ) -> Result<Option<(f32, DistanceResult)>, QueryError> {
        let sign = (end - start).signum();
        let v = (self.a.linear_velocity - self.b.linear_velocity) * sign;
        let angular = self.a.angular_speed() + self.b.angular_speed();
        let skin = if trigger { 0. } else { CCD_SKIN };
        let mut t = start;
        let mut previous = t;
        for _ in 0..512 {
            let d = self.distance(t)?;
            if !d.distance.is_finite() || !d.normal.is_finite() {
                return Err(QueryError::InvalidCast);
            }
            let remaining = (end - t) * sign;
            let closing =
                v.dot(d.normal) + self.a.angular_bound(d.normal) + self.b.angular_bound(d.normal);
            let step = if d.distance <= skin + EPS {
                if trigger || start == end {
                    return Ok(Some((t, d)));
                }
                if self.approaching(t, d) {
                    if angular == 0. {
                        return Ok(Some((t, d)));
                    }
                    let (mut lo, mut hi) = (previous, t);
                    for _ in 0..20 {
                        let mid = lo + (hi - lo) * 0.5;
                        if mid == lo || mid == hi {
                            break;
                        }
                        let probe = self.distance(mid)?;
                        if probe.distance <= skin + EPS && self.approaching(mid, probe) {
                            hi = mid
                        } else {
                            lo = mid
                        }
                    }
                    return Ok(Some((hi, self.distance(hi)?)));
                }
                if angular == 0. || closing * remaining <= EPS {
                    return Ok(None);
                }
                // A separating witness may become closing before the end of the
                // turn. Never cross the physical surface by more than EPS.
                let clearance = if d.distance == 0. {
                    self.depth(t)?
                } else {
                    d.distance
                };
                clearance.max(EPS) / self.a.relative_speed(self.b)
            } else {
                if closing <= 0. {
                    return Ok(None);
                }
                (d.distance - skin) / closing
            };
            if step > remaining || remaining <= 0. {
                return Ok(None);
            }
            let next = t + step * sign;
            if next == t {
                return Err(QueryError::ShapeCastIterationLimit);
            }
            previous = t;
            t = next;
        }
        Err(QueryError::ShapeCastIterationLimit)
    }
}

#[derive(Default)]
struct Segment {
    /// Время, контакт и опора, от которой отсчитаны его точки.
    hits: BTreeMap<(PairKey, u32), (f32, DistanceResult, ExactPosition)>,
    blocked: HashSet<BodyHandle>,
    dependencies: Vec<(BodyHandle, BodyHandle)>,
    triggers: Vec<(f32, bool, PairKey)>,
}

impl Segment {
    // For each axis count candidate intervals intersecting this projection.
    // A processed item needs only the tail. A target needs only initiators.
    // Sorting the endpoints keeps this bounded even for a dense cut.
    fn block_unchecked(&mut self, items: &[BroadItem], output: &BroadPhaseOutput) {
        let mut possible = vec![true; items.len()];
        for axis in 0..3 {
            for tail in [false, true] {
                for paired in [false, true] {
                    let eligible = |i: usize| {
                        (!tail || !output.pair_compared(i, i)) && (!paired || items[i].paired)
                    };
                    let mut starts = Vec::new();
                    let mut ends = Vec::new();
                    for (i, item) in items.iter().enumerate() {
                        if eligible(i) {
                            starts.push(item.bounds.min[axis]);
                            ends.push(item.bounds.max[axis]);
                        }
                    }
                    starts.sort_by(f64::total_cmp);
                    ends.sort_by(f64::total_cmp);
                    for (i, item) in items.iter().enumerate() {
                        if output.pair_compared(i, i) != tail || item.paired == paired {
                            continue;
                        }
                        let count = starts.partition_point(|v| *v <= item.bounds.max[axis])
                            - ends.partition_point(|v| *v < item.bounds.min[axis]);
                        possible[i] &= count > usize::from(eligible(i));
                    }
                }
            }
        }
        for (item, unknown) in items.iter().zip(possible) {
            if unknown {
                self.blocked.insert(BodyHandle(item.key));
            }
        }
    }

    fn expand_blocked(&mut self, world: &PhysicsWorld) {
        // Static scenery cannot move and must not join otherwise separate islands.
        let movable = |h: &BodyHandle| {
            let b = &world.bodies[h];
            b.is_movable()
                || (b.kind == BodyKind::Kinematic
                    && (b.linear_velocity != Vec3::ZERO || b.angular_velocity != Vec3::ZERO))
        };
        self.blocked.retain(movable);
        for (key, pair) in &world.active_pairs {
            if pair.kind == PairKind::Collision {
                self.dependencies
                    .push((BodyHandle(key.first), BodyHandle(key.second)));
            }
        }
        for joint in world.joints.values() {
            if let Some(other) = joint.desc.connected {
                self.dependencies.push((joint.desc.body, other));
            }
        }
        let mut graph = BTreeMap::<_, Vec<_>>::new();
        for &(a, b) in &self.dependencies {
            if movable(&a) && movable(&b) {
                graph.entry(a).or_default().push(b);
                graph.entry(b).or_default().push(a);
            }
        }
        let mut stack = self.blocked.iter().copied().collect::<Vec<_>>();
        while let Some(h) = stack.pop() {
            if let Some(neighbors) = graph.get(&h) {
                for &other in neighbors {
                    if self.blocked.insert(other) {
                        stack.push(other);
                    }
                }
            }
        }
    }

    fn pair<'a>(
        &mut self,
        mut a: &'a Motion<'a>,
        mut b: &'a Motion<'a>,
        dt: f32,
    ) -> Result<(), QueryError> {
        let swapped = a.mesh().is_some();
        if swapped {
            std::mem::swap(&mut a, &mut b);
        }
        let key = PairKey::new(a.body.handle.0, b.body.handle.0);
        let origin = pair_origin(a.body, b.body);
        let trigger = a.body.collider.trigger || b.body.collider.trigger;
        let mut intervals = Vec::new();
        let mut earliest = f32::INFINITY;
        let mut normals = Vec::<(u32, f32, DistanceResult)>::new();
        let mut check = |id, triangle| -> Result<(), QueryError> {
            let sweep = Sweep {
                origin,
                a,
                b,
                triangle,
            };
            if trigger {
                if a.angular_speed() + b.angular_speed() > 0. {
                    sweep.rotating_intervals(dt, &mut intervals)?;
                } else if let Some((enter, _)) = sweep.first(0., dt, true)?
                    && let Some((exit, _)) = sweep.first(dt, 0., true)?
                    && exit > enter
                {
                    intervals.push((enter, exit));
                }
            } else if let Some((t, mut d)) = sweep.first(0., dt, false)? {
                if swapped {
                    std::mem::swap(&mut d.point_a, &mut d.point_b);
                    d.normal = -d.normal;
                }
                if t < earliest {
                    earliest = t;
                    normals.retain(|(_, time, _)| *time - earliest <= dt * 1.0e-6);
                }
                if t - earliest <= dt * 1.0e-6 {
                    normals.push((id, t, d));
                }
            }
            Ok(())
        };
        if let Some(mesh) = b.mesh() {
            let pose = b.pose(0., origin);
            let inverse = pose.rotation.inverse();
            let delta = b.linear_velocity * dt;
            let swept = a.bounds.local(origin)?;
            let swept = Aabb::new(
                swept.min - delta.max(Vec3::ZERO),
                swept.max - delta.min(Vec3::ZERO),
            )?;
            let local = Aabb::from_points(&swept.corners().map(|p| inverse * (p - pose.position)))?;
            let mut ids = mesh.query_aabb(expand_aabb(local, b.angular_speed() * dt)?);
            if ids.len() > MAX_MESH_CANDIDATES {
                return Err(QueryError::CandidateLimit);
            }
            ids.sort_unstable();
            for id in ids {
                check(id, Some(mesh.triangle(id)))?;
            }
        } else {
            check(0, None)?;
        }
        for (id, t, d) in normals {
            self.hits.insert((key, id), (t, d, origin));
        }
        intervals.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut last = None;
        for (start, end) in intervals {
            if let Some(t) = last
                && t < start
            {
                self.triggers.push((t, false, key));
                last = None;
            }
            if last.is_none() {
                self.triggers.push((start, true, key));
            }
            last = Some(end.max(last.unwrap_or(0.)));
        }
        if let Some(t) = last
            && t < dt
        {
            self.triggers.push((t, false, key));
        }
        Ok(())
    }
}

// A speculative contact may still be separated by the CCD skin on the
// next refresh. Recompute its witnesses instead of reusing stale points.
pub(super) fn near_contact(
    a: &Body,
    b: &Body,
    origin: ExactPosition,
) -> Result<Option<ContactManifold>, QueryError> {
    let mut segment = Segment::default();
    segment.pair(&Motion::new(a, 0.)?, &Motion::new(b, 0.)?, 0.)?;
    Ok(segment.hits.into_values().next().map(|(_, d, hit_origin)| {
        let shift = hit_origin.local(origin);
        single_contact(d.normal, d.point_a + shift, d.point_b + shift, 0., 0)
    }))
}

impl PhysicsWorld {
    fn next_segment(
        &mut self,
        remaining: f32,
        broad: &mut BroadPhase,
        budget: &mut usize,
        stopped: &HashSet<BodyHandle>,
    ) -> Result<Segment, PhysicsWorldError> {
        let mut segment = Segment::default();
        let motions = self
            .bodies
            .values()
            .filter(|b| b.collider.enabled)
            .map(|b| Motion::new(b, remaining))
            .collect::<Result<Vec<_>, _>>()?;
        let max_path = motions
            .iter()
            .map(|m| (m.linear_velocity.length() + m.angular_speed()) * remaining)
            .fold(0.0_f32, f32::max);
        let items = motions
            .iter()
            .map(|m| BroadItem {
                key: m.body.handle.0,
                bounds: m.bounds,
                paired: m.initiates(
                    max_path + (m.linear_velocity.length() + m.angular_speed()) * remaining,
                ),
            })
            .collect::<Vec<_>>();
        if items.iter().any(|i| i.paired) {
            broad.comparison_limit = *budget;
            let output = broad.update(&items)?;
            *budget -= output.comparisons;
            if output.cut.is_some() {
                self.broadphase_truncations += 1;
                segment.block_unchecked(&items, &output);
            }
            let filtered = self.joint_filtered_pairs();
            for candidate in output.pairs {
                let a = &motions[candidate.first];
                let b = &motions[candidate.second];
                let path = a.relative_speed(b) * remaining;
                if (a.body.collider.trigger && b.body.collider.trigger)
                    || !layers_collide(&self.collision_matrix, a.body.layer, b.body.layer)
                    || filtered.contains(&PairKey::new(a.body.handle.0, b.body.handle.0))
                {
                    continue;
                }
                if a.body.kind != BodyKind::Static && b.body.kind != BodyKind::Static {
                    segment.dependencies.push((a.body.handle, b.body.handle));
                }
                // Keep the dependency even if co-moving bodies have zero relative
                // velocity: stopping just one of them would change that trajectory.
                if stopped.contains(&a.body.handle)
                    || stopped.contains(&b.body.handle)
                    || !(a.initiates(path) || b.initiates(path))
                {
                    continue;
                }
                if segment.pair(a, b, remaining).is_err() {
                    segment.blocked.extend([a.body.handle, b.body.handle]);
                    self.skipped_pairs += 1;
                }
            }
        }
        Ok(segment)
    }

    // A solver impulse can change the next segment even when gravity and
    // the incoming velocity predicted no motion. Freeze before finding TOIs
    // and trigger events, so other bodies see the actual stationary collider.
    fn guard_terrain_segment(&mut self, dt: f32) -> Result<(), PhysicsWorldError> {
        if !self.pending_regions.is_empty() {
            for body in self
                .bodies
                .values_mut()
                .filter(|b| b.is_movable() && b.collider.enabled && !b.sleeping)
            {
                let motion = Motion::new(body, dt)?;
                let turn = (motion.angular_velocity.length() * dt).min(2.) * motion.radius;
                let bounds = body
                    .collider_aabb()?
                    .swept(body.linear_velocity * dt)
                    .expanded(turn);
                body.hold_if_pending(bounds, &self.pending_regions, &self.collision_matrix);
            }
        }
        Ok(())
    }

    pub(super) fn advance_ccd(
        &mut self,
        dt: f32,
        events: &mut Vec<PhysicsEvent>,
        budget: &mut usize,
    ) -> Result<HashSet<BodyHandle>, PhysicsWorldError> {
        self.drop_lost_bodies(events);
        self.guard_terrain_segment(dt)?;
        let mut remaining = dt;
        let mut broad = BroadPhase::default();
        let mut stopped = HashSet::new();
        if !self
            .bodies
            .values()
            .any(|b| b.is_movable() && b.collider.enabled && b.ccd != CcdMode::Off)
        {
            for body in self.bodies.values_mut() {
                body.integrate_position(dt);
            }
            return Ok(HashSet::new());
        }
        for iteration in 0..=MAX_IMPACTS {
            if iteration > 0 {
                self.guard_terrain_segment(remaining)?;
            }
            let mut segment = self.next_segment(remaining, &mut broad, budget, &stopped)?;
            segment.blocked.extend(stopped);
            let exhausted = iteration == MAX_IMPACTS && !segment.hits.is_empty();
            if exhausted {
                self.skipped_pairs += 1;
                for (key, _) in segment.hits.keys() {
                    segment
                        .blocked
                        .extend([BodyHandle(key.first), BodyHandle(key.second)]);
                }
            }
            if !segment.blocked.is_empty() {
                segment.expand_blocked(self);
                segment.hits.retain(|(key, _), _| {
                    !segment.blocked.contains(&BodyHandle(key.first))
                        && !segment.blocked.contains(&BodyHandle(key.second))
                });
            }
            stopped = segment.blocked;
            let time = segment
                .hits
                .values()
                .map(|hit| hit.0)
                .min_by(f32::total_cmp)
                .unwrap_or(remaining);
            segment
                .triggers
                .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            for (t, enter, key) in segment.triggers {
                if stopped.contains(&BodyHandle(key.first))
                    || stopped.contains(&BodyHandle(key.second))
                {
                    continue;
                }
                if t > time {
                    break;
                }
                if enter {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        self.active_pairs.entry(key)
                    {
                        events.push(enter_event(
                            key,
                            entry.insert(ActivePair {
                                kind: PairKind::Trigger,
                                origin: ExactPosition::ZERO,
                                additional: vec![],
                                manifold: None,
                            }),
                        ));
                    }
                } else if self.active_pairs.remove(&key).is_some() {
                    events.push(exit_event(key, PairKind::Trigger));
                }
            }
            for body in self.bodies.values_mut() {
                if !stopped.contains(&body.handle) {
                    body.integrate_position(time);
                }
            }
            if segment.hits.is_empty() {
                return Ok(stopped);
            }
            remaining -= time;
            let mut touched = HashSet::new();
            let mut contacts = BTreeMap::new();
            for ((key, id), (t, d, origin)) in segment.hits {
                if t - time > dt * 1.0e-6 {
                    continue;
                }
                let a = BodyHandle(key.first);
                let b = BodyHandle(key.second);
                touched.extend([a, b]);
                // Опора пары на отрезке одна, поэтому она общая для всех нормалей группы.
                let (_, group) = contacts
                    .entry(key)
                    .or_insert_with(|| (origin, Vec::<ContactManifold>::new()));
                if !group.iter().any(|m| m.normal.dot(d.normal) > 0.99999) {
                    group.push(single_contact(
                        d.normal,
                        d.point_a,
                        d.point_b,
                        0.,
                        u64::from(id) + 1,
                    ));
                }
            }
            events.extend(self.refresh_at(Some((budget, &contacts)))?);
            let mut islands = self.islands_for_step();
            islands.retain(|island| island.bodies.iter().any(|h| touched.contains(h)));
            self.solve_islands(dt, &islands, false, events);
            // Решение удара могло дать телу неконечную скорость.
            self.drop_lost_bodies(events);
            stopped.retain(|handle| self.bodies.contains_key(handle));
            if remaining <= 0. {
                return Ok(stopped);
            }
        }
        unreachable!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separating_rod_finds_the_next_pass_before_one_sixty_fourth() {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let rod = world
            .insert_body(BodyDesc::dynamic(
                Shape::cuboid(Vec3::new(1., 0.02, 0.02)).unwrap(),
                Pose::IDENTITY,
                1.,
            ))
            .unwrap();
        let target = world
            .insert_body(BodyDesc::static_collider(
                Shape::sphere(0.03).unwrap(),
                Pose::new(Vec3::new(0.8, -0.0505, 0.), Quat::IDENTITY).unwrap(),
            ))
            .unwrap();
        let omega = std::f32::consts::TAU * 64.;
        world.bodies.get_mut(&rod).unwrap().angular_velocity = Vec3::Z * omega;
        let a = Motion::new(&world.bodies[&rod], 1.).unwrap();
        let b = Motion::new(&world.bodies[&target], 1.).unwrap();
        let sweep = Sweep {
            a: &a,
            b: &b,
            triangle: None,
            origin: ExactPosition::ZERO,
        };
        let (time, _) = sweep.first(0., 1., false).unwrap().unwrap();
        assert!((2.9..3.1).contains(&(omega * time)), "{time}");
    }

    #[test]
    fn rotating_trigger_exits_and_reenters_within_a_tenth_radian() {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let mut trigger = BodyDesc::dynamic(
            Shape::cuboid(Vec3::splat(0.5)).unwrap(),
            Pose::new(Vec3::ZERO, Quat::from_rotation_z(-0.05)).unwrap(),
            1.,
        );
        trigger.ccd = CcdMode::On;
        trigger.collider.trigger = true;
        trigger.angular_damping = 0.;
        let box_id = world.insert_body(trigger).unwrap();
        world
            .insert_body(BodyDesc::static_collider(
                Shape::sphere(0.01).unwrap(),
                Pose::new(Vec3::X * 0.5102, Quat::IDENTITY).unwrap(),
            ))
            .unwrap();
        world.bodies.get_mut(&box_id).unwrap().angular_velocity = Vec3::Z;
        let events = world.step_fixed(0.1).unwrap();
        assert!(
            matches!(
                events.as_slice(),
                [
                    PhysicsEvent::TriggerEnter { .. },
                    PhysicsEvent::TriggerExit { .. },
                    PhysicsEvent::TriggerEnter { .. }
                ]
            ),
            "{events:?}"
        );
    }
}
