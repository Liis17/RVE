//! Play owns the saved versions for the lifetime of the scene. Physics and
//! scripts advance together, before sending the matching step to the worker.
use super::*;
use crate::terrain_edit::pages::{CACHE_PAGES, Pages};
use engine_physics::query::TerrainMotion;
use engine_physics::{MAX_TERRAIN_BODIES, PhysicsSceneError, TerrainChunkShape};
use engine_scene_render::terrain_stream::Plan;
use engine_terrain::{ChunkCoord, TerrainChunk};
use std::collections::HashMap;

pub(super) type Snapshots = HashMap<String, engine_script::TerrainSnapshot>;
type Full = BTreeMap<ChunkCoord, Arc<TerrainChunk>>;

#[derive(Clone, Default)]
struct RecentLeaves {
    pages: Arc<BTreeMap<ChunkCoord, Arc<engine_terrain::TerrainFarChunk>>>,
    order: std::collections::VecDeque<ChunkCoord>,
}

#[derive(Default)]
pub(super) struct Streams {
    paths: BTreeMap<String, Stream>,
    snapshots: Snapshots,
}
#[derive(Default)]
struct Placements {
    cameras: Vec<[f64; 2]>,
    colliding: Vec<([f64; 3], u32)>,
}
struct Demand {
    full: BTreeSet<ChunkCoord>,
    bodies: BTreeSet<ChunkCoord>,
    priority: Vec<ChunkCoord>,
}
struct Stream {
    data: Arc<Pages>,
    chunks: Arc<Full>,
    leaves: RecentLeaves,
    bodies: BTreeSet<ChunkCoord>,
    near_bodies: Vec<ChunkCoord>,
    collides: bool,
}
impl Stream {
    fn snapshot(&self) -> engine_script::TerrainSnapshot {
        engine_script::TerrainSnapshot::Regional {
            coverage: self.data.coverage.clone(),
            chunks: self.chunks.clone(),
            stale: Arc::default(),
            leaves: self.leaves.pages.clone(),
        }
    }

    /// Script sampling interpolates the decimated heights and weights of one
    /// chunk. It never reads the renderer's normal map. Downsample only the
    /// verified full pages leaving this CPU window, with no extra source I/O.
    fn evict(&self, next: &Full, capacity: usize) -> Result<RecentLeaves, String> {
        let mut recent = self.leaves.clone();
        let mut desc = crate::terrain_edit::pages::header(self.data.desc());
        desc.chunks.extend(
            self.chunks
                .keys()
                .filter(|c| !next.contains_key(c))
                .copied(),
        );
        if desc.chunks.is_empty() {
            return Ok(recent);
        }
        let sources = desc
            .chunks
            .iter()
            .map(|&coord| {
                self.data
                    .pinned_source(coord)
                    .map(|s| (coord, s))
                    .ok_or_else(|| format!("missing pinned Play chunk {coord}"))
            })
            .collect::<Result<_, _>>()?;
        let far = engine_terrain::TerrainFar::from_sources(&desc, None, &sources, |c| {
            Ok(self.chunks[&c].as_ref())
        })
        .map_err(|e| e.to_string())?;
        let leaves = Arc::make_mut(&mut recent.pages);
        for page in far.chunks() {
            let c = page.coord();
            if leaves.insert(c, Arc::new(page.clone())).is_some() {
                recent.order.retain(|&old| old != c);
            }
            recent.order.push_back(c);
            if recent.order.len() > capacity
                && let Some(old) = recent.order.pop_front()
            {
                leaves.remove(&old);
            }
        }
        Ok(recent)
    }

    fn support(&self, chunks: &Full, c: ChunkCoord) -> Result<TerrainChunkShape, String> {
        let chunk = match chunks.get(&c) {
            Some(chunk) => chunk.clone(),
            None => self.data.read(c)?,
        };
        TerrainChunkShape::from_chunk(&chunk, self.data.desc()).map_err(|e| e.to_string())
    }

