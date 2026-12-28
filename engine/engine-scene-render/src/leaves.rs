//! Visual falling leaves shared by the player, editor and Tree Generator.
use engine_physics::{Shape, object_world_transform, primitive_collider_shape};
use engine_render::{
    DrawCommand, MaterialId, MeshId, Renderer, TerrainFrame,
    terrain_foliage::{Wind, wind},
};
use engine_scene::{ViewOrigin, World, WorldPoint};
use glam::{Mat4, Quat, Vec3};

#[derive(Clone, Copy, Debug)]
pub struct Obstacle {
    /// Exact place of the collider object; the volume below is relative to it.
    position: WorldPoint,
    inverse: Mat4,
    half: Vec3,
    radius: f32,
}

impl Obstacle {
    pub fn ground() -> Self {
        Self {
            position: WorldPoint::default(),
            inverse: Mat4::from_translation(Vec3::Y),
            radius: 0.,
            half: Vec3::new(400., 1., 400.),
        }
    }
    // Both points are relative to `position`. Segment vs oriented box, including thin obstacles crossed in one frame.
    fn hit(self, start: Vec3, end: Vec3) -> bool {
        let a = self.inverse.transform_point3(start);
        let b = self.inverse.transform_point3(end);
        if self.radius > 0. {
            // The capsule is a finite cylinder with a sphere at each end.
            let h = self.half.y - self.radius;
            let d = b - a;
            let closest = |p: Vec3, delta: Vec3| {
                let t =
                    (-p.dot(delta) / delta.length_squared().max(f32::MIN_POSITIVE)).clamp(0., 1.);
                (p + delta * t).length_squared() <= self.radius * self.radius
            };
            if closest(a - Vec3::Y * h, d) || closest(a + Vec3::Y * h, d) {
                return true;
            }
            if h == 0. || a.y.min(b.y) > h || a.y.max(b.y) < -h {
                return false;
            }
            let (lo, hi) = if d.y.abs() < 1e-7 {
                (0., 1.)
            } else {
                let t = (-h - a.y) / d.y;
                let u = (h - a.y) / d.y;
                (t.min(u).max(0.), t.max(u).min(1.))
            };
            return closest((a + d * lo).with_y(0.), (d * (hi - lo)).with_y(0.));
        }
        let (mut enter, mut exit) = (0_f32, 1_f32);
        for i in 0..3 {
            let d = b[i] - a[i];
            if d.abs() < 1e-7 {
                if a[i].abs() > self.half[i] {
                    return false;
                }
            } else {
                let t = (-self.half[i] - a[i]) / d;
                let u = (self.half[i] - a[i]) / d;
                enter = enter.max(t.min(u));
                exit = exit.min(t.max(u));
            }
        }
        enter <= exit
    }
}

pub fn obstacles(world: &World) -> Vec<Obstacle> {
    world
        .objects()
        .iter()
        .filter_map(|object| {
            let c = object.collider.as_ref()?;
            if c.trigger || world.active_in_hierarchy(object.handle) != Some(true) {
                return None;
            }
            let transform = object_world_transform(world, object.handle).ok()?;
            let (half, radius) = match primitive_collider_shape(c.clone(), transform.scale).ok()? {
                Shape::Box { half_extents } => (half_extents, 0.),
                Shape::Sphere { radius } => (Vec3::splat(radius), radius),
                Shape::Capsule { radius, height } => {
                    (Vec3::new(radius, height * 0.5 + radius, radius), radius)
                }
                _ => return None,
            };
            let pose = transform.pose;
            let center = pose.rotation * (Vec3::from_array(c.offset) * transform.scale);
            Some(Obstacle {
                position: world.world_point(object.handle)?,
                inverse: Mat4::from_rotation_translation(pose.rotation, center).inverse(),
                half,
                radius,
            })
        })
        .take(256)
        .collect()
}

