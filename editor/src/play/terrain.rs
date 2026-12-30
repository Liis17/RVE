//! Play owns the saved versions for the lifetime of the scene. Physics and
//! scripts advance together, before sending the matching step to the worker.
use super::*;
use crate::terrain_edit::pages::{CACHE_PAGES, Pages};
use engine_physics::{
    BodyKind, ColliderDesc, MAX_TERRAIN_BODIES, PhysicsSceneError, TerrainChunkShape, WorldBounds,
};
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
    colliders: HashMap<ObjectHandle, ColliderDesc>,
}
struct Demand {
    full: BTreeSet<ChunkCoord>,
    bodies: BTreeSet<ChunkCoord>,
    priority: Vec<ChunkCoord>,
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
        &self,
        path: &str,
        world: &World,
        moving: &[Moving],
        capacity: usize,
    ) -> Result<Demand, String> {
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
        let priority: Vec<_> = plan
            .bodies
            .iter()
            .copied()
            .take(plan.under_count.min(capacity))
            .collect();
        // A large body may need many heightfields. The script snapshot still
        // has a bounded working set independent of the physics safety limit.
        let nearest = cameras.len().min(plan.full.len());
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
        }
        Ok(Demand {
            full,
            bodies: supports,
            priority,
        })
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
        self.colliders = desc
            .bodies
            .iter()
            .map(|b| (b.object, b.desc.collider.clone()))
            .collect();
        let moving: Vec<_> = desc.moving_bounds().collect();
        let capacity = self.capacity();
        for (path, s) in &mut self.paths {
            let demand = s.demand(path, world, &moving, capacity)?;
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
    /// The snapshot precedes this frame's spawns, collider edits and
    /// teleports. Predict the target AABB in the collider's local frame,
    /// including offsets and rotation. A centre point can lie in a gap.
    fn step_demand(
        &mut self,
        physics: &PlayPhysics,
        commands: &[PhysicsCommand],
    ) -> Result<Vec<Moving>, String> {
        let mut moving: Vec<_> = physics.snapshot.moving_bounds().collect();
        moving.extend(
            physics
                .snapshot
                .terrain_demand()
                .filter(|d| d.held)
                .map(|d| (d.bounds, d.velocity)),
        );
        let mut targets = HashMap::new();
        for change in &physics.changes {
            match change {
                BodyChange::Insert { handle, desc } => {
                    let Some(object) = physics.sync.object_for_body(*handle) else {
                        continue;
                    };
                    self.colliders.insert(object, desc.collider.clone());
                    if desc.kind != BodyKind::Static {
                        targets.insert(*handle, (object, desc.pose, glam::Vec3::ZERO));
                    }
                }
                BodyChange::Remove { handle } => {
                    if let Some(object) = physics.sync.object_for_body(*handle) {
                        self.colliders.remove(&object);
                    }
                    targets.remove(handle);
                }
                _ => {}
            }
        }
        for command in commands {
            let body = command.body();
            let Some(object) = physics.sync.object_for_body(body) else {
                continue;
            };
            let Some(c) = self.colliders.get_mut(&object) else {
                continue;
            };
            let current = physics.snapshot.body_state(body);
            if let Some(old) = current {
                targets
                    .entry(body)
                    .or_insert_with(|| (object, old.pose.offset(-c.offset), old.body_velocity));
            }
            let Some((_, pose, velocity)) = targets.get_mut(&body) else {
                continue;
            };
            match command {
                PhysicsCommand::Teleport { pose: to, .. }
                | PhysicsCommand::KinematicTarget { pose: to, .. } => *pose = *to,
                PhysicsCommand::SetVelocity { velocity: v, .. } => *velocity = *v,
                PhysicsCommand::AddImpulse { impulse, .. } => {
                    if let Some(old) = current
                        && old.mass > 0.
                    {
                        *velocity += *impulse / old.mass;
                    }
                }
                PhysicsCommand::SetColliderEnabled { enabled, .. } => c.enabled = *enabled,
                PhysicsCommand::SetCollider { shape, offset, .. } => {
                    c.shape = shape.to_shape().map_err(|e| e.to_string())?;
                    c.offset = *offset;
                }
                _ => {}
            }
        }
        for (object, pose, velocity) in targets.into_values() {
            let Some(c) = self.colliders.get(&object).filter(|c| c.enabled) else {
                continue;
            };
            let pose = pose.offset(c.offset);
            let local = c
                .shape
                .aabb(pose.local(pose.position))
                .map_err(|e| e.to_string())?;
            moving.push((WorldBounds::new(pose.position, local), velocity));
        }
        Ok(moving)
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
        let mut moving = self.step_demand(physics, commands)?;
        moving.extend(
            host.drain_terrain_controllers(physics.sync.bindings())
                .into_values()
                .flatten()
                .map(|(bounds, _)| (bounds, glam::Vec3::ZERO)),
        );
        let capacity = self.capacity();
        let mut updates = Vec::new();
        let mut staged = None;
        let mut changes = Vec::new();
        for (path, s) in &mut self.paths {
            let demand = s.demand(path, world, &moving, capacity)?;
            s.near_bodies = demand.priority;
            if demand.bodies == s.bodies
                && demand.full.len() == s.chunks.len()
                && demand.full.iter().all(|c| s.chunks.contains_key(c))
            {
                continue;
            }
            let chunks = s.load(&demand.full)?;
            let added = demand
                .bodies
                .difference(&s.bodies)
                .map(|&c| s.support(&chunks, c))
                .collect::<Result<Vec<_>, _>>()?;
            let removed: Vec<_> = s.bodies.difference(&demand.bodies).copied().collect();
            if !added.is_empty() || !removed.is_empty() {
                let sync = staged.get_or_insert_with(|| physics.sync.clone());
                changes.extend(
                    sync.replace_terrain_chunks(path, &removed, added, None)
                        .map_err(|e| format!("{path}: {e}"))?,
                );
            }
            updates.push((path, s, chunks, demand.bodies));
        }
        // A late failure on another path cannot publish an incomplete step.
        if let Some(sync) = staged {
            physics.sync = sync;
            physics.changes.extend(changes);
        }
        if !updates.is_empty() {
            for (path, s, chunks, bodies) in updates {
                s.chunks = chunks;
                s.bodies = bodies;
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
        let scene = files.open_as(&format!(
            "{SCENE}[[assets]]\npath='/south.rveterrain'\n\
            [[objects]]\nid='south'\nstatic=true\n[objects.terrain]\nterrain='/south.rveterrain'\n"
        ));
        let mut play = session(&scene);
        let camera = play.world.active_camera();
        let mut t = play.world.object(camera).unwrap().transform;
        t.position = glam::Vec3::new(17. * 256. + 10., 10., 10.);
        play.world.set_local_transform(camera, t).unwrap();
        std::fs::write(
            root.join("south.chunks")
                .join(files.chunk(remote).file_name().unwrap()),
            b"broken",
        )
        .unwrap();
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
