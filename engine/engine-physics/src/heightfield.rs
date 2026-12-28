use glam::Vec3;

use crate::ray::{ray_aabb, ray_triangle};
use crate::{Aabb, GeometryError, Ray, RayHit};

/// Regular height grid in metres, relative to the chunk base.
#[derive(Clone, Debug, PartialEq)]
pub struct HeightField {
    cells_x: usize,
    cells_z: usize,
    cell_size: f32,
    heights: Vec<f32>,
    bounds: Aabb,
}

impl HeightField {
    pub fn new(
        cells_x: usize,
        cells_z: usize,
        cell_size: f32,
        heights: Vec<f32>,
    ) -> Result<Self, GeometryError> {
        let count = cells_x
            .checked_add(1)
            .and_then(|x| cells_z.checked_add(1).and_then(|z| x.checked_mul(z)));
        if cells_x == 0
            || cells_z == 0
            || count != Some(heights.len())
            || cells_x
                .checked_mul(cells_z)
                .is_none_or(|n| n > u32::MAX as usize / 2)
            || cell_size <= 0.0
        {
            return Err(GeometryError::InvalidDimensions);
        }
        if !cell_size.is_finite() || heights.iter().any(|h| !h.is_finite()) {
            return Err(GeometryError::NonFiniteInput);
        }
        let min = heights.iter().copied().fold(f32::INFINITY, f32::min);
        let max = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let bounds = Aabb::new(
            Vec3::new(0.0, min, 0.0),
            Vec3::new(cells_x as f32 * cell_size, max, cells_z as f32 * cell_size),
        )?;
        Ok(Self {
            cells_x,
            cells_z,
            cell_size,
            heights,
            bounds,
        })
    }

    pub fn from_chunk(
        chunk: &engine_terrain::TerrainChunk,
        desc: &engine_terrain::TerrainDesc,
    ) -> Result<Self, GeometryError> {
        if !desc.height_step.is_finite() || desc.height_step <= 0.0 {
            return Err(GeometryError::InvalidDimensions);
        }
        let mut heights = Vec::new();
        for z in 0..=engine_terrain::CHUNK_CELLS {
            for x in 0..=engine_terrain::CHUNK_CELLS {
                let height = chunk
                    .height_q(x, z)
                    .ok_or(GeometryError::InvalidDimensions)?
                    - i64::from(chunk.base());
                heights.push((height as f64 * desc.height_step) as f32);
            }
        }
        Self::new(
            engine_terrain::CHUNK_CELLS,
            engine_terrain::CHUNK_CELLS,
            desc.cell_size as f32,
            heights,
        )
    }

    /// BLAKE3 of everything that defines the shape: grid size, cell size and heights.
    pub(crate) fn content_hash(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(12 + self.heights.len() * 4);
        bytes.extend_from_slice(&(self.cells_x as u32).to_le_bytes());
        bytes.extend_from_slice(&(self.cells_z as u32).to_le_bytes());
        bytes.extend_from_slice(&self.cell_size.to_le_bytes());
        for height in &self.heights {
            bytes.extend_from_slice(&height.to_le_bytes());
        }
        *blake3::hash(&bytes).as_bytes()
    }

    pub fn bounds(&self) -> Aabb {
        self.bounds
    }

