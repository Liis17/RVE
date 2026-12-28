//! Синхронизация сцены с физикой далеко от начала мира и у его границ.

use super::*;
use crate::{PhysicsEvent, StepResult};
use engine_scene::{LocalTransform, SceneDocument, WorldPosition};

const DT: f32 = 1.0 / 60.0;

fn world_from(source: &str) -> World {
    let source = format!("[[objects]]\nid='cam'\n[objects.camera]\n{source}");
    World::from_document(&SceneDocument::parse("far", &source).unwrap()).unwrap()
}

struct Game {
    world: World,
    sync: PhysicsSceneSync,
    driver: StepDriver,
    cache: ShapeCache,
}

impl Game {
    fn new(world: World, gravity: Vec3) -> Self {
        Self::with_cache(world, gravity, ShapeCache::default())
    }

    fn with_cache(world: World, gravity: Vec3, mut cache: ShapeCache) -> Self {
        let (driver, sync) = PhysicsSceneDesc::from_world(&world, &[], gravity, 60, 8)
            .unwrap()
            .build_with_terrains(&world, &mut cache)
            .unwrap();
        Self {
            world,
            sync,
            driver,
            cache,
        }
    }

    /// Кадр в том же порядке, что у runtime: возврат тел, команды, соединения, шаг, позы, рендер.
    fn frame(&mut self) -> StepResult {
        let mut changes = self
            .sync
            .insert_returned_objects(&mut self.world, &[], &mut self.cache);
        let commands = self.sync.sync_world_commands(&mut self.world).unwrap();
        changes.extend(self.sync.sync_joints(&self.world, false));
        let result = self
            .driver
            .advance_step_with_changes(DT, changes, commands)
            .unwrap();
        self.sync
            .apply_physics_poses(&mut self.world, &result.poses)
            .unwrap();
        self.sync
            .apply_lost_bodies(&mut self.world, &result.lost)
            .unwrap();
        self.sync
            .apply_joint_breaks(&mut self.world, &result.events);
        self.sync.record_interpolation(
            &result.poses,
            &result.previous_poses,
            result.substeps,
            result.interpolation_alpha,
        );
        self.sync.apply_render_poses(&mut self.world).unwrap();
        self.sync.restore_physics_poses(&mut self.world);
        result
    }

    fn handle(&self, id: &str) -> ObjectHandle {
        self.world.handle(id).unwrap()
    }

    fn position(&self, id: &str) -> Option<WorldPosition> {
        self.world.exact_world_position(self.handle(id))
    }

    /// Новые предупреждения о выходе объекта из мира. Соединение может утянуть и соседа.
    fn warnings(&mut self, id: &str) -> usize {
        let outside =
            PhysicsSceneSyncError::Scene(PhysicsSceneError::OutsideWorld(self.handle(id)));
        let warnings = self.sync.take_warnings();
        warnings.iter().filter(|&error| *error == outside).count()
    }

    fn body(&self, id: &str) -> Option<BodyHandle> {
        let object = self.handle(id);
        let mut bindings = self.sync.bindings().iter();
        Some(bindings.find(|binding| binding.object == object)?.body)
    }
}

fn exits(result: &StepResult) -> usize {
    let exit = |event: &&PhysicsEvent| matches!(event, PhysicsEvent::CollisionExit { .. });
    result.events.iter().filter(exit).count()
}

#[test]
fn slow_motion_survives_scene_writes_and_render_poses_across_sector_borders() {
    for start in [499.99, 511.99, -500.0, 10_000_000.0, -10_000_511.999] {
        let mut world = world_from(
            "[[objects]]\nid='body'\n[objects.collider]\nshape='sphere'\nradius=0.5\n\
             [objects.rigid_body]\nkind='dynamic'\nangular_damping=0\n",
        );
        let object = world.handle("body").unwrap();
        let start = WorldPosition::from_meters([start; 3]).unwrap();
        world.set_exact_world_position(object, start).unwrap();
        world.recalculate_world_matrices();
        let mut game = Game::new(world, Vec3::ZERO);
        let body = game.body("body").unwrap();
        // 10 мкм за шаг меньше кванта смещения f32 у края сектора.
        let velocity = Vec3::splat(0.0006);
        let steps = 6000;
        for _ in 0..steps {
            let mut commands = game.sync.sync_world_commands(&mut game.world).unwrap();
            assert!(
                commands.is_empty(),
                "собственная публикация не телепортирует тело"
            );
            commands.push(PhysicsCommand::SetVelocity { body, velocity });
            let result = game.driver.advance_step(DT, commands).unwrap();
            game.sync
                .apply_physics_poses(&mut game.world, &result.poses)
                .unwrap();
            game.sync
                .record_interpolation(&result.poses, &result.previous_poses, 1, 0.5);
            game.sync.apply_render_poses(&mut game.world).unwrap();
            game.sync.restore_physics_poses(&mut game.world);
        }
        let moved = game.position("body").unwrap().relative_to(start);
        let expected = f64::from(velocity.x) * f64::from(DT) * f64::from(steps);
        for axis in moved {
            assert!((axis - expected).abs() < 1.0e-4, "{axis} {expected}");
        }
    }
}

