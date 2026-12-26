use super::*;
use engine_nav::{NavConfig, Triangle, bake_navmesh};
use engine_scene::SceneDocument;
use glam::Quat;

fn fixture() -> (World, NavGraph, ObjectHandle, ObjectHandle) {
    let doc = SceneDocument::parse(
        "npc",
        r#"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="guard"
[objects.transform]
position=[1.0,0.9,1.0]
[objects.character_controller]
[objects.npc_controller]
arrival_radius=0.15
repath_interval=0.5
[[objects]]
id="target"
[objects.transform]
position=[8.0,0.9,1.0]
[objects.character_controller]
"#,
    )
    .unwrap();
    let world = World::from_document(&doc).unwrap();
    let npc = world.handle("guard").unwrap();
    let target = world.handle("target").unwrap();
    let floor = |x: f32, y: f32, z: f32, width: f32, depth: f32| {
        let a = Vec3::new(x, y, z);
        let b = a + Vec3::X * width;
        let d = a + Vec3::Z * depth;
        let c = b + Vec3::Z * depth;
        [Triangle::new(a, c, b), Triangle::new(a, d, c)]
    };
    let triangles = [
        floor(0., 0., 0., 10., 2.),
        floor(8., 0., 2., 2., 8.),
        floor(0., 3., 0., 10., 2.),
    ]
    .concat();
    let config = NavConfig {
        agent_radius: 0.0,
        ..NavConfig::default()
    };
    let graph = NavGraph::new(bake_navmesh(&triangles, &[], config).unwrap());
    (world, graph, npc, target)
}

#[test]
fn follows_corners_then_arrives_once_and_stays_idle_without_commands() {
    let (mut world, graph, npc, _) = fixture();
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    let tick = |s: &mut NpcState, w: &World| s.tick(w, &physics, Some(&graph), npc, 0.01);
    assert_eq!(tick(&mut state, &world).direction, Vec3::ZERO);
    let destination = Vec3::new(9., 0., 9.);
    state.replace(NpcCommand::GoTo(destination)).unwrap();
    assert!(tick(&mut state, &world).direction.x > 0.9);
    let path = graph.find_path(Vec3::new(1., 0., 1.), destination).unwrap();
    assert_eq!(path.status, PathStatus::Found);
    assert!(path.points.len() > 2);
    let mut events = vec![];
    for point in &path.points[1..] {
        world
            .set_root_pose(npc, *point + Vec3::Y * 0.9, Quat::IDENTITY)
            .unwrap();
        events.extend(tick(&mut state, &world).event);
    }
    assert_eq!(events, [NpcResult::Arrived]);
    assert_eq!(state.status(), NpcStatus::Finished(NpcResult::Arrived));
    assert_eq!(tick(&mut state, &world).event, None);
}

#[test]
fn missing_graph_invalid_start_and_partial_are_distinct() {
    let (mut world, graph, npc, _) = fixture();
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    let destination = Vec3::new(20., 0., 1.);
    let go = NpcCommand::GoTo(destination);
    state.replace(go.clone()).unwrap();
    let step = state.tick(&world, &physics, None, npc, 0.1);
    assert_eq!(step.direction, Vec3::ZERO);
    assert_eq!(step.event, Some(NpcResult::Failed(NavFailure::Unavailable)));
    state.replace(go.clone()).unwrap();
    let tick = |s: &mut NpcState, w: &World| s.tick(w, &physics, Some(&graph), npc, 0.1);
    assert!(tick(&mut state, &world).direction.x > 0.99);
    let path = graph.find_path(Vec3::new(1., 0., 1.), destination).unwrap();
    assert_eq!(path.status, PathStatus::Partial);
    let end = *path.points.last().unwrap();
    world
        .set_root_pose(npc, end + Vec3::Y * 0.9, Quat::IDENTITY)
        .unwrap();
    assert_eq!(tick(&mut state, &world).event, Some(NpcResult::Partial));
    world
        .set_root_pose(npc, Vec3::new(-2., 0.9, 1.), Quat::IDENTITY)
        .unwrap();
    state.replace(go).unwrap();
    assert_eq!(
        tick(&mut state, &world).event,
        Some(NpcResult::Failed(NavFailure::Path(PathError::StartOffMesh)))
    );
}