    /// Треугольники поверхности в локальных координатах чанка, по два на клетку.
    pub fn triangles(&self) -> impl Iterator<Item = [Vec3; 3]> + '_ {
        (0..(self.cells_x * self.cells_z * 2) as u32).map(|id| self.triangle(id))
    }

    pub(crate) fn triangle(&self, id: u32) -> [Vec3; 3] {
        let cell = id as usize / 2;
        let x = cell % self.cells_x;
        let z = cell / self.cells_x;
        let vertex = |x: usize, z: usize| {
            Vec3::new(
                x as f32 * self.cell_size,
                self.heights[z * (self.cells_x + 1) + x],
                z as f32 * self.cell_size,
            )
        };
        if id.is_multiple_of(2) {
            [vertex(x, z), vertex(x + 1, z + 1), vertex(x + 1, z)]
        } else {
            [vertex(x, z), vertex(x, z + 1), vertex(x + 1, z + 1)]
        }
    }

    pub(crate) fn query_aabb(&self, query: Aabb) -> Vec<u32> {
        if !self.bounds.overlaps(query) {
            return Vec::new();
        }
        let lo_x = ((query.min.x / self.cell_size).ceil() - 1.0).max(0.0) as usize;
        let lo_z = ((query.min.z / self.cell_size).ceil() - 1.0).max(0.0) as usize;
        let hi_x = (query.max.x / self.cell_size).floor().max(0.0) as usize;
        let hi_z = (query.max.z / self.cell_size).floor().max(0.0) as usize;
        let mut ids = Vec::new();
        for z in lo_z..=hi_z.min(self.cells_z - 1) {
            for x in lo_x..=hi_x.min(self.cells_x - 1) {
                for half in 0..2 {
                    ids.push(((z * self.cells_x + x) * 2 + half) as u32);
                    if ids.len() > crate::MAX_MESH_CANDIDATES {
                        return ids;
                    }
                }
            }
        }
        ids
    }

    /// Visits cells in ray order; candidate limits for volume queries do not apply.
    pub fn raycast(&self, ray: &Ray) -> Option<RayHit> {
        if !ray.is_valid() {
            return None;
        }
        let (start, end) = ray_aabb(ray, self.bounds, ray.max_distance)?;
        let point = ray.point_at(start);
        let mut cell = [
            (point.x / self.cell_size).floor() as isize,
            (point.z / self.cell_size).floor() as isize,
        ];
        let dimensions = [self.cells_x as isize, self.cells_z as isize];
        let axes = [0, 2];
        let mut next = [f64::INFINITY; 2];
        let mut delta = [f64::INFINITY; 2];
        let mut step = [0; 2];
        for i in 0..2 {
            cell[i] = cell[i].clamp(0, dimensions[i] - 1);
            let d = ray.direction[axes[i]] as f64;
            if d != 0.0 {
                step[i] = if d > 0.0 { 1 } else { -1 };
                let boundary = cell[i] + isize::from(d > 0.0);
                next[i] =
                    (boundary as f64 * self.cell_size as f64 - ray.origin[axes[i]] as f64) / d;
                delta[i] = self.cell_size as f64 / d.abs();
            }
        }
        let mut closest: Option<RayHit> = None;
        loop {
            // Include neighbours at grid boundaries, including vertical rays and corners.
            for z in (cell[1] - 1).max(0)..=(cell[1] + 1).min(dimensions[1] - 1) {
                for x in (cell[0] - 1).max(0)..=(cell[0] + 1).min(dimensions[0] - 1) {
                    for half in 0..2 {
                        let id = ((z as usize * self.cells_x + x as usize) * 2 + half) as u32;
                        if let Some(hit) = ray_triangle(ray, self.triangle(id), Some(id))
                            && closest.is_none_or(|old| {
                                hit.distance < old.distance
                                    || (hit.distance == old.distance
                                        && hit.triangle_index < old.triangle_index)
                            })
                        {
                            closest = Some(hit);
                        }
                    }
                }
            }
            let distance = next[0].min(next[1]);
            if distance > end as f64
                || !distance.is_finite()
                || closest.is_some_and(|hit| (hit.distance as f64) < distance)
            {
                return closest;
            }
            for i in 0..2 {
                if next[i] == distance {
                    cell[i] += step[i];
                    next[i] += delta[i];
                }
            }
            if (0..2).any(|i| cell[i] < 0 || cell[i] >= dimensions[i]) {
                return closest;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BodyDesc, Hull, PhysicsWorld, Pose, QueryFilter, QueryOverrides, Shape};
    use glam::{DVec3, Quat};
    use std::sync::Arc;

    fn flat() -> Shape {
        Shape::HeightField(Arc::new(
            HeightField::new(8, 8, 1.0, vec![0.0; 81]).unwrap(),
        ))
    }

    #[test]
    fn dimensions_and_finite_bounds_are_validated() {
        assert!(HeightField::new(0, 1, 1.0, vec![0.0; 2]).is_err());
        assert!(HeightField::new(1, 1, 0.0, vec![0.0; 4]).is_err());
        assert!(HeightField::new(1, 1, 1.0, vec![0.0; 3]).is_err());
        assert!(HeightField::new(usize::MAX, 1, 1.0, vec![]).is_err());
        assert!(HeightField::new(1, 1, 1.0, vec![f32::NAN; 4]).is_err());
        assert!(flat().support(Vec3::Y).unwrap().is_none());
        assert!(flat().mass_properties(1.0).is_err());
        assert!(
            BodyDesc::dynamic(flat(), Pose::IDENTITY, 1.0)
                .validate()
                .is_err()
        );
    }

    #[test]
    fn terrain_heights_and_rays_match_for_positive_and_negative_bases() {
        for base in [-400, 120] {
            let desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                0,
                "Ground",
                "/ground.png",
            )]);
            let mut chunk =
                engine_terrain::TerrainChunk::new(engine_terrain::ChunkCoord::new(0, 0), 0)
                    .unwrap();
            let values: Vec<_> = (0..=256)
                .flat_map(|z| (0..=256).map(move |x| base + ((x * 7 + z * 13) % 23) as i64))
                .collect();
            chunk.replace_heights_q(&values).unwrap();
            let field = HeightField::from_chunk(&chunk, &desc).unwrap();
            let pose = Pose::new(
                Vec3::Y * (chunk.base() as f64 * desc.height_step) as f32,
                Quat::IDENTITY,
            )
            .unwrap();
            let shape = Shape::HeightField(Arc::new(field));
            let mut terrain = engine_terrain::Terrain::new(desc.clone()).unwrap();
            terrain.insert_chunk(chunk).unwrap();
            for (x, z) in [
                (0.2, 0.7),
                (0.8, 0.3),
                (0.5, 0.5),
                (0.0, 0.0),
                (256.0, 256.0),
                (17.0, 18.0),
            ] {
                let x = x * desc.cell_size;
                let z = z * desc.cell_size;
                let expected = terrain.height_at(x, z).unwrap();
                let ray = Ray::new(Vec3::new(x as f32, 100.0, z as f32), -Vec3::Y, 200.0).unwrap();
                let hit = crate::raycast(&ray, &shape, pose).unwrap().unwrap();
                assert!(
                    (hit.point.y as f64 - expected).abs() < 2e-5,
                    "{x},{z}: {hit:?} != {expected}"
                );
                let terrain_hit = terrain
                    .raycast(DVec3::new(x, 100.0, z), -DVec3::Y, 200.0)
                    .unwrap();
                assert!((hit.distance as f64 - terrain_hit.0).abs() < 2e-5);
            }
        }
    }

    #[test]
    fn convex_contacts_overlap_and_cast_use_heightfield_triangles() {
        let hull = Hull::from_points(&[
            -Vec3::ONE,
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, -1.0, 1.0),
        ])
        .unwrap();
        let shapes = [
            Shape::sphere(0.5).unwrap(),
            Shape::cuboid(Vec3::splat(0.5)).unwrap(),
            Shape::capsule(0.3, 0.5).unwrap(),
            Shape::ConvexHull(Arc::new(hull)),
        ];
        let field = flat();
        let mut world = PhysicsWorld::default();
        let body = world
            .insert_body(BodyDesc::static_collider(field.clone(), Pose::IDENTITY))
            .unwrap();
        let snapshot = world.query_snapshot().unwrap();
        for shape in shapes {
            let pose = Pose::new(Vec3::new(3.4, 0.45, 3.3), Quat::IDENTITY).unwrap();
            let contact = crate::collide(&shape, pose, &field, Pose::IDENTITY)
                .unwrap()
                .unwrap();
            assert!(contact.normal.y < -0.9, "{contact:?}");
            assert!(
                crate::collide(&field, Pose::IDENTITY, &shape, pose)
                    .unwrap()
                    .unwrap()
                    .normal
                    .y
                    > 0.9
            );
            assert_eq!(
                snapshot
                    .overlap(
                        &shape,
                        pose,
                        QueryFilter::default(),
                        QueryOverrides::default()
                    )
                    .unwrap(),
                vec![body]
            );
            let start = Pose::new(Vec3::new(3.4, 5.0, 3.3), Quat::IDENTITY).unwrap();
            assert!(
                crate::collide(&shape, start, &field, Pose::IDENTITY)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                snapshot
                    .shape_cast(&shape, start, -Vec3::Y * 10.0, 0.01, QueryFilter::default())
                    .unwrap()
                    .unwrap()
                    .body,
                body
            );
        }
    }

    #[test]
    fn dda_long_ray_has_no_candidate_limit() {
        let field = HeightField::new(4004, 1, 0.25, vec![0.0; 8010]).unwrap();
        let ray = Ray::new(
            Vec3::new(0.0, 1.0, 0.1),
            Vec3::new(1000.0, -1.0, 0.0),
            1001.0,
        )
        .unwrap();
        let hit = field.raycast(&ray).unwrap();
        assert!((hit.point.x - 1000.0).abs() < 0.1);
    }
}