/// `body` у верхней границы мира касается `near` и держит соединение с `anchor`.
fn edge_game(break_force: &str) -> Game {
    let sphere = "[objects.collider]\nshape='sphere'\nradius=0.5\n\
                  [objects.rigid_body]\nkind='dynamic'\n";
    let place = |x: f32, y: f32| {
        format!(
            "[objects.transform]\nposition_parts={{sector=[2147483647,0,0],offset=[{x},{y},0.0]}}\n"
        )
    };
    let world = world_from(&format!(
        "[[objects]]\nid='near'\n{}{sphere}[[objects]]\nid='anchor'\n{}{sphere}\
         [[objects]]\nid='body'\n{}{sphere}[objects.joint]\nkind='distance'\nconnected='anchor'\n\
         max_distance=20.0\n{break_force}",
        place(510.51, 0.0),
        place(511.0, 5.0),
        place(511.5, 0.0),
    ));
    Game::new(world, Vec3::ZERO)
}

#[test]
fn a_leaving_body_waits_at_the_last_pose_until_an_external_return() {
    let mut game = edge_game("");
    game.frame();
    assert_eq!(game.driver.world().joint_count(), 1);
    let first = game.body("body").unwrap();
    let push = PhysicsCommand::SetVelocity {
        body: first,
        velocity: Vec3::X * 20.0,
    };
    let result = game.driver.advance_step(0.0, [push]).unwrap();
    assert!(result.lost.is_empty());
    let mut exit_events = 0;
    let mut warnings = 0;
    for _ in 0..30 {
        exit_events += exits(&game.frame());
        warnings += game.warnings("body");
    }
    assert_eq!((exit_events, warnings), (1, 1));
    assert_eq!(game.body("body"), None);
    assert_eq!(game.driver.world().joint_count(), 0);
    let stayed = game.position("body").expect("объект остаётся в мире");
    assert!(stayed.parts().1[0] > 511.4);
    // Соседи продолжают жить.
    assert!(game.body("near").is_some() && game.body("anchor").is_some());

    let object = game.handle("body");
    let back = WorldPosition::from_parts([i32::MAX, 0, 0], [500.0, 0.0, 0.0]).unwrap();
    game.world.set_exact_world_position(object, back).unwrap();
    game.frame();
    let second = game.body("body").unwrap();
    assert_ne!(first, second);
    assert_eq!(game.driver.world().joint_count(), 1);
    assert_eq!(game.driver.world().body_velocity(second), Some(Vec3::ZERO));
    assert_eq!(game.position("body"), Some(back));

    // Повторный выход снова предупреждает один раз; удаление объекта забывает ожидание.
    let push = PhysicsCommand::SetVelocity {
        body: second,
        velocity: Vec3::X * 2000.0,
    };
    game.driver.advance_step(0.0, [push]).unwrap();
    for _ in 0..5 {
        game.frame();
    }
    assert_eq!(game.warnings("body"), 1);
    assert_eq!(game.body("body"), None);
    let removed = game.sync.remove_objects(&[object]);
    assert!(removed.is_empty());
    game.world.despawn_many(&[object]).unwrap();
    let returned = game
        .sync
        .insert_returned_objects(&mut game.world, &[], &mut game.cache);
    assert!(returned.is_empty());
}

#[test]
fn turning_a_waiting_object_in_place_does_not_return_its_body() {
    let mut game = edge_game("");
    game.frame();
    let push = PhysicsCommand::SetVelocity {
        body: game.body("body").unwrap(),
        velocity: Vec3::X * 2000.0,
    };
    game.driver.advance_step(0.0, [push]).unwrap();
    game.frame();
    assert_eq!(game.body("body"), None);
    let object = game.handle("body");
    for turn in 1..4 {
        let rotation = Vec3::Y * (turn * 50) as f32;
        game.world.set_world_rotation(object, rotation).unwrap();
        game.frame();
        assert_eq!(game.body("body"), None);
    }
    let back = WorldPosition::from_parts([i32::MAX, 0, 0], [500.0, 0.0, 0.0]).unwrap();
    game.world.set_exact_world_position(object, back).unwrap();
    game.frame();
    let pose = game.driver.world().body_pose(game.body("body").unwrap());
    let expected = Quat::from_rotation_y(150.0_f32.to_radians());
    assert!(pose.unwrap().rotation.dot(expected).abs() > 0.9999);
}