    fn load(&self, desired: &BTreeSet<ChunkCoord>) -> Result<Arc<Full>, String> {
        let mut next = BTreeMap::new();
        for &c in desired {
            next.insert(
                c,
                match self.chunks.get(&c) {
                    Some(chunk) => chunk.clone(),
                    None => self.data.read(c)?,
                },
            );
        }
        Ok(Arc::new(next))
    }
}
impl Demand {
    fn from_plan(plan: Plan, camera_count: usize, capacity: usize, body_count: usize) -> Self {
        let priority: Vec<_> = plan
            .bodies
            .iter()
            .copied()
            .take(plan.under_count.min(capacity))
            .collect();
        // A large body may need many heightfields. The script snapshot still
        // has a bounded working set independent of the physics safety limit.
        let nearest = camera_count.min(plan.full.len());
        let mut full = BTreeSet::new();
        for &c in plan.full[..nearest]
            .iter()
            .chain(&priority)
            .chain(&plan.full[nearest..])
        {
            full.insert(c);
            if full.len() == capacity {
                break;
            }
        }
        Self {
            full,
            bodies: plan.bodies.into_iter().take(body_count).collect(),
            priority,
        }
    }
}
impl Streams {
    pub fn register(&mut self, path: &str, pages: &Arc<Pages>, collides: bool) {
        let stream = self.paths.entry(path.to_owned()).or_insert_with(|| Stream {
            data: pages.clone(),
            chunks: Arc::default(),
            leaves: RecentLeaves::default(),
            bodies: BTreeSet::new(),
            near_bodies: Vec::new(),
            collides: false,
        });
        stream.collides |= collides;
    }
    pub fn shape(&self, path: &str, c: ChunkCoord) -> Result<TerrainChunkShape, PhysicsSceneError> {
        let Some(s) = self.paths.get(path) else {
            return Err(PhysicsSceneError::MissingTerrain(path.to_owned()));
        };
        let chunk = s.data.read(c).map_err(PhysicsSceneError::MissingTerrain)?;
        TerrainChunkShape::from_chunk(&chunk, s.data.desc())
    }
    pub fn priority(&self, path: &str) -> &[ChunkCoord] {
        self.paths.get(path).map_or(&[], |s| &s.near_bodies)
    }
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
    fn capacity(&self) -> usize {
        (CACHE_PAGES / self.paths.len().max(1)).max(4)
    }
    /// Resolve placements once per step. Reserve every mandatory support
    /// across all paths before spending spare slots near cameras or reading files.
    fn demands(
        &self,
        world: &World,
        moving: &[TerrainMotion],
        snapshots: &Snapshots,
    ) -> Result<Vec<Demand>, String> {
        let eye = world
            .world_point(world.active_camera())
            .map(|p| p.to_meters());
        let mut placements = BTreeMap::<&str, Placements>::new();
        let mut available = MAX_TERRAIN_BODIES;
        let reserve = |left: &mut usize, path: &str, n: usize| -> Result<(), String> {
            *left = left.checked_sub(n).ok_or_else(|| {
                format!("{path}: scene requires more than {MAX_TERRAIN_BODIES} terrain colliders")
            })?;
            Ok(())
        };
        for o in world.objects() {
            let Some(t) = &o.terrain else {
                continue;
            };
            if world.active_in_hierarchy(o.handle) != Some(true) {
                continue;
            }
            let Some(origin) = world.world_point(o.handle).map(|p| p.to_meters()) else {
                continue;
            };
            let path = t.terrain.as_str();
            if let Some(engine_script::TerrainSnapshot::Full(full)) = snapshots.get(path) {
                if t.collides {
                    reserve(&mut available, path, full.desc().chunks.len())?;
                }
                continue;
            }
            let p = placements.entry(path).or_default();
            if t.collides {
                p.colliding.push((origin, u32::from(o.layer)));
            }
            if let Some(eye) = eye {
                p.cameras.push([eye[0] - origin[0], eye[2] - origin[2]]);
            }
        }
        let capacity = self.capacity();
        let mut plans = Vec::with_capacity(self.paths.len());
        for (path, s) in &self.paths {
            let p = placements.remove(path.as_str()).unwrap_or_default();
            let plan = s.data.area.plan_with_layers(
                &p.cameras,
                &p.colliding,
                moving,
                capacity,
                &|c| s.chunks.contains_key(&c),
                &s.bodies,
            );
            reserve(
                &mut available,
                path,
                plan.under_count.saturating_mul(p.colliding.len()),
            )?;
            plans.push((plan, p.cameras.len(), p.colliding.len()));
        }
        Ok(plans
            .into_iter()
            .map(|(plan, cameras, instances)| {
                let extra = capacity
                    .min(plan.bodies.len())
                    .saturating_sub(plan.under_count)
                    .min(available.checked_div(instances).unwrap_or(0));
                available -= extra * instances;
                let required = plan.under_count;
                Demand::from_plan(plan, cameras, capacity, required + extra)
            })
            .collect())
    }

