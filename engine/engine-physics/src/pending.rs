//! Области тирейна, чьи тела чанков ещё не загружены.

use std::sync::Arc;

use crate::WorldBounds;

/// Неизменяемый набор областей «чанк есть в мире, но его тела ещё нет». Область — прямоугольник XZ
/// чанка с наименьшей и наибольшей высотой его поверхности.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PendingRegions(Arc<PendingRegionIndex>);
use engine_terrain::ChunkCoord;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

#[derive(Debug, Default)]
struct PendingRegionIndex {
    fixed: Vec<WorldBounds>,
    streams: Vec<PendingGrid>,
    all: OnceLock<Vec<WorldBounds>>,
}
impl PartialEq for PendingRegionIndex {
    fn eq(&self, other: &Self) -> bool {
        self.fixed == other.fixed && self.streams == other.streams
    }
}

/// Immutable local-space BVH shared between placements, demand queries and
/// pending-region snapshots. Nodes are in preorder with a skip link.
#[derive(Debug, PartialEq)]
pub struct TerrainIndex {
    cells: Vec<(ChunkCoord, WorldBounds)>,
    nodes: Vec<Node>,
}
#[derive(Debug, PartialEq)]
struct Node {
    bounds: WorldBounds,
    skip: usize,
    leaf: std::ops::Range<usize>,
}