#[test]
fn an_object_whose_body_is_refused_does_not_hold_back_the_others() {
    let ball = |id: &str, x: f32| {
        format!(
            "[[objects]]\nid='{id}'\n[objects.transform]\nposition=[1e30,{x},0]\n\
             [objects.collider]\nshape='sphere'\nradius=0.5\n[objects.rigid_body]\nkind='dynamic'\n"
        )
    };
    let world = world_from(&format!(
        "{}[[objects]]\nid='root'\n{}{}",
        ball("a", 0.0),
        ball("broken", 5.0),
        ball("z", 10.0)
    ));
    let mut game = Game::new(world, Vec3::ZERO);
    let _ = game.sync.take_warnings();
    // Тело с нулевым масштабом создать нельзя.
    let broken = game.handle("broken");
    let scale = |world: &mut World, scale: Vec3| {
        let transform = LocalTransform {
            scale,
            ..world.object(broken).unwrap().transform
        };
        world.set_local_transform(broken, transform).unwrap();
    };
    scale(&mut game.world, Vec3::ZERO);
    for (index, id) in ["a", "broken", "z"].into_iter().enumerate() {
        let position = Vec3::Y * (5.0 * index as f32);
        let object = game.handle(id);
        game.world.set_world_position(object, position).unwrap();
    }
    game.frame();
    assert!(game.body("a").is_some() && game.body("z").is_some());
    assert_eq!(game.body("broken"), None);
    let refused = PhysicsSceneSyncError::Scene(PhysicsSceneError::InvalidObjectTransform(broken));
    assert_eq!(game.sync.take_warnings(), [refused]);
    for _ in 0..200 {
        game.frame();
    }
    assert_eq!(game.sync.take_warnings(), []);

    scale(&mut game.world, Vec3::ONE);
    for _ in 0..=RETURN_RETRY_STEPS {
        game.frame();
    }
    assert!(game.body("broken").is_some());
    assert_eq!(game.sync.take_warnings(), []);
}

#[test]
fn a_broken_joint_does_not_return_with_its_body() {
    let mut game = edge_game("break_force=0.001\n");
    game.frame();
    let body = game.body("body").unwrap();
    let object = game.handle("body");
    // Рывок к пределу длины рвёт соединение до выхода.
    let pull = PhysicsCommand::SetVelocity {
        body,
        velocity: Vec3::new(0.0, -3000.0, 0.0),
    };
    game.driver.advance_step(0.0, [pull]).unwrap();
    for _ in 0..3 {
        game.frame();
    }
    assert_eq!(game.world.joint(object), None);
    let outside = Vec3::new(1.0e30, 0.0, 0.0);
    game.world.set_world_position(object, outside).unwrap();
    game.frame();
    assert_eq!(game.body("body"), None);
    // Позу, поставленную извне, физика не меняет.
    assert_eq!(game.world.world_position(object), Some(outside));
    assert_eq!(game.warnings("body"), 1);
    game.world.set_world_position(object, Vec3::Y).unwrap();
    game.frame();
    assert!(game.body("body").is_some());
    assert_eq!(game.driver.world().joint_count(), 0);
}

#[test]
fn an_unsupported_object_does_not_drop_the_scene_and_returns_through_its_parent() {
    let world = world_from(
        "[[objects]]\nid='root'\n[objects.transform]\nposition=[1e30,0,0]\n\
         [[objects]]\nid='child'\nparent='root'\n[objects.transform]\nposition=[0,2,0]\n\
         [objects.collider]\nshape='sphere'\nradius=0.5\n\
         [[objects]]\nid='ok'\n[objects.collider]\nshape='sphere'\nradius=0.5\n",
    );
    let mut game = Game::new(world, Vec3::ZERO);
    assert_eq!(game.sync.bindings().len(), 1);
    assert_eq!(game.warnings("child"), 1);
    game.frame();
    assert_eq!(game.body("child"), None);
    let root = game.handle("root");
    game.world.set_world_position(root, Vec3::X * 3.0).unwrap();
    game.frame();
    let body = game.body("child").unwrap();
    let pose = game.driver.world().body_pose(body).unwrap();
    assert_eq!(pose.position, Vec3::new(3.0, 2.0, 0.0));
    assert!(game.warnings("child") == 0);
}