    pub fn prepare(
        &mut self,
        world: &World,
        desc: &PhysicsSceneDesc,
        mut moving: Vec<TerrainMotion>,
        cache: &mut ShapeCache,
        snapshots: &mut Snapshots,
    ) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        moving.extend(desc.terrain_demand_for_layer(None));
        let demands = self.demands(world, &moving, snapshots)?;
        for ((path, s), demand) in self.paths.iter_mut().zip(demands) {
            s.data.freeze_for_play()?;
            s.chunks = s.load(&demand.full)?;
            let shapes = demand
                .bodies
                .iter()
                .map(|&c| s.support(&s.chunks, c))
                .collect::<Result<Vec<_>, _>>()?;
            if s.collides {
                cache.set_streamed_chunks(path, shapes);
            }
            s.bodies = demand.bodies;
            s.near_bodies = demand.priority;
            snapshots.insert(path.clone(), s.snapshot());
        }
        self.snapshots = snapshots.clone();
        Ok(())
    }

    pub fn update(
        &mut self,
        world: &mut World,
        host: &mut ScriptHost,
        physics: &mut PlayPhysics,
        commands: &[PhysicsCommand],
    ) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        world.recalculate_world_matrices();
        let mut moving = physics
            .snapshot
            .terrain_demand_after(&physics.changes, commands)
            .map_err(|e| e.to_string())?;
        moving.extend(
            host.drain_terrain_controllers(physics.sync.bindings())
                .into_values()
                .flatten()
                .map(|(bounds, mask)| TerrainMotion {
                    bounds,
                    mask,
                    velocity: glam::Vec3::ZERO,
                    dynamic: false,
                    held: true,
                }),
        );
        let capacity = self.capacity();
        let mut updates = Vec::new();
        let mut staged = None;
        let mut changes = Vec::new();
        let demands = self.demands(world, &moving, &self.snapshots)?;
        let mut insertions = Vec::new();
        for ((path, s), demand) in self.paths.iter_mut().zip(demands) {
            // Activation can attach only part of a cached path to a new
            // instance. The previous plan is useful for hysteresis, but
            // only the intersection of the live bindings proves support.
            let (_, installed) = physics.sync.terrain_residency(path);
            let removed: Vec<_> = physics
                .sync
                .streamed_shape_coords(path)
                .filter(|c| !demand.bodies.contains(c))
                .collect();
            let same_full = demand.full.len() == s.chunks.len()
                && demand.full.iter().all(|c| s.chunks.contains_key(c));
            if demand.bodies == s.bodies
                && demand.bodies == installed
                && removed.is_empty()
                && demand.priority == s.near_bodies
                && same_full
            {
                continue;
            }
            let chunks = if same_full {
                s.chunks.clone()
            } else {
                s.load(&demand.full)?
            };
            let added = demand
                .bodies
                .difference(&installed)
                .map(|&c| match physics.sync.streamed_shape(path, c) {
                    Some(shape) => Ok(shape.clone()),
                    None => s.support(&chunks, c),
                })
                .collect::<Result<Vec<_>, _>>()?;
            // Finish all removals on a trial copy before any new insert.
            // Two paths can exchange the final available body slots.
            if !removed.is_empty() {
                let sync = staged.get_or_insert_with(|| physics.sync.clone());
                changes.extend(sync.remove_terrain_chunks(path, &removed));
            }
            if !added.is_empty() {
                insertions.push((path, added));
            }
            let leaves = s.evict(&chunks, capacity)?;
            updates.push((path, s, chunks, leaves, demand));
        }
        for (path, added) in insertions {
            let sync = staged.get_or_insert_with(|| physics.sync.clone());
            changes.extend(
                sync.insert_terrain_chunks(path, added)
                    .map_err(|e| format!("{path}: {e}"))?,
            );
        }
        // A late failure on another path cannot publish an incomplete step.
        if let Some(sync) = staged {
            physics.sync = sync;
            physics.changes.extend(changes);
        }
        if !updates.is_empty() {
            for (path, s, chunks, leaves, demand) in updates {
                s.chunks = chunks;
                s.leaves = leaves;
                s.bodies = demand.bodies;
                s.near_bodies = demand.priority;
                self.snapshots.insert(path.clone(), s.snapshot());
            }
            host.set_terrains(self.snapshots.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::EditorScene;
    use crate::terrain_brush::{Tool, tests::brush};
    use crate::terrain_edit::streaming_tests::{Files, PATH, SCENE, grid};

    fn prepare(scene: &EditorScene) -> (World, PlayPrefabs) {
        let world = World::from_document(scene.view()).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs
            .prepare_terrain_physics(&world, scene.terrains())
            .unwrap();
        (world, prefabs)
    }
    fn session(scene: &EditorScene) -> PlaySession {
        session_with_settings(scene, &PhysicsSettings::default()).unwrap()
    }
    fn session_with_settings(
        scene: &EditorScene,
        settings: &PhysicsSettings,
    ) -> Result<PlaySession, String> {
        let (world, prefabs) = prepare(scene);
        PlaySession::start_with_world_and_physics(
            scene.view(),
            world,
            None,
            &InputSettings::default(),
            |_| Ok(String::new()),
            prefabs,
            Vec::new(),
            settings,
            AudioConfig {
                output: false,
                mono_output: false,
                ..AudioConfig::default()
            },
            AnimationBridge::default(),
        )
    }
    fn assert_support(play: &PlaySession, c: ChunkCoord) {
        let ground = play.world.handle("earth").unwrap();
        let bodies = &play.physics.as_ref().unwrap().sync.terrain_bindings()[&ground];
        assert!(
            bodies.iter().any(|&(coord, _)| coord == c),
            "{c:?}: {bodies:?}"
        );
    }
    fn candidate(scene: &EditorScene) -> PlayScene {
        let (world, prefabs) = prepare(scene);
        PlayScene {
            path: "next.rvescene".into(),
            world,
            prefabs,
            sources: BTreeMap::new(),
            sound_events: SoundEventCatalog::default(),
            model_geometry: Vec::new(),
            animation_models: Default::default(),
            animation_clips: Default::default(),
            navigation: None,
        }
    }

    #[test]
    fn terrain_script_snapshot_keeps_recent_evictions_until_scene_load() {
        use engine_script::TerrainMiss;
        let files = Files::new(grid(9, 17));
        let scene = files.open();
        let mut play = session(&scene);
        let sample = |p: &PlaySession, x, allow| {
            p.terrain_streams.snapshots[PATH].sample_exact([0.; 3], x, 16., allow)
        };
        let away = 17. * 256. + 16.;
        assert!(!sample(&play, 16., true).unwrap().approximate);
        assert!(matches!(
            sample(&play, away, true),
            Err(TerrainMiss::NotLoaded)
        ));
        let camera = play.world.active_camera();
        let mut t = play.world.object(camera).unwrap().transform;
        t.position = glam::Vec3::new(away as f32, 4., 16.);
        play.world.set_local_transform(camera, t).unwrap();
        play.step(1. / 60.).unwrap();
        let pages = &play.terrain_streams.paths[PATH].data;
        let before = pages.lookups();
        assert!(!sample(&play, away, true).unwrap().approximate);
        assert!(matches!(
            sample(&play, 16., false),
            Err(TerrainMiss::NotLoaded)
        ));
        let far = sample(&play, 16., true).unwrap();
        assert!(far.approximate && far.height == 0.);
        assert!(matches!(
            sample(&play, 512., true),
            Err(TerrainMiss::Outside)
        ));
        assert!(matches!(
            sample(&play, -away + 32., true),
            Err(TerrainMiss::NotLoaded)
        ));
        assert_eq!(pages.lookups(), before, "sampling must not read");
        t.position.x = 16.;
        play.world.set_local_transform(camera, t).unwrap();
        play.step(1. / 60.).unwrap();
        assert!(!sample(&play, 16., true).unwrap().approximate);
        assert!(sample(&play, away, true).unwrap().approximate);
        play.replace_scene(candidate(&scene)).unwrap();
        assert!(matches!(
            sample(&play, away, true),
            Err(TerrainMiss::NotLoaded)
        ));
        play.stop();
    }

    #[test]
    fn terrain_recent_script_pages_are_bounded_and_track_the_pinned_samples() {
        let files = Files::new(grid(9, 17));
        let origin = ChunkCoord::new(0, 0);
        let mut hill = TerrainChunk::new(origin, 0).unwrap();
        hill.set_height_q(16, 16, 104).unwrap();
        hill.set_height_q(17, 16, 201).unwrap();
        files.write(&hill);
        let scene = files.open();
        let step = scene
            .terrain_for_object("earth")
            .unwrap()
            .desc()
            .height_step;
        let mut play = session(&scene);
        let camera = play.world.active_camera();
        let mut t = play.world.object(camera).unwrap().transform;
        for (i, coord) in grid(9, 17)
            .into_iter()
            .filter(|&c| c != origin)
            .take(CACHE_PAGES + 1)
            .enumerate()
        {
            t.position = glam::Vec3::new(
                coord.x as f32 * 256. + 16.,
                10.,
                coord.z as f32 * 256. + 16.,
            );
            play.world.set_local_transform(camera, t).unwrap();
            play.step(1. / 60.).unwrap();
            let stream = &play.terrain_streams.paths[PATH];
            assert!(stream.leaves.pages.len() <= CACHE_PAGES);
            if i == 0 {
                let hit = stream
                    .snapshot()
                    .sample_exact([0.; 3], 17., 16., true)
                    .unwrap();
                assert!(hit.approximate);
                assert!((hit.height - 78. * step).abs() < 1e-9);
            }
        }
        let stream = &play.terrain_streams.paths[PATH];
        assert_eq!(stream.leaves.pages.len(), CACHE_PAGES);
        assert!(!stream.leaves.pages.contains_key(&origin));
        play.stop();
    }

    #[test]
    fn terrain_offline_streaming_follows_the_camera_bodies_and_atomic_scene_changes() {
        let files = Files::new(grid(9, 17));
        let x = 17 * 256;
        let mut scene=files.open_as(&format!("{SCENE}[[objects]]\nid='falling'\n[objects.transform]\nposition=[{},4,12]\n[objects.collider]\n[objects.rigid_body]\nkind='dynamic'\n",x+8));
        let origin = ChunkCoord::new(0, 0);
        let far = ChunkCoord::new(-17, 0);
        let pos = f64::from(-x) + 16.;
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[pos, 16.]])
            .unwrap();
        let pages = scene
            .terrain_for_object("earth")
            .unwrap()
            .pages()
            .unwrap()
            .clone();
        let mut play = session(&scene);
        assert_support(&play, origin);
        assert_support(&play, ChunkCoord::new(17, 0));
        let surface = |p: &PlaySession, allow| {
            p.terrain_streams.snapshots[PATH].sample([0.; 3], pos, 16., allow)
        };
        for allow in [false, true] {
            assert!(matches!(
                surface(&play, allow),
                Err(engine_script::TerrainMiss::NotLoaded)
            ));
        }
        assert!(matches!(
            play.terrain_streams.snapshots[PATH].sample([0.; 3], 512., 10., false),
            Err(engine_script::TerrainMiss::Outside)
        ));
        assert!(scene.undo());
        let camera = play.world.active_camera();
        let mut t = play.world.object(camera).unwrap().transform;
        t.position = glam::Vec3::new(pos as f32, 4., 16.);
        play.world.set_local_transform(camera, t).unwrap();
        play.step(1. / 60.).unwrap();
        assert_support(&play, far);
        assert_support(&play, ChunkCoord::new(17, 0));
        let hit = surface(&play, false).unwrap();
        assert!(hit.height > 0. && !hit.approximate);
        assert!(
            pages.metrics().0 < 10,
            "Offline must not compute a whole-world digest"
        );

        let broken = Files::new(grid(9, 17));
        // Even a missing unvisited source must abort replacement before
        // changing the current world or its physics bindings.
        std::fs::remove_file(broken.chunk(ChunkCoord::new(68, 68))).unwrap();
        let error = play.replace_scene(candidate(&broken.open())).unwrap_err();
        assert!(error.contains("land.chunks"), "{error}");
        assert_support(&play, far);
        assert_eq!(surface(&play, false).unwrap().height, hit.height);
        play.replace_scene(candidate(&scene)).unwrap();
        assert_support(&play, origin);
        assert!(matches!(
            surface(&play, false),
            Err(engine_script::TerrainMiss::NotLoaded)
        ));
        play.step(1. / 60.).unwrap();
        play.stop();
    }

    fn body(play: &PlaySession, name: &str) -> BodyHandle {
        let object = play.world.handle(name).unwrap();
        play.physics
            .as_ref()
            .unwrap()
            .sync
            .bindings()
            .iter()
            .find(|b| b.object == object)
            .unwrap()
            .body
    }
    fn teleport(play: &mut PlaySession, name: &str, x: f32) {
        let body = body(play, name);
        play.physics
            .as_mut()
            .unwrap()
            .velocities
            .push(PhysicsCommand::Teleport {
                body,
                pose: engine_physics::ExactPose::new(
                    glam::Vec3::new(x, 0.49, 16.),
                    glam::Quat::IDENTITY,
                )
                .unwrap(),
            });
    }

    #[test]
    fn terrain_persistent_moved_collider_has_real_support_on_first_step_after_load() {
        let files = Files::new(grid(9, 17));
        let scene = files.open_as(&format!(
            "{SCENE}[[objects]]
id='survivor'
keep_on_load=true
[objects.transform]
position=[8,2,16]
[objects.collider]
[objects.rigid_body]
kind='dynamic'
"
        ));
        let mut play = session(&scene);
        let survivor = body(&play, "survivor");
        // Runtime edits need not be in the next document.
        play.physics
            .as_mut()
            .unwrap()
            .velocities
            .push(PhysicsCommand::SetCollider {
                body: survivor,
                shape: engine_physics::PrimitiveShape::Sphere { radius: 0.5 },
                offset: glam::Vec3::X * 128.,
            });
        play.step(1. / 60.).unwrap();
        play.physics
            .as_mut()
            .unwrap()
            .receive(&mut play.world, &mut play.host)
            .unwrap();
        let next = files.open();
        play.replace_scene(candidate(&next)).unwrap();
        assert_eq!(body(&play, "survivor"), survivor);
        let edge = ChunkCoord::new(17, 0);
        assert!(!play.terrain_streams.paths[PATH].bodies.contains(&edge));
        let x = 17. * 256. + 16.;
        teleport(&mut play, "survivor", x - 128.);
        play.step(1. / 60.).unwrap();
        assert_support(&play, edge);
        let physics = play.physics.as_mut().unwrap();
        physics.receive(&mut play.world, &mut play.host).unwrap();
        let snapshot = &physics.snapshot;
        let state = snapshot.body_state(survivor).unwrap();
        assert_eq!(state.pose.position.to_meters().x, f64::from(x));
        let ground = play.world.handle("earth").unwrap();
        let support = physics.sync.terrain_bindings()[&ground]
            .iter()
            .find(|(c, _)| *c == edge)
            .unwrap()
            .1;
        let ray =
            engine_physics::Ray::new(glam::Vec3::new(x, 2., 16.), -glam::Vec3::Y, 4.).unwrap();
        let hit = snapshot
            .raycast(
                &ray,
                engine_physics::QueryFilter {
                    ignore: Some(survivor),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(hit.body, support);
        assert!(
            state.body_velocity.y > -0.01,
            "body missed its support: {state:?}"
        );
        play.stop();
    }

    #[test]
    fn terrain_persistent_controller_is_in_initial_supports_of_replacement() {
        let files = Files::new(grid(9, 17));
        let scene = files.open_as(&format!(
            "{SCENE}[[objects]]
id='pilot'
keep_on_load=true
[objects.transform]
position=[4368,1,16]
[objects.character_controller]
"
        ));
        let mut play = session(&scene);
        let edge = ChunkCoord::new(17, 0);
        assert_support(&play, edge);
        play.replace_scene(candidate(&files.open())).unwrap();
        assert_support(&play, edge);
        play.stop();
    }

    #[test]
    fn terrain_matrix_filters_each_placement_at_start_teleport_and_scene_change() {
        let files = Files::new(grid(9, 17));
        let terrain = SCENE.replace("id='earth'", "id='earth'\nlayer=1");
        let scene = files.open_as(&format!(
            "{terrain}[[objects]]
id='translated'
static=true
layer=2
[objects.transform]
position=[4352,0,0]
[objects.terrain]
terrain='/land.rveterrain'
[[objects]]
id='crate'
layer=3
[objects.transform]
position=[13072,0.5,16]
[objects.collider]
[objects.rigid_body]
kind='dynamic'
"
        ));
        let mut settings = PhysicsSettings::default();
        let masks = &mut settings.collision_matrix.masks;
        masks[3] &= !(1 << 1);
        masks[1] &= !(1 << 3);
        for mask in masks.iter_mut() {
            *mask &= !(1 << 4);
        }
        masks[4] = 0;
        // Layer 1 would require the damaged island at +51. The translated
        // layer 2 needs local +34 instead. Neither is near the camera.
        std::fs::write(files.chunk(ChunkCoord::new(51, 0)), b"damaged").unwrap();
        let mut play = session_with_settings(&scene, &settings).unwrap();
        let check = |p: &PlaySession| {
            let s = &p.terrain_streams.paths[PATH];
            assert!(!s.bodies.contains(&ChunkCoord::new(51, 0)));
            assert!(s.data.pinned_source(ChunkCoord::new(51, 0)).is_none());
            assert_support(p, ChunkCoord::new(34, 0));
            assert_support(p, ChunkCoord::new(0, 0));
        };
        check(&play);
        play.step(1. / 60.).unwrap();
        check(&play);
        play.replace_scene(candidate(&scene)).unwrap();
        check(&play);
        teleport(&mut play, "crate", -34. * 256. + 16.);
        play.step(1. / 60.).unwrap();
        assert_support(&play, ChunkCoord::new(-51, 0));
        assert!(
            !play.terrain_streams.paths[PATH]
                .bodies
                .contains(&ChunkCoord::new(-34, 0))
        );
        let body = body(&play, "crate");
        play.physics
            .as_mut()
            .unwrap()
            .velocities
            .push(PhysicsCommand::SetLayer { body, layer: 4 });
        teleport(&mut play, "crate", 68. * 256. + 16.);
        play.step(1. / 60.).unwrap();
        assert!(
            !play.terrain_streams.paths[PATH]
                .bodies
                .contains(&ChunkCoord::new(68, 0))
        );
        play.stop();
    }

    #[test]
    fn terrain_activation_repairs_partial_bindings_even_if_the_plan_does_not_grow() {
        use engine_terrain::{Terrain, TerrainRenderSettings};
        let files = Files::new(grid(9, 1));
        let mut scene = files.open_as(&format!(
            "{SCENE}[[objects]]
id='upper'
static=true
active=false
[objects.transform]
position=[0,20,0]
[objects.terrain]
terrain='/land.rveterrain'
"
        ));
        let mut desc = scene.terrain_for_object("earth").unwrap().desc().clone();
        desc.render = Some(TerrainRenderSettings {
            lod_base_distance: Some(200.),
            ..Default::default()
        });
        scene
            .set_terrain_manifest_by_path(PATH, desc.clone(), None)
            .unwrap();
        // 63 × 64 + 16 + 48 = 4096 real bodies. The first two groups
        // share 80 in-memory heightfields across all placements.
        let mut add = |path: &str, side, count| {
            desc.chunks = grid(side, 1);
            let data = Arc::new(Terrain::new(desc.clone()).unwrap());
            let mut id = String::new();
            for i in 0..count {
                id = scene
                    .create_terrain_from_asset(
                        VirtualPath::parse(path).unwrap(),
                        data.clone(),
                        [0., -100. - i as f32 * 4., 0.],
                        "Static",
                    )
                    .unwrap();
            }
            id
        };
        let group = add("group.rveterrain", 8, 63);
        let small = add("small.rveterrain", 4, 1);
        let mut play = session(&scene);
        let first = play.world.handle("earth").unwrap();
        let second = play.world.handle("upper").unwrap();
        let group = play.world.handle(&group).unwrap();
        let small = play.world.handle(&small).unwrap();
        let bindings = |play: &PlaySession, object| {
            play.physics.as_ref().unwrap().sync.terrain_bindings()[&object].clone()
        };
        assert_eq!(bindings(&play, first).len(), 48);
        for (partial, planned) in [(0, 48), (16, 32)] {
            if partial > 0 {
                play.world.set_active(second, false).unwrap();
                play.world.set_active(small, false).unwrap();
                play.world.set_active(group, true).unwrap();
                play.apply_activity_changes();
            }
            play.world.set_active(second, true).unwrap();
            play.apply_activity_changes();
            assert_eq!(bindings(&play, second).len(), partial);
            if partial == 0 {
                // Space becomes available before the next physics step.
                play.world.set_active(group, false).unwrap();
                play.apply_activity_changes();
            }
            play.step(1. / 60.).unwrap();
            let restored = bindings(&play, second);
            let expected = &play.terrain_streams.paths[PATH].bodies;
            assert_eq!(expected.len(), planned);
            for instance in [first, second] {
                let bodies = bindings(&play, instance);
                assert_eq!(bodies.len(), planned);
                assert_eq!(
                    &bodies.iter().map(|v| v.0).collect::<BTreeSet<_>>(),
                    expected
                );
            }
            let physics = play.physics.as_mut().unwrap();
            physics.receive(&mut play.world, &mut play.host).unwrap();
            let ray =
                engine_physics::Ray::new(glam::Vec3::new(8., 22., 8.), -glam::Vec3::Y, 4.).unwrap();
            let hit = physics
                .snapshot
                .raycast(&ray, Default::default())
                .unwrap()
                .unwrap();
            assert_eq!(physics.sync.object_for_body(hit.body), Some(second));
            assert_eq!(
                &physics
                    .sync
                    .streamed_shape_coords(PATH)
                    .collect::<BTreeSet<_>>(),
                expected
            );
            play.step(1. / 60.).unwrap();
            assert_eq!(bindings(&play, second), restored);
        }
        play.stop();
    }

    #[test]
    fn terrain_motion_overflow_precedes_any_page_or_shape_load() {
        let files = Files::new(Vec::new());
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "Ground",
            "ground.png",
        )]);
        desc.chunks = grid(65, 1);
        std::fs::write(files.assets.join(PATH), desc.to_toml().unwrap()).unwrap();
        let scene = files.open_as(&format!(
            "{SCENE}[[objects]]
id='wide'
[objects.collider]
shape='box'
half_extents=[9000,1,9000]
[objects.rigid_body]
kind='kinematic'
"
        ));
        let error = session_with_settings(&scene, &PhysicsSettings::default())
            .err()
            .unwrap();
        assert!(error.contains("4096") && error.contains(PATH), "{error}");
        let pages = scene.terrain_for_object("earth").unwrap().pages().unwrap();
        assert_eq!(pages.metrics(), (0, 0, 0));
        // Two distinct sources can each fit and exceed the combined limit.
        desc.chunks = grid(46, 1);
        for path in [PATH, "other.rveterrain"] {
            std::fs::write(files.assets.join(path), desc.to_toml().unwrap()).unwrap();
        }
        let pair = files.open_as(&format!(
            "{SCENE}[[assets]]
path='/other.rveterrain'
[[objects]]
id='other'
static=true
[objects.terrain]
terrain='/other.rveterrain'
[[objects]]
id='wide'
[objects.collider]
shape='box'
half_extents=[9000,1,9000]
[objects.rigid_body]
kind='kinematic'
"
        ));
        let error = session_with_settings(&pair, &PhysicsSettings::default())
            .err()
            .unwrap();
        assert!(error.contains("4096"), "{error}");
    }

    #[test]
    fn terrain_teleport_prepares_the_offset_collider_edge_for_the_same_step() {
        let files = Files::new(grid(9, 17));
        let scene=files.open_as(&format!("{SCENE}[[objects]]\nid='wide'\n[objects.transform]\nposition=[0,20,12]\n[objects.collider]\nshape='box'\nhalf_extents=[96,1,2]\noffset=[40,0,0]\n[objects.rigid_body]\nkind='dynamic'\n"));
        let mut play = session(&scene);
        let edge = ChunkCoord::new(17, 0);
        assert!(!play.terrain_streams.paths[PATH].bodies.contains(&edge));
        let physics = play.physics.as_mut().unwrap();
        let body = physics
            .sync
            .bindings()
            .iter()
            .find(|b| b.object == play.world.handle("wide").unwrap())
            .unwrap()
            .body;
        // The centre is in a gap but the offset shape covers the next island.
        physics.velocities.push(PhysicsCommand::Teleport {
            body,
            pose: engine_physics::ExactPose::new(
                glam::Vec3::new(17. * 256. - 112., 20., 12.),
                glam::Quat::IDENTITY,
            )
            .unwrap(),
        });
        play.step(1. / 60.).unwrap();
        assert_support(&play, edge);
        play.stop();
    }

    #[test]
    fn terrain_colliders_do_not_pin_a_full_script_chunk_for_every_support() {
        let files = Files::new(grid(9, 1));
        let scene=files.open_as(&format!("{SCENE}[[objects]]\nid='wide'\n[objects.transform]\nposition=[0,100,0]\n[objects.collider]\nshape='box'\nhalf_extents=[1152,1,1152]\n[objects.rigid_body]\nkind='dynamic'\n"));
        let play = session(&scene);
        let data = &play.terrain_streams.paths[PATH];
        assert_eq!(data.bodies.len(), 81);
        assert!(data.chunks.len() <= CACHE_PAGES);
        assert_support(&play, ChunkCoord::new(4, -4));
        assert!(data.chunks.contains_key(&ChunkCoord::new(0, 0)));
        play.stop();
    }

    #[test]
    fn terrain_late_read_error_keeps_previous_bindings_and_snapshots_for_both_paths() {
        let files = Files::new(grid(9, 17));
        let root = &files.assets;
        let remote = ChunkCoord::new(17, 0);
        let second = "south.rveterrain";
        std::fs::copy(root.join(PATH), root.join(second)).unwrap();
        std::fs::create_dir(root.join("south.chunks")).unwrap();
        for c in grid(9, 17) {
            let f = files.chunk(c);
            std::fs::copy(&f, root.join("south.chunks").join(f.file_name().unwrap())).unwrap();
        }
        // Freeze this damaged remote chunk as part of the incoming version.
        // It is validated only on demand. Later writes to Assets cannot fix or
        // corrupt the scene in progress.
        std::fs::write(
            root.join("south.chunks")
                .join(files.chunk(remote).file_name().unwrap()),
            b"broken",
        )
        .unwrap();
        let scene = files.open_as(&format!(
            "{SCENE}[[assets]]\npath='/south.rveterrain'\n\
            [[objects]]\nid='south'\nstatic=true\n[objects.terrain]\nterrain='/south.rveterrain'\n"
        ));
        let mut play = session(&scene);
        let camera = play.world.active_camera();
        let mut t = play.world.object(camera).unwrap().transform;
        t.position = glam::Vec3::new(17. * 256. + 10., 10., 10.);
        play.world.set_local_transform(camera, t).unwrap();
        let error = play.step(1. / 60.).unwrap_err();
        assert!(error.contains("south.chunks"), "{error}");
        assert_support(&play, ChunkCoord::new(0, 0));
        for path in [PATH, second] {
            let stream = &play.terrain_streams.paths[path];
            assert!(!stream.bodies.contains(&remote));
            assert!(!stream.chunks.contains_key(&remote));
            assert!(play.terrain_streams.snapshots[path].is_loaded_exact([0.; 3], 10., 10.));
            assert!(!play.terrain_streams.snapshots[path].is_loaded_exact(
                [0.; 3],
                17. * 256. + 10.,
                10.
            ));
        }
        play.stop();
    }

    #[test]
    fn terrain_frames_switch_with_physics_and_stop_restores_the_dirty_editor() {
        use crate::project::OpenProject;
        use crate::state::EditorState;
        let files = Files::new(grid(9, 1));
        let root = files.assets.parent().unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id='game'\nname='Game'\nversion='1'\n[[scenes]]\npath='/main.rvescene'\n",
        )
        .unwrap();
        std::fs::write(files.assets.join("main.rvescene"), SCENE).unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(root).unwrap());
        let mut original = files.open();
        let old = original.terrains().registry_id;
        original
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[3., 3.]])
            .unwrap();
        let mut play = session(&original);
        state.scene = Some(original);
        let next = files.open_as(&SCENE.replace("id='earth'", "id='after'"));
        let new = next.terrains().registry_id;
        let mut replacement = candidate(&next);
        replacement.set_render_scene(next);
        play.replace_scene(replacement).unwrap();
        let pages = play.terrain_streams.paths[PATH].data.clone();
        state.enter_play(play);
        let frame = state.frame_parts().unwrap();
        assert_eq!(frame.scene.terrains().registry_id, new);
        assert!(frame.world.handle("after").is_some());
        assert!(Arc::ptr_eq(
            frame
                .scene
                .terrain_for_object("after")
                .unwrap()
                .pages()
                .unwrap(),
            &pages
        ));
        let broken = Files::new(grid(9, 17));
        std::fs::remove_file(broken.chunk(ChunkCoord::new(0, 0))).unwrap();
        let broken_doc = broken.open();
        let mut replacement = candidate(&broken_doc);
        replacement.set_render_scene(broken_doc);
        assert!(
            state
                .play
                .as_mut()
                .unwrap()
                .replace_scene(replacement)
                .is_err()
        );
        assert_eq!(
            state.frame_parts().unwrap().scene.terrains().registry_id,
            new
        );
        state.play.take().unwrap().stop();
        let frame = state.frame_parts().unwrap();
        assert_eq!(frame.scene.terrains().registry_id, old);
        assert!(frame.scene.is_dirty() && frame.scene.undo());
        assert!(frame.world.handle("earth").is_some());
    }

    #[test]
    fn terrain_network_hash_matches_fully_resident_physics_and_includes_distant_edits() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let entry = scene.terrain_for_object("earth").unwrap();
        let mut loaded = crate::terrain_edit::EditorTerrains::default();
        loaded
            .add_loaded(
                PATH.into(),
                engine_terrain::Terrain::new(entry.desc().clone()).unwrap(),
            )
            .unwrap();
        let (world, prefabs) = prepare(&scene);
        let mut reference = PlayPrefabs::default();
        reference.prepare_terrain_physics(&world, &loaded).unwrap();
        let expected = reference.network_scene_hash(scene.view(), &world).unwrap();
        assert_eq!(entry.pages().unwrap().metrics().0, 0);
        assert_eq!(
            prefabs.network_scene_hash(scene.view(), &world).unwrap(),
            expected
        );
        assert_eq!(entry.pages().unwrap().metrics().0, 81);
        let p = f64::from(4 * 17 * 256) + 14.;
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[p, p]])
            .unwrap();
        let (_, changed) = prepare(&scene);
        assert_ne!(
            changed.network_scene_hash(scene.view(), &world).unwrap(),
            expected
        );
        assert_eq!(
            prefabs.network_scene_hash(scene.view(), &world).unwrap(),
            expected
        );
        assert!(scene.undo());
        assert_eq!(
            prepare(&scene)
                .1
                .network_scene_hash(scene.view(), &world)
                .unwrap(),
            expected
        );
    }
}