impl TerrainIndex {
    pub fn new(mut cells: Vec<(ChunkCoord, WorldBounds)>) -> Self {
        fn build(nodes: &mut Vec<Node>, cells: &mut [(ChunkCoord, WorldBounds)], start: usize) {
            let bounds = cells
                .iter()
                .map(|c| c.1)
                .reduce(WorldBounds::union)
                .unwrap();
            let index = nodes.len();
            nodes.push(Node {
                bounds,
                skip: index + 1,
                leaf: start..start + cells.len(),
            });
            if cells.len() > 8 {
                let size = bounds.max - bounds.min;
                let axis = if size.x >= size.z { 0 } else { 2 };
                // Split separated floors before horizontal distance. Otherwise
                // alternating heights can make every leaf span an empty gap.
                let mid = bounds.min.y + size.y * 0.5;
                let split_y = size.y.is_finite()
                    && size.y > 0.
                    && cells.iter().all(|(_, b)| b.max.y < mid || b.min.y > mid);
                let mut half = cells.len() / 2;
                let mut axis = axis;
                if split_y {
                    let below = cells.iter().filter(|(_, b)| b.max.y < mid).count();
                    if below.min(cells.len() - below) >= cells.len() / 4 {
                        axis = 1;
                        half = below;
                    }
                } else if size.y.is_finite() && size.y > size[axis] {
                    axis = 1;
                }
                cells.select_nth_unstable_by(half, |a, b| {
                    a.1.min[axis].total_cmp(&b.1.min[axis]).then(a.0.cmp(&b.0))
                });
                let (left, right) = cells.split_at_mut(half);
                build(nodes, left, start);
                build(nodes, right, start + half);
                nodes[index].leaf = 0..0;
                nodes[index].skip = nodes.len();
            }
        }
        let mut nodes = Vec::new();
        if !cells.is_empty() {
            build(&mut nodes, &mut cells, 0);
        }
        Self { cells, nodes }
    }
    /// Stop on a true callback. Only actual XYZ intersections reach the
    /// callback, so limits apply after height and occupancy checks.
    pub fn visit(
        &self,
        origin: crate::ExactPosition,
        bounds: WorldBounds,
        visit: impl FnMut(ChunkCoord, WorldBounds) -> bool,
    ) -> bool {
        self.traverse(origin, bounds, visit, || {})
    }
    fn traverse(
        &self,
        origin: crate::ExactPosition,
        bounds: WorldBounds,
        mut visit: impl FnMut(ChunkCoord, WorldBounds) -> bool,
        mut on_node: impl FnMut(),
    ) -> bool {
        let mut i = 0;
        while let Some(node) = self.nodes.get(i) {
            on_node();
            if !node.bounds.translated(origin).overlaps(bounds) {
                i = node.skip;
                continue;
            }
            for &(c, local) in &self.cells[node.leaf.clone()] {
                if local.translated(origin).overlaps(bounds) && visit(c, local) {
                    return true;
                }
            }
            i += 1;
        }
        false
    }
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, (ChunkCoord, WorldBounds)> {
        self.cells.iter()
    }
    pub(crate) fn len(&self) -> usize {
        self.cells.len()
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct PendingGrid {
    pub coverage: Arc<TerrainIndex>,
    pub origin: crate::ExactPosition,
    pub layer: u32,
    pub installed: BTreeSet<ChunkCoord>,
    pub ranges: Arc<BTreeMap<ChunkCoord, [f64; 2]>>,
}
impl PendingGrid {
    fn bounds(&self, c: ChunkCoord, mut rect: WorldBounds) -> Option<WorldBounds> {
        if self.installed.contains(&c) {
            return None;
        }
        if let Some([low, high]) = self.ranges.get(&c) {
            rect.min.y = *low;
            rect.max.y = *high;
        }
        Some(rect.translated(self.origin))
    }
    fn overlaps(&self, b: WorldBounds) -> bool {
        self.coverage.visit(self.origin, b, |c, r| {
            self.bounds(c, r).is_some_and(|r| r.overlaps(b))
        })
    }
}

impl PendingRegions {
    pub fn new(mut regions: Vec<WorldBounds>) -> Self {
        sort(&mut regions);
        Self(Arc::new(PendingRegionIndex {
            fixed: regions,
            ..Default::default()
        }))
    }
    pub(crate) fn streamed(streams: Vec<PendingGrid>) -> Self {
        Self(Arc::new(PendingRegionIndex {
            streams,
            ..Default::default()
        }))
    }
    pub fn regions(&self) -> &[WorldBounds] {
        if self.0.streams.is_empty() {
            return &self.0.fixed;
        }
        self.0.all.get_or_init(|| {
            let mut all: Vec<_> = self
                .0
                .streams
                .iter()
                .flat_map(|g| g.coverage.iter().filter_map(|&(c, r)| g.bounds(c, r)))
                .collect();
            sort(&mut all);
            all
        })
    }
    pub fn is_empty(&self) -> bool {
        self.0.fixed.is_empty()
            && self
                .0
                .streams
                .iter()
                .all(|g| g.installed.len() == g.coverage.len())
    }
    pub fn overlaps(&self, bounds: WorldBounds) -> bool {
        self.overlaps_layers(bounds, u32::MAX)
    }
    pub fn overlaps_layers(&self, b: WorldBounds, mask: u32) -> bool {
        self.0
            .fixed
            .iter()
            .take_while(|r| r.min.x <= b.max.x)
            .any(|r| r.overlaps(b))
            || self
                .0
                .streams
                .iter()
                .any(|g| mask & (1 << g.layer) != 0 && g.overlaps(b))
    }
}
fn sort(regions: &mut [WorldBounds]) {
    regions.sort_unstable_by(|a, b| {
        a.min
            .x
            .total_cmp(&b.min.x)
            .then_with(|| a.min.z.total_cmp(&b.min.z))
    })
}

#[cfg(test)]
mod tests {
    use crate::Aabb;
    use glam::{Quat, Vec3};

    use super::*;
    use crate::{
        BodyChange, BodyDesc, BodyHandle, BodyKind, CharacterController, ColliderDesc,
        PhysicsCommand, PhysicsWorld, Pose, Shape, StepDriver,
    };

    fn region(x: f32, z: f32) -> Aabb {
        Aabb::new(Vec3::new(x, -1.0, z), Vec3::new(x + 256.0, 5.0, z + 256.0)).unwrap()
    }

    #[test]
    fn terrain_index_filters_height_before_limiting_and_includes_far_seams() {
        let index = TerrainIndex::new(
            (0..8192)
                .map(|x| {
                    let mut b: WorldBounds = region(x as f32 * 256., 0.).into();
                    if x == 8000 {
                        b.min.y = 42.;
                        b.max.y = 43.;
                    }
                    (ChunkCoord::new(x, 0), b)
                })
                .collect(),
        );
        let origin =
            crate::ExactPosition::from_meters(glam::DVec3::new(1e7 + 0.01, 0., -1e7 - 0.01));
        let mut search = index.nodes[0].bounds.translated(origin);
        search.min.y = 42.;
        let mut hits = Vec::new();
        index.visit(origin, search, |c, _| {
            hits.push(c.x);
            false
        });
        assert_eq!(hits, [8000]);
        search.min.y = 44.;
        search.max.y = 45.;
        let mut visited = 0;
        assert!(!index.traverse(
            origin,
            search,
            |_, _| panic!("above coverage"),
            || visited += 1
        ));
        assert_eq!(visited, 1);
        let seam = origin.to_meters() + glam::DVec3::X * 256.;
        hits.clear();
        index.visit(
            origin,
            WorldBounds {
                min: seam,
                max: seam,
            },
            |c, _| {
                hits.push(c.x);
                false
            },
        );
        hits.sort();
        assert_eq!(hits, [0, 1]);
    }

    #[test]
    fn terrain_index_skips_interleaved_floors_for_a_wide_query() {
        let index = TerrainIndex::new(
            (0..8192)
                .map(|x| {
                    let mut b: WorldBounds = region(x as f32 * 256., 0.).into();
                    b.min.y = f64::from(x % 2) * 100.;
                    b.max.y = b.min.y + 1.;
                    (ChunkCoord::new(x, 0), b)
                })
                .collect(),
        );
        let mut gap = index.nodes[0].bounds;
        gap.min.y = 49.;
        gap.max.y = 51.;
        let mut visited = 0;
        assert!(!index.traverse(
            crate::ExactPosition::ZERO,
            gap,
            |_, _| panic!("between floors"),
            || visited += 1
        ));
        assert!(visited <= 3, "visited {visited} nodes");
        gap.max.y = 100.;
        assert!(index.visit(crate::ExactPosition::ZERO, gap, |c, _| c.x == 8191));
    }

    #[test]
    fn overlap_checks_the_rectangle_and_the_height_range() {
        let pending = PendingRegions::new(vec![
            region(256.0, 0.0).into(),
            region(-256.0, -256.0).into(),
            region(0.0, 0.0).into(),
        ]);
        let probe = |x: f32, y: f32, z: f32| {
            pending.overlaps(
                Aabb {
                    min: Vec3::new(x, y, z) - 0.5,
                    max: Vec3::new(x, y, z) + 0.5,
                }
                .into(),
            )
        };
        assert!(probe(10.0, 0.0, 10.0));
        assert!(probe(511.0, 5.4, 10.0));
        assert!(probe(-0.2, 0.0, -0.2));
        assert!(!probe(10.0, 6.0, 10.0));
        assert!(!probe(10.0, -2.0, 10.0));
        assert!(!probe(-100.0, 0.0, 100.0));
        assert!(!probe(600.0, 0.0, 10.0));
        assert!(!PendingRegions::default().overlaps(region(0.0, 0.0).into()));
    }

    const DT: f32 = 1.0 / 60.0;

    /// Ожидающая область 256×256 м с высотами от -1 до 5 м и поверхностью на нуле.
    fn pending_driver(bodies: Vec<BodyDesc>) -> (StepDriver, Vec<BodyHandle>) {
        let mut world = PhysicsWorld::default();
        let handles = bodies
            .into_iter()
            .map(|desc| world.insert_body(desc).unwrap())
            .collect();
        world.set_pending_regions(PendingRegions::new(vec![region(0.0, 0.0).into()]));
        (StepDriver::new(world, 60, 8).unwrap(), handles)
    }

    fn at(x: f32, y: f32, z: f32) -> Pose {
        Pose::new(Vec3::new(x, y, z), Quat::IDENTITY).unwrap()
    }

    fn ball(pose: Pose) -> BodyDesc {
        BodyDesc::dynamic(Shape::sphere(0.5).unwrap(), pose, 1.0)
    }

    fn ground(top: f32) -> BodyChange {
        BodyChange::Insert {
            handle: BodyHandle(1000),
            desc: BodyDesc::static_collider(
                Shape::cuboid(Vec3::new(128.0, 1.0, 128.0)).unwrap(),
                at(128.0, top - 1.0, 128.0),
            ),
        }
    }

    fn loaded() -> BodyChange {
        BodyChange::PendingRegions(PendingRegions::default())
    }

    fn steps(driver: &mut StepDriver, count: usize) {
        for _ in 0..count {
            driver.advance_step(DT, []).unwrap();
        }
    }

    fn velocity(driver: &StepDriver, body: BodyHandle) -> Vec3 {
        driver.world().body_velocity(body).unwrap()
    }

    fn position(driver: &StepDriver, body: BodyHandle) -> Vec3 {
        driver.world().body_pose(body).unwrap().position
    }

    #[test]
    fn terrain_impact_guard_survives_force_and_clears_on_teleport() {
        use engine_scene::CcdMode;
        for mode in [CcdMode::Off, CcdMode::On] {
            let mut a = ball(at(if mode == CcdMode::Off { -1.59 } else { -2.2 }, 2., 2.));
            let mut b = ball(at(-0.6, 2., 2.));
            a.ccd = mode;
            b.ccd = mode;
            let (mut driver, handles) = pending_driver(vec![a, b]);
            let body = handles[1];
            driver
                .advance_step(
                    DT,
                    [PhysicsCommand::SetVelocity {
                        body: handles[0],
                        velocity: Vec3::X * if mode == CcdMode::Off { 36. } else { 85. },
                    }],
                )
                .unwrap();
            assert_eq!(driver.world().body_is_held(body), Some(true), "{mode:?}");
            assert!(position(&driver, body).x < -0.5);
            assert!(velocity(&driver, body).x > 1.);
            let snap = driver.world().query_snapshot().unwrap();
            let demand = snap
                .terrain_demand_after(
                    [],
                    &[PhysicsCommand::AddForce {
                        body,
                        force: Vec3::Y,
                        point: None,
                    }],
                )
                .unwrap();
            assert!(demand.iter().any(|m| m.held && m.bounds.max.x >= 0.));
            let demand = snap
                .terrain_demand_after(
                    [],
                    &[PhysicsCommand::Teleport {
                        body,
                        pose: at(-30., 1., 1.).into(),
                    }],
                )
                .unwrap();
            assert!(demand.iter().any(|m| !m.held && m.bounds.max.x < -25.));
        }
    }

    #[test]
    fn terrain_held_sweep_is_cancelled_by_reversal_but_not_repeated_velocity() {
        let (mut driver, handles) = pending_driver(vec![ball(at(-0.6, 2., 1.))]);
        let body = handles[0];
        let set = |velocity| PhysicsCommand::SetVelocity { body, velocity };
        driver.advance_step(DT, [set(Vec3::X * 20.)]).unwrap();
        assert_eq!(driver.world().body_is_held(body), Some(true));
        let current = velocity(&driver, body);
        let snap = driver.world().query_snapshot().unwrap();
        assert!(snap.terrain_demand_after([], &[set(current)]).unwrap()[0].held);
        driver.advance_step(DT, [set(current)]).unwrap();
        assert_eq!(driver.world().body_is_held(body), Some(true));
        let reverse = set(-Vec3::X * 20.);
        assert!(!snap.terrain_demand_after([], &[reverse]).unwrap()[0].held);
        driver.advance_step(DT, [reverse]).unwrap();
        assert_eq!(driver.world().body_is_held(body), Some(false));
        assert!(position(&driver, body).x < -0.9);
    }

    #[test]
    fn terrain_idle_controller_has_no_phantom_skin_probe() {
        let controller = CharacterController::new(0.25, 0.5, 0., 45., 0., 0.01, 1.).unwrap();
        let pose = at(1., 2., 1.);
        let origin = crate::ExactPosition::from_meters(pose.position.as_dvec3());
        let reach = controller.terrain_reach(origin, Vec3::ZERO).unwrap();
        let mut below = reach;
        below.max.y = 1.485;
        below.min.y = 1.;
        assert!(reach.min.y > below.max.y);
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        world.set_pending_regions(PendingRegions::new(vec![below]));
        let snapshot = world.query_snapshot().unwrap();
        let run = |controller: CharacterController, delta| {
            controller
                .move_capsule_tracked(&snapshot, BodyHandle(0), pose, delta, &[], &[])
                .unwrap()
        };
        let (idle, request) = run(controller, Vec3::ZERO);
        assert!(!idle.grounded && request.is_none());
        assert!(run(controller, -Vec3::Y * 0.01).1.is_some());
        assert!(
            run(
                CharacterController {
                    snap_distance: 0.2,
                    ..controller
                },
                Vec3::ZERO
            )
            .1
            .is_some()
        );
    }

    #[test]
    fn terrain_character_recovery_cannot_push_through_missing_seam() {
        let controller = CharacterController::new(0.25, 0.5, 0., 45., 0., 0.01, 1.).unwrap();
        let pose = at(-0.32, 2., 1.);
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        world
            .insert_body(BodyDesc::static_collider(
                Shape::cuboid(Vec3::splat(0.5)).unwrap(),
                at(-0.7, 2., 1.),
            ))
            .unwrap();
        let body = BodyHandle(100);
        let move_once = |world: &PhysicsWorld| {
            controller
                .move_capsule_tracked(
                    &world.query_snapshot().unwrap(),
                    body,
                    pose,
                    Vec3::ZERO,
                    &[],
                    &[],
                )
                .unwrap()
        };
        assert!(move_once(&world).0.translation.x > 0.07);
        world.set_pending_regions(PendingRegions::new(vec![region(0., 0.).into()]));
        let (result, request) = move_once(&world);
        assert_eq!(result.translation, Vec3::ZERO);
        assert!(request.unwrap().max.x > 0.);
    }

    #[test]
    fn body_freezes_at_the_region_and_continues_with_its_velocity() {
        let (mut driver, bodies) = pending_driver(vec![ball(at(100.0, 8.0, 100.0))]);
        let body = bodies[0];
        driver
            .advance_step(
                0.0,
                [PhysicsCommand::SetVelocity {
                    body,
                    velocity: Vec3::new(3.0, 0.0, 0.0),
                }],
            )
            .unwrap();
        // Выше области тело летит как обычно.
        steps(&mut driver, 10);
        assert_eq!(driver.world().body_is_held(body), Some(false));
        steps(&mut driver, 110);
        assert_eq!(driver.world().body_is_held(body), Some(true));
        let snapshot = driver.world().query_snapshot().unwrap();
        let demand = snapshot.terrain_demand().next().unwrap();
        assert!(demand.held && demand.dynamic);
        assert!(
            snapshot
                .pending_regions()
                .overlaps_layers(demand.bounds, demand.mask)
        );
        let stopped = position(&driver, body);
        let kept = velocity(&driver, body);
        assert!(stopped.y - 0.5 >= 5.0, "{stopped}");
        assert_eq!(kept.x, 3.0);
        assert!(kept.y < -5.0, "{kept}");
        steps(&mut driver, 60);
        assert_eq!(position(&driver, body), stopped);
        assert_eq!(velocity(&driver, body), kept);

        let result = driver
            .advance_step_with_changes(DT, [ground(0.0), loaded()], [])
            .unwrap();
        assert_eq!(result.substeps, 1);
        assert_eq!(driver.world().body_is_held(body), Some(false));
        let moved = position(&driver, body) - stopped;
        assert!((moved.x - 3.0 * DT).abs() < 1.0e-5, "{moved}");
        assert!((moved.y - (kept.y - 9.81 * DT) * DT).abs() < 1.0e-5);
        steps(&mut driver, 240);
        assert!((position(&driver, body).y - 0.5).abs() < 0.05);
    }

    #[test]
    fn body_below_or_beside_the_region_is_not_held() {
        let (mut driver, bodies) = pending_driver(vec![
            ball(at(100.0, -3.0, 100.0)),
            ball(at(-10.0, 0.0, 100.0)),
        ]);
        steps(&mut driver, 30);
        for body in bodies {
            assert_eq!(driver.world().body_is_held(body), Some(false));
            assert!(velocity(&driver, body).y < -4.0);
        }
    }

    #[test]
    fn sleeping_body_wakes_when_its_region_is_loaded() {
        let (mut driver, bodies) = pending_driver(vec![ball(at(100.0, 0.5, 100.0))]);
        driver
            .advance_step_with_changes(DT, [ground(0.0), loaded()], [])
            .unwrap();
        steps(&mut driver, 120);
        assert_eq!(driver.world().body_is_sleeping(bodies[0]), Some(true));
        let rest = position(&driver, bodies[0]);
        // Выгрузка чанка под спящим телом не роняет его, а загрузка будит.
        driver
            .advance_step_with_changes(
                DT,
                [
                    BodyChange::Remove {
                        handle: BodyHandle(1000),
                    },
                    BodyChange::PendingRegions(PendingRegions::new(vec![region(0.0, 0.0).into()])),
                ],
                [],
            )
            .unwrap();
        steps(&mut driver, 60);
        assert_eq!(driver.world().body_is_held(bodies[0]), Some(true));
        assert_eq!(position(&driver, bodies[0]), rest);
        driver
            .advance_step_with_changes(DT, [ground(0.0), loaded()], [])
            .unwrap();
        assert_eq!(driver.world().body_is_held(bodies[0]), Some(false));
        assert_eq!(driver.world().body_is_sleeping(bodies[0]), Some(false));
        steps(&mut driver, 120);
        assert!((position(&driver, bodies[0]) - rest).length() < 0.01);
        assert_eq!(driver.world().body_is_sleeping(bodies[0]), Some(true));
    }

    #[test]
    fn stack_rests_on_a_held_body_as_on_a_static_one() {
        let cuboid = |y| {
            BodyDesc::dynamic(
                Shape::cuboid(Vec3::splat(0.5)).unwrap(),
                at(100.0, y, 100.0),
                1.0,
            )
        };
        // Нижний ящик касается области, верхний лежит на нём выше неё.
        let (mut driver, bodies) = pending_driver(vec![cuboid(5.2), cuboid(6.2)]);
        steps(&mut driver, 120);
        assert_eq!(driver.world().body_is_held(bodies[0]), Some(true));
        assert_eq!(driver.world().body_is_held(bodies[1]), Some(false));
        assert_eq!(position(&driver, bodies[0]), Vec3::new(100.0, 5.2, 100.0));
        assert!((position(&driver, bodies[1]).y - 6.2).abs() < 0.02);
        assert_eq!(driver.world().body_is_sleeping(bodies[1]), Some(true));
        assert_eq!(driver.world().body_is_sleeping(bodies[0]), Some(false));

        driver
            .advance_step_with_changes(DT, [ground(4.6), loaded()], [])
            .unwrap();
        steps(&mut driver, 180);
        assert!((position(&driver, bodies[0]).y - 5.1).abs() < 0.03);
        assert!((position(&driver, bodies[1]).y - 6.1).abs() < 0.05);
    }

    #[test]
    fn fast_body_does_not_tunnel_through_a_held_body() {
        let wall = BodyDesc::dynamic(
            Shape::cuboid(Vec3::new(0.05, 2.0, 2.0)).unwrap(),
            at(100.0, 6.5, 100.0),
            50.0,
        );
        let mut bullet = BodyDesc::dynamic(Shape::sphere(0.1).unwrap(), at(90.0, 8.0, 100.0), 0.1);
        bullet.gravity_scale = 0.0;
        let (mut driver, bodies) = pending_driver(vec![wall, bullet]);
        driver
            .advance_step(
                0.0,
                [PhysicsCommand::SetVelocity {
                    body: bodies[1],
                    velocity: Vec3::new(300.0, 0.0, 0.0),
                }],
            )
            .unwrap();
        steps(&mut driver, 10);
        assert_eq!(driver.world().body_is_held(bodies[0]), Some(true));
        assert!(position(&driver, bodies[1]).x < 100.0);
        assert_eq!(position(&driver, bodies[0]), Vec3::new(100.0, 6.5, 100.0));
        assert_eq!(velocity(&driver, bodies[0]), Vec3::ZERO);
    }

    #[test]
    fn held_body_keeps_impulses_and_drops_forces() {
        let (mut driver, bodies) = pending_driver(vec![ball(at(100.0, 2.0, 100.0))]);
        let body = bodies[0];
        steps(&mut driver, 1);
        for _ in 0..120 {
            driver
                .advance_step(
                    DT,
                    [PhysicsCommand::AddForce {
                        body,
                        force: Vec3::X * 1000.0,
                        point: None,
                    }],
                )
                .unwrap();
        }
        assert_eq!(velocity(&driver, body), Vec3::ZERO);
        driver
            .advance_step(
                DT,
                [
                    PhysicsCommand::SetVelocity {
                        body,
                        velocity: Vec3::Z,
                    },
                    PhysicsCommand::AddImpulse {
                        body,
                        impulse: Vec3::X * 2.0,
                        point: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(velocity(&driver, body), Vec3::new(2.0, 0.0, 1.0));
        assert_eq!(position(&driver, body), Vec3::new(100.0, 2.0, 100.0));
    }

    #[test]
    fn release_between_steps_with_several_substeps_applies_to_every_substep() {
        let (mut driver, bodies) = pending_driver(vec![ball(at(100.0, 3.0, 100.0))]);
        driver.advance_step(4.5 * DT, []).unwrap();
        assert_eq!(position(&driver, bodies[0]).y, 3.0);
        let result = driver
            .advance_step_with_changes(4.0 * DT, [ground(0.0), loaded()], [])
            .unwrap();
        assert_eq!(result.substeps, 4);
        assert!((velocity(&driver, bodies[0]).y + 4.0 * 9.81 * DT).abs() < 1.0e-4);
    }

    #[test]
    fn kinematic_platform_and_teleport_ignore_the_region() {
        let platform = BodyDesc::new(
            BodyKind::Kinematic,
            at(100.0, 0.0, 100.0),
            ColliderDesc::new(Shape::cuboid(Vec3::new(2.0, 0.2, 2.0)).unwrap()),
        );
        let (mut driver, bodies) = pending_driver(vec![platform, ball(at(50.0, 1.0, 50.0))]);
        steps(&mut driver, 1);
        assert_eq!(driver.world().body_is_held(bodies[1]), Some(true));
        driver
            .advance_step(
                DT,
                [
                    PhysicsCommand::KinematicTarget {
                        body: bodies[0],
                        pose: at(101.0, 0.0, 100.0).into(),
                    },
                    PhysicsCommand::Teleport {
                        body: bodies[1],
                        pose: at(60.0, 1.0, 50.0).into(),
                    },
                ],
            )
            .unwrap();
        assert_eq!(position(&driver, bodies[0]).x, 101.0);
        assert_eq!(position(&driver, bodies[1]), Vec3::new(60.0, 1.0, 50.0));
        // Телепорт из области снимает удержание на следующем подшаге.
        driver
            .advance_step(
                DT,
                [PhysicsCommand::Teleport {
                    body: bodies[1],
                    pose: at(-60.0, 1.0, 50.0).into(),
                }],
            )
            .unwrap();
        assert_eq!(driver.world().body_is_held(bodies[1]), Some(false));
        assert!(position(&driver, bodies[1]).y < 1.0);
    }

    #[test]
    fn joint_correction_cannot_move_a_body_held_over_pending_terrain() {
        use crate::{JointDesc, JointHandle, JointKind};
        let mut world = PhysicsWorld::default();
        let anchor = at(1.0, 3.0, 4.0);
        let mobile = at(-1.0, 3.0, 4.0);
        let held = world.insert_body(ball(anchor)).unwrap();
        let free = world.insert_body(ball(mobile)).unwrap();
        let joint = JointDesc::from_poses(
            JointKind::Fixed,
            (held, anchor),
            Some((free, mobile.into())),
            Vec3::ZERO,
            Vec3::Y,
        );
        world.insert_joint(JointHandle(1), joint).unwrap();
        world.set_pending_regions(PendingRegions::new(vec![region(0.0, 0.0).into()]));
        let mut driver = StepDriver::new(world, 60, 8).unwrap();
        driver
            .advance_step(
                DT,
                [PhysicsCommand::Teleport {
                    body: free,
                    pose: at(-2.0, 3.0, 4.0).into(),
                }],
            )
            .unwrap();
        assert_eq!(driver.world().body_is_held(held), Some(true));
        assert_eq!(position(&driver, held), anchor.position);
        assert!(position(&driver, free).x > -2.0);
    }

    #[test]
    fn disabled_collider_does_not_wait_for_unrequested_terrain() {
        let (mut driver, handles) = pending_driver(vec![ball(at(-40.0, 3.0, 40.0))]);
        let body = handles[0];
        driver
            .advance_step(
                DT,
                [
                    PhysicsCommand::SetColliderEnabled {
                        body,
                        enabled: false,
                    },
                    PhysicsCommand::Teleport {
                        body,
                        pose: at(40.0, 3.0, 40.0).into(),
                    },
                ],
            )
            .unwrap();
        steps(&mut driver, 3);
        assert_eq!(driver.world().body_is_held(body), Some(false));
        let y = position(&driver, body).y;
        assert!(y < 3.0);
        driver
            .advance_step(
                DT,
                [PhysicsCommand::SetColliderEnabled {
                    body,
                    enabled: true,
                }],
            )
            .unwrap();
        steps(&mut driver, 3);
        assert_eq!(driver.world().body_is_held(body), Some(true));
        assert_eq!(position(&driver, body).y, y);
    }

    #[test]
    fn character_waits_for_the_ground_and_walks_after_it_appears() {
        let controller = CharacterController::new(0.5, 1.0, 0.3, 45.0, 0.2, 0.01, 1.0).unwrap();
        let mut desc = BodyDesc::new(
            BodyKind::Kinematic,
            at(100.0, 1.2, 100.0),
            ColliderDesc::new(controller.capsule().unwrap()),
        );
        desc.character_controller = true;
        let (mut driver, bodies) = pending_driver(vec![desc]);
        let displacement = Vec3::new(0.1, -1.0, 0.0);
        let walk = |driver: &StepDriver| {
            controller
                .move_capsule(
                    &driver.world().query_snapshot().unwrap(),
                    bodies[0],
                    at(100.0, 1.2, 100.0),
                    displacement,
                )
                .unwrap()
        };
        let waiting = walk(&driver);
        assert_eq!(waiting.translation, Vec3::ZERO);
        assert!(waiting.grounded);
        driver
            .advance_step_with_changes(DT, [ground(0.0), loaded()], [])
            .unwrap();
        let walking = walk(&driver);
        assert!(walking.translation.x > 0.05);
        assert!(walking.translation.y > -0.3 && walking.grounded);
        assert_eq!(
            driver
                .world()
                .query_snapshot()
                .unwrap()
                .moving_bounds()
                .count(),
            1
        );
    }
}