#[cfg(test)]
mod world_tests {
    use super::*;
    use crate::{BodyDesc, PhysicsCommand, PhysicsWorld, Pose, Shape, StepDriver, TriMesh};
    use glam::Quat;
    use std::sync::Arc;

    #[test]
    fn ccd_stops_fast_sphere_at_heightfield() {
        let field = Shape::HeightField(Arc::new(
            HeightField::new(8, 8, 1.0, vec![0.0; 81]).unwrap(),
        ));
        let mut world = PhysicsWorld::default();
        world
            .insert_body(BodyDesc::static_collider(field, Pose::IDENTITY))
            .unwrap();
        let body = world
            .insert_body(BodyDesc::dynamic(
                Shape::sphere(0.1).unwrap(),
                Pose::new(Vec3::new(3.5, 2.0, 3.5), Quat::IDENTITY).unwrap(),
                1.0,
            ))
            .unwrap();
        let mut driver = StepDriver::new(world, 60, 8).unwrap();
        driver
            .advance_step(
                0.0,
                [PhysicsCommand::SetVelocity {
                    body,
                    velocity: -Vec3::Y * 300.0,
                }],
            )
            .unwrap();
        for _ in 0..10 {
            driver.advance_step(1.0 / 60.0, []).unwrap();
        }
        assert!(driver.world().body_pose(body).unwrap().position.y >= 0.09);
    }