#[test]
fn chase_repaths_on_interval_and_loses_inactive_or_deleted_target() {
    let (mut world, graph, npc, target) = fixture();
    let mut state = NpcState::default();
    let physics = PhysicsScriptState::default();
    let tick = |s: &mut NpcState, w: &World, dt| s.tick(w, &physics, Some(&graph), npc, dt);
    state.replace(NpcCommand::Chase(target)).unwrap();
    assert_eq!(tick(&mut state, &world, 0.1).direction, Vec3::X);
    world
        .set_root_pose(target, Vec3::new(1.75, 0.9, 1.), Quat::IDENTITY)
        .unwrap();
    assert_eq!(tick(&mut state, &world, 0.1).event, None);
    assert_eq!(
        tick(&mut state, &world, 0.41).event,
        Some(NpcResult::Arrived)
    );
    assert_eq!(tick(&mut state, &world, 0.6).event, None);
    world
        .set_root_pose(target, Vec3::new(8., 0.9, 1.), Quat::IDENTITY)
        .unwrap();
    assert_eq!(tick(&mut state, &world, 0.1).direction, Vec3::X);
    world.set_active(target, false).unwrap();
    assert_eq!(
        tick(&mut state, &world, 0.01).event,
        Some(NpcResult::TargetLost)
    );
    world.set_active(target, true).unwrap();
    state.replace(NpcCommand::Chase(target)).unwrap();
    world.despawn_many(&[target]).unwrap();
    assert_eq!(
        tick(&mut state, &world, 0.01).event,
        Some(NpcResult::TargetLost)
    );
    assert!(state.command().is_none());
}

#[test]
fn coincident_xz_on_another_or_unmeshed_floor_is_not_arrival() {
    let (world, graph, npc, _) = fixture();
    for y in [3., 1.25] {
        let mut state = NpcState::default();
        state
            .replace(NpcCommand::GoTo(Vec3::new(1., y, 1.)))
            .unwrap();
        let step = state.tick(
            &world,
            &PhysicsScriptState::default(),
            Some(&graph),
            npc,
            0.1,
        );
        assert_eq!(step.event, Some(NpcResult::Partial));
        assert_eq!(step.direction, Vec3::ZERO);
    }
}

#[test]
fn patrol_waits_loops_and_validates_before_replacing() {
    let (mut world, graph, npc, target) = fixture();
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    let tick = |s: &mut NpcState, w: &World, dt| s.tick(w, &physics, Some(&graph), npc, dt);
    state
        .replace(NpcCommand::Patrol(vec![
            PatrolStop {
                point: Vec3::new(1., 0., 1.),
                wait: 0.5,
            },
            PatrolStop {
                point: Vec3::new(8., 0., 1.),
                wait: 0.0,
            },
        ]))
        .unwrap();
    assert_eq!(
        tick(&mut state, &world, 0.1).event,
        Some(NpcResult::PatrolStop(0))
    );
    assert!(state.replace(NpcCommand::Patrol(vec![])).is_err());
    assert!(state.replace(NpcCommand::GoTo(Vec3::NAN)).is_err());
    assert_eq!(tick(&mut state, &world, 0.2).direction, Vec3::ZERO);
    assert_eq!(tick(&mut state, &world, 0.31).direction, Vec3::X);
    world
        .set_root_pose(npc, Vec3::new(8., 0.9, 1.), Quat::IDENTITY)
        .unwrap();
    assert_eq!(
        tick(&mut state, &world, 0.1).event,
        Some(NpcResult::PatrolStop(1))
    );
    assert_eq!(tick(&mut state, &world, 0.1).direction, Vec3::NEG_X);
    assert_eq!(
        state.replace(NpcCommand::Chase(target)),
        Ok(Some(NpcResult::Replaced))
    );
    assert_eq!(
        state.replace(NpcCommand::Stop),
        Ok(Some(NpcResult::Stopped))
    );
    assert_eq!(tick(&mut state, &world, 0.1).direction, Vec3::ZERO);
    assert_eq!(state.status(), NpcStatus::Idle);
}