struct Leaf {
    mesh: MeshId,
    material: Option<MaterialId>,
    /// World place: leaves outlive the view origin of the frame that gave birth to them.
    position: WorldPoint,
    born: f64,
    phase: f32,
    size: f32,
}
#[derive(Default)]
pub struct LeafFall {
    active: bool,
    time: Option<f64>,
    leaves: Vec<Leaf>,
}
/// Path of a leaf over `dt`; `position` is relative to `origin`.
fn travel(origin: ViewOrigin, position: Vec3, wind: Wind, time: f64, phase: f32, dt: f32) -> Vec3 {
    let air = Vec3::from_array(wind::velocity(wind, time, origin, position.to_array()));
    (air * 0.32
        + Vec3::new(
            phase.sin() * 0.45,
            -1.15 + phase.cos() * 0.22,
            phase.cos() * 0.45,
        ))
        * dt
}
/// Birth offset of an instance: a hash of its exact place, equal in every view.
fn birth_offset(base: WorldPoint) -> f32 {
    let [x, y, z] = base.to_meters();
    (x * 7.31 + y * 2.71 + z * 3.17).rem_euclid(1.) as f32
}
fn age_at(born: f64, time: f64, lifetime: f32) -> Option<f32> {
    let age = (time - born) as f32;
    (0.0..lifetime).contains(&age).then_some(age)
}
fn births(
    previous: f64,
    time: f64,
    rate: f32,
    offset: f64,
    lifetime: f32,
) -> impl Iterator<Item = (u64, f64)> {
    let tick = |t: f64| (t * f64::from(rate) + offset).floor() as u64;
    // Only births still alive at this frame matter, even after a long pause.
    let start = tick(previous.max(time - f64::from(lifetime)));
    (start..tick(time)).map(move |index| (index, ((index + 1) as f64 - offset) / f64::from(rate)))
}
pub fn in_range(eye: Vec3, base: Vec3) -> bool {
    eye.distance_squared(base) <= 40. * 40.
}
impl LeafFall {
    pub fn active(&self) -> bool {
        self.active
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update<'a>(
        &mut self,
        renderer: &Renderer,
        draws: &[DrawCommand],
        terrains: &[TerrainFrame],
        origin: ViewOrigin,
        eye: Vec3,
        time: f64,
        wind: Wind,
        obstacles: impl FnOnce() -> &'a [Obstacle],
    ) -> Vec<DrawCommand> {
        let last = self.time.replace(time).unwrap_or(0.);
        if time < last {
            self.leaves.clear()
        }

        let mut sources = Vec::new();
        let mut add = |mesh, material, model: Mat4, base: WorldPoint| {
            if let Some(source) = renderer.leaf_source(mesh) {
                let distance = eye.distance_squared(model.w_axis.truncate());
                if in_range(eye, model.w_axis.truncate()) {
                    sources.push((distance, mesh, material, model, source, base));
                    if sources.len() == 128 {
                        sources.select_nth_unstable_by(64, |a, b| a.0.total_cmp(&b.0));
                        sources.truncate(64);
                    }
                }
            }
        };
        for draw in draws {
            add(
                draw.mesh,
                draw.material,
                Mat4::from_cols_array_2d(&draw.model),
                draw.position.unwrap_or_else(|| {
                    let [x, y, z, _] = draw.model[3];
                    WorldPoint::from_view(origin, [x, y, z])
                }),
            )
        }
        for terrain in terrains {
            renderer.terrain_leaf_sources(
                *terrain,
                origin,
                eye.to_array(),
                |mesh, material, i, align| {
                    let x = i.normal as i16 as f32 / 32767.;
                    let z = (i.normal >> 16) as i16 as f32 / 32767.;
                    let normal = Vec3::new(x, (1. - x * x - z * z).max(0.).sqrt(), z);
                    let up = Vec3::Y.lerp(normal, align).normalize_or(Vec3::Y);
                    let rotation =
                        Quat::from_rotation_arc(Vec3::Y, up) * Quat::from_rotation_y(i.yaw);
                    let base = terrain.origin.translated(i.position.map(f64::from));
                    let Some(position) = base.in_view(origin) else {
                        return;
                    };
                    add(
                        mesh,
                        material,
                        Mat4::from_scale_rotation_translation(
                            Vec3::splat(i.scale),
                            rotation,
                            position.into(),
                        ),
                        base,
                    );
                },
            );
        }
        self.active = !sources.is_empty();
        sources.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        sources.truncate(64);
        let obstacles = if sources.iter().any(|s| s.4.settings.collisions) {
            obstacles()
        } else {
            &[]
        };
        let obstacles: Vec<_> = obstacles
            .iter()
            .filter_map(|c| Some((*c, Vec3::from_array(c.position.in_view(origin)?))))
            .collect();
        self.leaves.retain(|leaf| {
            sources.iter().any(|s| {
                s.1 == leaf.mesh
                    && s.2 == leaf.material
                    && age_at(leaf.born, time, s.4.settings.lifetime).is_some()
            })
        });
        for &(_, mesh, material, model, source, base) in &sources {
            let offset = birth_offset(base);
            for (tick, born) in births(
                last,
                time,
                source.settings.rate,
                offset.into(),
                source.settings.lifetime,
            ) {
                if self.leaves.len() >= 512 {
                    break;
                }
                let seed = (tick as u32).wrapping_mul(2654435761) ^ offset.to_bits();
                let point = source.points[seed as usize % source.points.len()];
                self.leaves.push(Leaf {
                    mesh,
                    material,
                    position: base.translated(
                        model
                            .transform_vector3(point.into())
                            .to_array()
                            .map(f64::from),
                    ),
                    born,
                    phase: seed as f32 * 1.46e-9,
                    size: source.settings.size * model.y_axis.length(),
                });
            }
        }
        self.leaves.retain_mut(|leaf| {
            let Some((_, _, _, _, source, _)) = sources
                .iter()
                .find(|s| s.1 == leaf.mesh && s.2 == leaf.material)
            else {
                return false;
            };
            let Some(age) = age_at(leaf.born, time, source.settings.lifetime) else {
                return false;
            };
            let dt = (time - last.max(leaf.born)).max(0.) as f32;
            let Some(start) = leaf.position.in_view(origin).map(Vec3::from_array) else {
                return false;
            };
            let path = travel(origin, start, wind, time, leaf.phase + age * 3., dt);
            let hit = |(obstacle, place): &(Obstacle, Vec3)| {
                obstacle.hit(start - *place, start + path - *place)
            };
            if source.settings.collisions && obstacles.iter().any(hit) {
                return false;
            }
            leaf.position = leaf.position.translated(path.to_array().map(f64::from));
            true
        });
        self.leaves
            .iter()
            .filter_map(|leaf| {
                let position = leaf.position.in_view(origin)?;
                let angle = leaf.phase + (time - leaf.born) as f32 * 2.;
                let rotation = Quat::from_rotation_y(angle)
                    * Quat::from_rotation_x(0.85 + 0.65 * (angle * 1.7).sin());
                Some(DrawCommand {
                    layer: 0,
                    position: Some(leaf.position),
                    is_static: false,
                    mesh: renderer.leaf_source(leaf.mesh).unwrap().card,
                    material: leaf.material,
                    model: Mat4::from_scale_rotation_translation(
                        Vec3::splat(leaf.size),
                        rotation,
                        position.into(),
                    )
                    .to_cols_array_2d(),
                    previous_model: None,
                    wetness: None,
                    ripple_strength: None,
                    casts_shadow: false,
                    mesh_lod: 0,
                    lod_level: 0,
                    skin: None,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lifetime_uses_simulation_time_even_after_a_long_frame() {
        assert_eq!(age_at(10., 10., 2.), Some(0.));
        assert_eq!(age_at(10., 11.5, 2.), Some(1.5));
        assert_eq!(age_at(10., 12., 2.), None);
        assert_eq!(age_at(10., 9., 2.), None);
    }
    #[test]
    fn long_frames_keep_rate_and_distinct_ages() {
        let events = births(0., 0.5, 4., 0., 8.).collect::<Vec<_>>();
        assert_eq!(events, [(0, 0.25), (1, 0.5)]);
        assert_eq!(births(0., 1_000_000., 20., 0., 0.25).count(), 5);
        assert_eq!(births(0., 1_000_000., 20., 0., 30.).count(), 600);
    }
    #[test]
    fn scaled_primitives_follow_physics_with_signed_offsets() {
        for (shape, extent) in [("box", 2.), ("sphere", 4.), ("capsule", 3.)] {
            let source = format!(
                "[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='tree'\n[objects.transform]\nscale=[-2,4,3]\n[objects.collider]\nshape='{shape}'\noffset=[1,0,0]\nhalf_extents=[1,1,1]\nradius=1\nheight=2"
            );
            let doc = engine_scene::SceneDocument::parse("test.rvescene", &source).unwrap();
            let world = World::from_document(&doc).unwrap();
            let collider = obstacles(&world)[0];
            let p = Vec3::X * (-2. + extent - 0.01);
            assert!(collider.hit(p, p), "{shape}");
            let p = Vec3::X * (-2. - extent - 0.01);
            assert!(!collider.hit(p, p), "{shape}");
        }
    }
    #[test]
    fn birth_phase_and_obstacles_use_exact_places() {
        let far = WorldPoint::from_meters([1e7, 0., -1e7]);
        let next = far.translated([0.01, 0., 0.]);
        assert!((birth_offset(next) - birth_offset(far) - 0.0731).rem_euclid(1.) < 1e-3);
        let source = "[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='wall'\n[objects.collider]\nshape='box'\noffset=[1,0,0]\nhalf_extents=[0.5,1,1]";
        let doc = engine_scene::SceneDocument::parse("test.rvescene", source).unwrap();
        let mut world = World::from_document(&doc).unwrap();
        let wall = world.handle("wall").unwrap();
        world
            .set_exact_world_position(wall, next.exact().unwrap())
            .unwrap();
        world.recalculate_world_matrices();
        let obstacle = obstacles(&world)[0];
        assert_eq!(obstacle.position, next);
        // The wall starts half a metre from its object, to the centimetre.
        assert!(!obstacle.hit(Vec3::X * 0.4, Vec3::X * 0.49));
        assert!(obstacle.hit(Vec3::X * 0.4, Vec3::X * 0.51));
    }
    #[test]
    fn rate_pause_and_wind() {
        assert_eq!(births(0., 1., 4., 0.3, 8.).count(), 4);
        assert_eq!(births(1., 1., 4., 0.3, 8.).count(), 0);
        let calm = travel(
            ViewOrigin::Absolute,
            Vec3::ZERO,
            Wind::default(),
            0.,
            0.,
            1.,
        );
        let gust = travel(
            ViewOrigin::Absolute,
            Vec3::ZERO,
            Wind {
                direction: 90.,
                strength: 5.,
                ..Default::default()
            },
            0.,
            0.,
            1.,
        );
        assert!(calm.y < 0. && gust.x > calm.x + 1.);
    }
    #[test]
    fn round_contacts_exclude_box_corners() {
        let sphere = Obstacle {
            position: WorldPoint::default(),
            inverse: Mat4::IDENTITY,
            half: Vec3::ONE,
            radius: 1.,
        };
        let capsule = Obstacle {
            half: Vec3::new(1., 3., 1.),
            ..sphere
        };
        assert!(!sphere.hit(Vec3::new(0.9, 0.9, 0.), Vec3::new(0.9, 0.9, 1.)));
        assert!(sphere.hit(-Vec3::Y * 2., Vec3::Y * 2.));
        assert!(capsule.hit(-Vec3::X * 2., Vec3::X * 2.));
        assert!(!capsule.hit(Vec3::Y * 4., Vec3::Y * 3.1));
    }
    #[test]
    fn swept_contact_respects_transform() {
        let obstacle = Obstacle {
            position: WorldPoint::default(),
            radius: 0.,
            inverse: Mat4::from_translation(-Vec3::X * 3.),
            half: Vec3::new(1., 0.01, 1.),
        };
        assert!(obstacle.hit(Vec3::new(3., 1., 0.), Vec3::new(3., -1., 0.)));
        assert!(!obstacle.hit(Vec3::Y, -Vec3::Y));
    }
}
