//! Play owns the saved versions for the lifetime of the scene. Physics and
//! scripts advance together, before sending the matching step to the worker.
use super::*;
use crate::terrain_edit::pages::{CACHE_PAGES, Pages};
use engine_physics::{MAX_TERRAIN_BODIES, PhysicsSceneError, TerrainChunkShape, WorldBounds};
use engine_scene_render::terrain_stream::PlanInput;
use engine_terrain::{ChunkCoord, TerrainChunk};
use std::collections::HashMap;

pub(super) type Snapshots = HashMap<String, engine_script::TerrainSnapshot>;
type Moving = (WorldBounds, glam::Vec3);
type Full = BTreeMap<ChunkCoord, Arc<TerrainChunk>>;
#[derive(Default)]
pub(super) struct Streams {
    paths: BTreeMap<String, Stream>,
    snapshots: Snapshots,
}
struct Stream {
    data: Arc<Pages>,
    chunks: Arc<Full>,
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
            leaves: Arc::default(),
        }
    }
    fn demand(
        &mut self,
        path: &str,
        world: &World,
        moving: &[Moving],
        capacity: usize,
    ) -> Result<(BTreeSet<ChunkCoord>, BTreeSet<ChunkCoord>), String> {
        let eye = world
            .world_point(world.active_camera())
            .map(|p| p.to_meters());
        let mut origins = Vec::new();
        let mut cameras = Vec::new();
        for o in world.objects() {
            let Some(t) = &o.terrain else {
                continue;
            };
            if t.terrain.as_str() != path || world.active_in_hierarchy(o.handle) != Some(true) {
                continue;
            }
            let Some(origin) = world.world_point(o.handle).map(|p| p.to_meters()) else {
                continue;
            };
            if t.collides {
                origins.push(origin);
            }
            if let Some(eye) = eye {
                cameras.push([eye[0] - origin[0], eye[2] - origin[2]]);
            }
        }
        let plan = self.data.area.plan(&PlanInput {
            cameras: &cameras,
            origins: &origins,
            moving: Some(moving),
            capacity,
            loaded_full: &|c| self.chunks.contains_key(&c),
            loaded_bodies: &self.bodies,
        });
        self.near_bodies.clear();
        self.near_bodies.extend(
            plan.bodies
                .iter()
                .copied()
                .take(plan.under_count.min(capacity)),
        );
        let mut full: BTreeSet<_> = plan.full.into_iter().collect();
        let mut supports = BTreeSet::new();
        if self.collides && !origins.is_empty() {
            let limit = MAX_TERRAIN_BODIES / origins.len();
            if plan.under_count > limit {
                return Err(format!(
                    "{path}: moving bodies require more than {MAX_TERRAIN_BODIES} terrain colliders"
                ));
            }
            supports.extend(
                plan.bodies
                    .into_iter()
                    .take(capacity.max(plan.under_count).min(limit)),
            );
            full.extend(&supports);
        }
        Ok((full, supports))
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
impl Streams {
    pub fn register(&mut self, path: &str, pages: &Arc<Pages>, collides: bool) {
        let stream = self.paths.entry(path.to_owned()).or_insert_with(|| Stream {
            data: pages.clone(),
            chunks: Arc::default(),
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
    pub fn prepare(
        &mut self,
        world: &World,
        desc: &PhysicsSceneDesc,
        cache: &mut ShapeCache,
        snapshots: &mut Snapshots,
    ) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        let moving: Vec<_> = desc.moving_bounds().collect();
        let capacity = self.capacity();
        for (path, s) in &mut self.paths {
            let (desired, bodies) = s.demand(path, world, &moving, capacity)?;
            s.chunks = s.load(&desired)?;
            let shapes = bodies
                .iter()
                .map(|c| TerrainChunkShape::from_chunk(&s.chunks[c], s.data.desc()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if s.collides {
                cache.set_streamed_chunks(path, shapes);
            }
            s.bodies = bodies;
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
        let mut moving: Vec<_> = physics.snapshot.moving_bounds().collect();
        moving.extend(
            host.drain_terrain_requests()
                .into_iter()
                .map(|(bounds, _)| (bounds, glam::Vec3::ZERO)),
        );
        for command in commands {
            if let PhysicsCommand::Teleport { pose, .. }
            | PhysicsCommand::KinematicTarget { pose, .. } = command
            {
                let p = pose.position.to_meters();
                moving.push((WorldBounds { min: p, max: p }, glam::Vec3::ZERO));
            }
        }
        let capacity = self.capacity();
        let mut changed = false;
        for (path, s) in &mut self.paths {
            let (desired, bodies) = s.demand(path, world, &moving, capacity)?;
            if bodies == s.bodies
                && desired.len() == s.chunks.len()
                && desired.iter().all(|c| s.chunks.contains_key(c))
            {
                continue;
            }
            let chunks = s.load(&desired)?;
            let added = bodies
                .difference(&s.bodies)
                .map(|c| TerrainChunkShape::from_chunk(&chunks[c], s.data.desc()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            let removed: Vec<_> = s.bodies.difference(&bodies).copied().collect();
            if !added.is_empty() || !removed.is_empty() {
                physics.changes.extend(
                    physics
                        .sync
                        .replace_terrain_chunks(path, &removed, added, None)
                        .map_err(|e| format!("{path}: {e}"))?,
                );
            }
            s.chunks = chunks;
            s.bodies = bodies;
            self.snapshots.insert(path.clone(), s.snapshot());
            changed = true;
        }
        if changed {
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
        let (world, prefabs) = prepare(scene);
        PlaySession::start_with_world_and_physics(
            scene.view(),
            world,
            None,
            &InputSettings::default(),
            |_| Ok(String::new()),
            prefabs,
            Vec::new(),
            &PhysicsSettings::default(),
            AudioConfig {
                output: false,
                mono_output: false,
                ..AudioConfig::default()
            },
            AnimationBridge::default(),
        )
        .unwrap()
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
        std::fs::remove_file(broken.chunk(origin)).unwrap();
        assert!(play.replace_scene(candidate(&broken.open())).is_err());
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