/// Соседние чанки тирейна с дробной сеткой, большими индексами и высотой в километры.
fn distant_terrain(index: i32) -> engine_terrain::Terrain {
    use engine_terrain::{CHUNK_CELLS, TerrainChunk, TerrainDesc, TerrainLayer};
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
    desc.cell_size = 0.3;
    desc.height_step = 0.01;
    desc.chunks = vec![ChunkCoord::new(index, -3), ChunkCoord::new(index + 1, -3)];
    let side = CHUNK_CELLS as i64;
    let chunks = desc.chunks.iter().map(|&coord| {
        let mut chunk = TerrainChunk::new(coord, 0).unwrap();
        // Уклон по Z, ровно по X: тело скользит через шов без ступени.
        let heights: Vec<_> = (0..=side)
            .flat_map(|z| (0..=side).map(move |_| 1_000_000 + z / 8))
            .collect();
        chunk.replace_heights_q(&heights).unwrap();
        chunk
    });
    let chunks = chunks.collect();
    engine_terrain::Terrain::from_parts(desc, chunks).unwrap()
}

#[test]
fn instances_of_one_terrain_at_opposite_ends_keep_heights_rays_and_seams() {
    let ball = "[objects.collider]\nshape='sphere'\nradius=0.5\nfriction=0\n\
                [objects.rigid_body]\nkind='dynamic'\nlinear_damping=0\n";
    for index in [-40_000, 40_000] {
        let terrain = distant_terrain(index);
        let origins = [("west", -10_000_000.0), ("east", 10_000_000.0)].map(|(id, x)| {
            (
                id,
                WorldPosition::from_meters([x + 0.37, -9_000.0, 511.99]).unwrap(),
            )
        });
        let mut source = "[[assets]]\npath='/ground.rveterrain'\n".to_owned();
        let side = 256.0 * 0.3;
        // Точка шва и строка внутри чанка в координатах тирейна.
        let (seam, row) = (f64::from(index + 1) * side, -2.5 * side);
        let height = terrain.height_at(seam, row).unwrap();
        let place = |position: WorldPosition| {
            let (sector, offset) = position.parts();
            format!("[objects.transform]\nposition_parts={{sector={sector:?},offset={offset:?}}}\n")
        };
        for (id, origin) in origins {
            let start = origin.translated([seam - 0.2, height + 0.5, row]).unwrap();
            source += &format!(
                "[[objects]]\nid='{id}'\nstatic=true\n{}[objects.terrain]\n\
                 terrain='/ground.rveterrain'\n[[objects]]\nid='{id}_ball'\n{}{ball}",
                place(origin),
                place(start)
            );
        }
        let world = world_from(&source);
        let mut cache = ShapeCache::default();
        cache.insert_terrain("ground.rveterrain", &terrain).unwrap();
        let mut game = Game::with_cache(world, Vec3::new(0.0, -9.81, 0.0), cache);

        for (id, _) in origins {
            let origin = ExactPosition::from(game.position(id).unwrap());
            let snapshot = game.driver.world().query_snapshot().unwrap();
            for (x, z) in [(-30.07, 0.0), (-0.01, 3.3), (0.0, 5.0), (0.01, -7.77)] {
                let (x, z) = (seam + x, row + z);
                let expected = terrain.height_at(x, z).unwrap();
                let from = origin.translated(DVec3::new(x, expected + 40.0, z));
                let ray = crate::ExactRay {
                    origin: from,
                    direction: Vec3::NEG_Y,
                    max_distance: 100.0,
                };
                let hit = snapshot.raycast(ray, crate::QueryFilter::default());
                let hit = hit.unwrap().expect("луч попадает в тирейн");
                assert_eq!(game.sync.object_for_body(hit.body), Some(game.handle(id)));
                let reached = hit.point.relative_to(origin).y;
                assert!((reached - expected).abs() < 1.0e-3, "{reached} {expected}");
            }
        }

        let push = origins.map(|(id, _)| PhysicsCommand::SetVelocity {
            body: game.body(&format!("{id}_ball")).unwrap(),
            velocity: Vec3::X * 2.0,
        });
        game.driver.advance_step(0.0, push).unwrap();
        for _ in 0..30 {
            game.frame();
        }
        for (id, _) in origins {
            let origin = game.position(id).unwrap();
            let ball = game.position(&format!("{id}_ball")).unwrap();
            let [x, y, z] = ball.relative_to(origin);
            assert!(x - seam > 0.5, "тело перешло шов: {}", x - seam);
            let gap = y - terrain.height_at(x, z).unwrap() - 0.5;
            assert!(gap.abs() < 0.03, "{id}: {gap}");
        }
    }
}
