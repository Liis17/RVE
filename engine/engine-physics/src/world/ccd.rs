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
    radius: f32,
    threshold: f32,
    bounds: Aabb,
}

impl<'a> Motion<'a> {
    fn new(body: &'a Body, dt: f32) -> Result<Self, GeometryError> {
        let local = body.collider.shape.local_aabb()?;
        let offset = body.collider.offset - body.center_of_mass_local;
        let radius = ((local.center() + offset).abs() + local.half_extents()).length();
        let start = match body.aabb {
            Some(bounds) => bounds,
            None => body.collider_aabb()?,
        };
        let delta = body.linear_velocity * dt;
        let turn = (body.angular_velocity.length() * dt).min(2.) * radius;
        let bounds = expand_aabb(
            Aabb::new(
                start.min + delta.min(Vec3::ZERO),
                start.max + delta.max(Vec3::ZERO),
            )?,
            turn + CCD_SKIN,
        )?;
        Ok(Self {
            body,
            radius,
            threshold: local.half_extents().min_element() * CCD_MOTION_FRACTION,
            bounds,
        })
    }
    fn angular_speed(&self) -> f32 {
        self.radius * self.body.angular_velocity.length()
    }
    fn initiates(&self, path: f32) -> bool {
        self.body.kind == BodyKind::Dynamic
            && match self.body.ccd {
                CcdMode::Off => false,
                CcdMode::On => path > 0.,
                CcdMode::Auto => path > self.threshold,
            }
    }
    fn pose(&self, t: f32) -> Pose {
        let b = self.body;
        let rotation =
            (Quat::from_scaled_axis(b.angular_velocity * t) * b.pose.rotation).normalize();
        Pose {
            position: b.center_of_mass_world()
                + b.linear_velocity * t
                + rotation * (b.collider.offset - b.center_of_mass_local),
            rotation,
        }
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
    a: &'a Motion<'a>,
    b: &'a Motion<'a>,
    triangle: Option<[Vec3; 3]>,
}
impl Sweep<'_> {
    fn distance(&self, t: f32) -> Result<DistanceResult, QueryError> {
        let a = self.a.pose(t);
        let b = self.b.pose(t);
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

    // Project translation on the separating axis. The angular bound covers
    // every support point, including a collider offset from the mass center.
    fn first(
        &self,
        start: f32,
        end: f32,
        trigger: bool,
    ) -> Result<Option<(f32, DistanceResult)>, QueryError> {
        let sign = (end - start).signum();
        let v = (self.a.body.linear_velocity - self.b.body.linear_velocity) * sign;
        let angular = self.a.angular_speed() + self.b.angular_speed();
        let skin = if trigger { 0. } else { CCD_SKIN };
        let mut t = start;
        for _ in 0..96 {
            let d = self.distance(t)?;
            if !d.distance.is_finite() || !d.normal.is_finite() {
                return Err(QueryError::InvalidCast);
            }
            let remaining = (end - t) * sign;
            let closing = v.dot(d.normal) + angular;
            let step = if d.distance <= skin + EPS {
                let va = self.a.body.angular_velocity.cross(
                    d.point_a
                        - self.a.body.center_of_mass_world()
                        - self.a.body.linear_velocity * t,
                );
                let vb = self.b.body.angular_velocity.cross(
                    d.point_b
                        - self.b.body.center_of_mass_world()
                        - self.b.body.linear_velocity * t,
                );
                if trigger || start == end || (v + (va - vb) * sign).dot(d.normal) > EPS {
                    return Ok(Some((t, d)));
                }
                if angular == 0. {
                    return Ok(None);
                }
                (end - start).abs() / 64.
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
            t = next;
        }
        Err(QueryError::ShapeCastIterationLimit)
    }
}

#[derive(Default)]
struct Segment {
    hits: BTreeMap<PairKey, (f32, DistanceResult)>,
    triggers: Vec<(f32, bool, PairKey)>,
}

impl Segment {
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
        let trigger = a.body.collider.trigger || b.body.collider.trigger;
        let mut intervals = Vec::new();
        let mut check = |triangle| -> Result<(), QueryError> {
            let sweep = Sweep { a, b, triangle };
            if trigger {
                // Translation of two convex sets gives a single interval. Split
                // rotations so distinct passes of a rotating arm remain visible.
                let parts = (((a.body.angular_velocity.length() + b.body.angular_velocity.length())
                    * dt
                    * 8.)
                    .ceil() as usize)
                    .clamp(1, 64);
                for i in 0..parts {
                    let lo = dt * (i as f32 / parts as f32);
                    let hi = dt * ((i + 1) as f32 / parts as f32);
                    if let Some((enter, _)) = sweep.first(lo, hi, true)?
                        && let Some((exit, _)) = sweep.first(hi, lo, true)?
                        && exit > enter
                    {
                        intervals.push((enter, exit));
                    }
                }
            } else if let Some((t, mut d)) = sweep.first(0., dt, false)?
                && self.hits.get(&key).is_none_or(|hit| t < hit.0)
            {
                if swapped {
                    std::mem::swap(&mut d.point_a, &mut d.point_b);
                    d.normal = -d.normal;
                }
                self.hits.insert(key, (t, d));
            }
            Ok(())
        };
        if let Some(mesh) = b.mesh() {
            let pose = b.pose(0.);
            let inverse = pose.rotation.inverse();
            let delta = b.body.linear_velocity * dt;
            let swept = Aabb::new(
                a.bounds.min - delta.max(Vec3::ZERO),
                a.bounds.max - delta.min(Vec3::ZERO),
            )?;
            let local = Aabb::from_points(&swept.corners().map(|p| inverse * (p - pose.position)))?;
            let mut ids = mesh.query_aabb(expand_aabb(local, b.angular_speed() * dt)?);
            if ids.len() > MAX_MESH_CANDIDATES {
                return Err(QueryError::CandidateLimit);
            }
            ids.sort_unstable();
            for id in ids {
                check(Some(mesh.triangle(id)))?;
            }
        } else {
            check(None)?;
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
pub(super) fn near_contact(a: &Body, b: &Body) -> Result<Option<ContactManifold>, QueryError> {
    let mut segment = Segment::default();
    segment.pair(&Motion::new(a, 0.)?, &Motion::new(b, 0.)?, 0.)?;
    Ok(segment
        .hits
        .into_values()
        .next()
        .map(|(_, d)| single_contact(d.normal, d.point_a, d.point_b, 0., 0)))
}

impl PhysicsWorld {
    fn next_segment(
        &mut self,
        remaining: f32,
        broad: &mut BroadPhase,
        budget: &mut usize,
    ) -> Result<Option<Segment>, PhysicsWorldError> {
        let mut segment = Segment::default();
        let motions = self
            .bodies
            .values()
            .filter(|b| b.collider.enabled)
            .map(|b| Motion::new(b, remaining))
            .collect::<Result<Vec<_>, _>>()?;
        let max_path = motions
            .iter()
            .map(|m| (m.body.linear_velocity.length() + m.angular_speed()) * remaining)
            .fold(0.0_f32, f32::max);
        let items = motions
            .iter()
            .map(|m| BroadItem {
                key: m.body.handle.0,
                bounds: m.bounds,
                paired: m.initiates(
                    max_path + (m.body.linear_velocity.length() + m.angular_speed()) * remaining,
                ),
            })
            .collect::<Vec<_>>();
        if items.iter().any(|i| i.paired) {
            broad.comparison_limit = *budget;
            let output = broad.update(&items)?;
            *budget -= output.comparisons;
            if output.cut.is_some() {
                self.broadphase_truncations += 1;
                return Ok(None);
            }
            let filtered = self.joint_filtered_pairs();
            for candidate in output.pairs {
                let a = &motions[candidate.first];
                let b = &motions[candidate.second];
                let path = ((a.body.linear_velocity - b.body.linear_velocity).length()
                    + a.angular_speed()
                    + b.angular_speed())
                    * remaining;
                if !(a.initiates(path) || b.initiates(path))
                    || (a.body.collider.trigger && b.body.collider.trigger)
                    || !layers_collide(&self.collision_matrix, a.body.layer, b.body.layer)
                    || filtered.contains(&PairKey::new(a.body.handle.0, b.body.handle.0))
                {
                    continue;
                }
                if segment.pair(a, b, remaining).is_err() {
                    // A partial triangle pass has no verified earliest contact.
                    segment
                        .hits
                        .remove(&PairKey::new(a.body.handle.0, b.body.handle.0));
                    self.skipped_pairs += 1;
                }
            }
        }
        Ok(Some(segment))
    }

    pub(super) fn advance_ccd(
        &mut self,
        dt: f32,
        events: &mut Vec<PhysicsEvent>,
    ) -> Result<bool, PhysicsWorldError> {
        let mut remaining = dt;
        let mut broad = BroadPhase::default();
        let mut budget = self.broad.comparison_limit;
        if !self
            .bodies
            .values()
            .any(|b| b.kind == BodyKind::Dynamic && b.collider.enabled && b.ccd != CcdMode::Off)
        {
            for body in self.bodies.values_mut() {
                body.integrate_position(dt);
            }
            return Ok(true);
        }
        for iteration in 0..=MAX_IMPACTS {
            let Some(mut segment) = self.next_segment(remaining, &mut broad, &mut budget)? else {
                return Ok(false);
            };
            let time = segment
                .hits
                .values()
                .map(|hit| hit.0)
                .min_by(f32::total_cmp)
                .unwrap_or(remaining);
            if iteration == MAX_IMPACTS && !segment.hits.is_empty() {
                self.skipped_pairs += 1;
                // Stop only islands still facing an impact and their moving targets.
                let blocked = segment
                    .hits
                    .keys()
                    .flat_map(|k| [BodyHandle(k.first), BodyHandle(k.second)])
                    .collect::<HashSet<_>>();
                let mut stopped = blocked.clone();
                for island in self.islands_for_step() {
                    if island.bodies.iter().any(|h| blocked.contains(h)) {
                        stopped.extend(island.bodies);
                    }
                }
                for body in self.bodies.values_mut() {
                    if !stopped.contains(&body.handle) {
                        body.integrate_position(remaining);
                    }
                }
                return Ok(false);
            }
            segment
                .triggers
                .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            for (t, enter, key) in segment.triggers {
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
                                manifold: None,
                            }),
                        ));
                    }
                } else if self.active_pairs.remove(&key).is_some() {
                    events.push(exit_event(key, PairKind::Trigger));
                }
            }
            for body in self.bodies.values_mut() {
                body.integrate_position(time);
            }
            if segment.hits.is_empty() {
                return Ok(true);
            }
            remaining -= time;
            let mut touched = HashSet::new();
            let mut contacts = BTreeMap::new();
            for (key, (t, d)) in segment.hits {
                if t - time > dt * 1.0e-6 {
                    continue;
                }
                let a = BodyHandle(key.first);
                let b = BodyHandle(key.second);
                touched.extend([a, b]);
                contacts.insert(key, single_contact(d.normal, d.point_a, d.point_b, 0., 0));
            }
            events.extend(self.refresh_at(Some((&mut budget, &contacts)))?);
            let mut islands = self.islands_for_step();
            islands.retain(|island| island.bodies.iter().any(|h| touched.contains(h)));
            self.solve_islands(dt, &islands, false, events);
            if remaining <= 0. {
                return Ok(true);
            }
        }
        unreachable!()
    }
}