    #[test]
    fn large_box_degrades_and_nonconvex_trigger_is_skipped() {
        let field = Shape::HeightField(Arc::new(
            HeightField::new(256, 256, 0.25, vec![0.0; 257 * 257]).unwrap(),
        ));
        let mut world = PhysicsWorld::default();
        world
            .insert_body(BodyDesc::static_collider(field.clone(), Pose::IDENTITY))
            .unwrap();
        world
            .insert_body(BodyDesc::dynamic(
                Shape::cuboid(Vec3::new(30.0, 0.5, 30.0)).unwrap(),
                Pose::new(Vec3::new(32.0, 0.4, 32.0), Quat::IDENTITY).unwrap(),
                1.0,
            ))
            .unwrap();
        let mut trigger = BodyDesc::static_collider(
            Shape::TriMesh(Arc::new(
                TriMesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Z], vec![[0, 1, 2]]).unwrap(),
            )),
            Pose::IDENTITY,
        );
        trigger.collider.trigger = true;
        world.insert_body(trigger).unwrap();
        let mut driver = StepDriver::new(world, 60, 8).unwrap();
        let result = driver.advance_step(1.0 / 60.0, []).unwrap();
        assert!(result.skipped_pairs > 0);
        assert!(matches!(
            crate::collide(&field, Pose::IDENTITY, &field, Pose::IDENTITY),
            Err(crate::NarrowphaseError::NonConvexPair)
        ));
    }
}

#[cfg(test)]
mod character_tests {
    use super::*;
    use crate::{BodyDesc, BodyHandle, CharacterController, PhysicsWorld, Pose, Shape};
    use glam::Quat;
    use std::sync::Arc;

    #[test]
    fn character_crosses_internal_cell_edges_on_heightfield() {
        let field = Shape::HeightField(Arc::new(
            HeightField::new(16, 4, 1.0, vec![0.0; 85]).unwrap(),
        ));
        let mut world = PhysicsWorld::default();
        world
            .insert_body(BodyDesc::static_collider(field, Pose::IDENTITY))
            .unwrap();
        let snapshot = world.query_snapshot().unwrap();
        let controller = CharacterController::new(0.25, 0.5, 0.0, 45.0, 0.2, 0.01, 1.5).unwrap();
        let mut pose = Pose::new(Vec3::new(1.5, 0.51, 1.5), Quat::IDENTITY).unwrap();
        for _ in 0..60 {
            let result = controller
                .move_capsule(
                    &snapshot,
                    BodyHandle(u64::MAX),
                    pose,
                    Vec3::new(0.1, -0.02, 0.0),
                )
                .unwrap();
            pose.position += result.translation;
            assert!(result.grounded, "{result:?}");
            assert!((pose.position.y - 0.51).abs() < 0.02, "{pose:?}");
        }
        assert!(pose.position.x > 7.4, "{pose:?}");
    }
}

#[cfg(test)]
mod deep_overlap_tests {
    use super::*;
    use crate::{Pose, Shape};
    use glam::Quat;
    use std::sync::Arc;

    #[test]
    fn plateau_edge_keeps_sphere_contacts_vertical() {
        for angle in [60.0_f32, 30.0, 10.0] {
            let heights = (0..9)
                .flat_map(|_| {
                    (0..9).map(|x| -((x as f32 - 4.0).max(0.0)) * angle.to_radians().tan())
                })
                .collect();
            let field = Shape::HeightField(Arc::new(HeightField::new(8, 8, 1.0, heights).unwrap()));
            for dx in [0.02, 0.0] {
                let sphere = Shape::sphere(0.3).unwrap();
                let pose = Pose::new(Vec3::new(4.0 - dx, 0.297, 3.5), Quat::IDENTITY).unwrap();
                let contact = crate::collide(&sphere, pose, &field, Pose::IDENTITY)
                    .unwrap()
                    .unwrap();
                let depth = contact
                    .contacts
                    .iter()
                    .map(|point| point.penetration)
                    .fold(0.0_f32, f32::max);
                println!(
                    "angle={angle} dx={dx}: normal={:?}, depth={depth}",
                    contact.normal
                );
                assert!((contact.normal + Vec3::Y).length() < 1e-4, "{contact:?}");
                assert!((depth - 0.003).abs() < 1e-5, "{contact:?}");
                if angle == 60.0 {
                    let mut world = crate::PhysicsWorld::default();
                    world
                        .insert_body(crate::BodyDesc::static_collider(
                            field.clone(),
                            Pose::IDENTITY,
                        ))
                        .unwrap();
                    let body = world
                        .insert_body(crate::BodyDesc::dynamic(sphere, pose, 1.0))
                        .unwrap();
                    let mut driver = crate::StepDriver::new(world, 60, 8).unwrap();
                    for _ in 0..30 {
                        driver.advance_step(1.0 / 60.0, []).unwrap();
                    }
                    assert!(
                        (driver.world().body_pose(body).unwrap().position.x - pose.position.x)
                            .abs()
                            < 1e-4
                    );
                    let velocity = driver.world().body_velocity(body).unwrap();
                    assert!(
                        velocity.x.abs() < 1e-4 && velocity.z.abs() < 1e-4,
                        "{velocity:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn below_surface_contacts_push_up() {
        let field = Shape::HeightField(Arc::new(
            HeightField::new(8, 8, 1.0, vec![0.0; 81]).unwrap(),
        ));
        for (shape, expected) in [
            (Shape::sphere(0.3).unwrap(), 0.35),
            (Shape::cuboid(Vec3::splat(0.3)).unwrap(), 0.35),
            (Shape::capsule(0.3, 0.5).unwrap(), 0.6),
        ] {
            let pose = Pose::new(Vec3::new(3.4, -0.05, 3.3), Quat::IDENTITY).unwrap();
            let contact = crate::collide(&shape, pose, &field, Pose::IDENTITY)
                .unwrap()
                .unwrap();
            assert!(contact.normal.y < -0.9, "{contact:?}");
            assert!(
                contact
                    .contacts
                    .iter()
                    .any(|point| (point.penetration - expected).abs() < 0.01),
                "{contact:?}"
            );
        }
        let mut world = crate::PhysicsWorld::default();
        world
            .insert_body(crate::BodyDesc::static_collider(field, Pose::IDENTITY))
            .unwrap();
        let body = world
            .insert_body(crate::BodyDesc::dynamic(
                Shape::sphere(0.3).unwrap(),
                Pose::new(Vec3::new(3.4, -0.05, 3.3), Quat::IDENTITY).unwrap(),
                1.0,
            ))
            .unwrap();
        let mut driver = crate::StepDriver::new(world, 60, 8).unwrap();
        for _ in 0..20 {
            driver.advance_step(1.0 / 60.0, []).unwrap();
        }
        assert!(driver.world().body_pose(body).unwrap().position.y > 0.25);
        let controller =
            crate::CharacterController::new(0.25, 0.5, 0.0, 45.0, 0.2, 0.01, 1.5).unwrap();
        let snapshot = driver.world().query_snapshot().unwrap();
        let pose = Pose::new(Vec3::new(1.5, 0.5 - 1e-4, 1.5), Quat::IDENTITY).unwrap();
        let result = controller
            .move_capsule(&snapshot, crate::BodyHandle(u64::MAX), pose, Vec3::ZERO)
            .unwrap();
        assert!(pose.position.y + result.translation.y >= 0.5, "{result:?}");
    }

    #[test]
    fn capsule_deep_overlap_normal_points_toward_heightfield() {
        let field = Shape::HeightField(Arc::new(
            HeightField::new(8, 8, 1.0, vec![0.0; 81]).unwrap(),
        ));
        let capsule = Shape::capsule(0.3, 0.5).unwrap();
        let pose = Pose::new(Vec3::new(3.4, 0.1, 3.3), Quat::IDENTITY).unwrap();
        let contact = crate::collide(&capsule, pose, &field, Pose::IDENTITY)
            .unwrap()
            .unwrap();
        assert!(contact.normal.y < -0.9, "{contact:?}");
    }
}
