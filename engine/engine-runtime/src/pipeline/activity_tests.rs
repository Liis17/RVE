use super::*;
use engine_scene::SceneDocument;

const SPEAKER_SCENE: &str = "[[assets]]\npath = \"/audio/hum.wav\"\n\
        [[objects]]\nid = \"camera\"\n[objects.camera]\n\
        [[objects]]\nid = \"ball\"\n[objects.collider]\n\
        [objects.audio_source]\nclip = \"/audio/hum.wav\"\nplay_on_start = true\n";

#[test]
fn hiding_removes_body_and_sound_and_showing_recreates_body_and_restarts_sound() {
    let document = SceneDocument::parse("activity.rvescene", SPEAKER_SCENE).unwrap();
    let mut world = World::from_document(&document).unwrap();
    let ball = world.handle("ball").unwrap();
    let mut sync = PhysicsSceneSync::new(&world, Vec::new()).unwrap();
    let mut spawn = SpawnPhysics::default();
    let inserted = sync
        .insert_objects(&world, &[ball], &spawn.geometry, &mut spawn.shapes)
        .unwrap();
    assert_eq!(inserted.len(), 1);
    let body = sync.bindings()[0].body;

    world.set_active(ball, false).unwrap();
    let hidden = apply_activity_changes(&mut world, Some(&mut sync), &mut spawn);
    assert!(
        matches!(hidden.as_slice(), [AudioRequest::StopSource { object, .. }] if *object == ball),
        "{hidden:?}"
    );
    assert_eq!(spawn.changes, [BodyChange::Remove { handle: body }]);
    assert!(sync.bindings().is_empty());

    spawn.changes.clear();
    world.set_active(ball, true).unwrap();
    let shown = apply_activity_changes(&mut world, Some(&mut sync), &mut spawn);
    assert!(
        matches!(shown.as_slice(), [AudioRequest::PlaySource { object, .. }] if *object == ball),
        "{shown:?}"
    );
    assert!(
        matches!(spawn.changes.as_slice(), [BodyChange::Insert { .. }]),
        "{:?}",
        spawn.changes
    );
    assert_eq!(sync.bindings().len(), 1);
}

#[test]
fn destroying_an_inactive_object_removes_no_body_and_is_not_double_removed() {
    let document = SceneDocument::parse("activity.rvescene", SPEAKER_SCENE).unwrap();
    let mut world = World::from_document(&document).unwrap();
    let ball = world.handle("ball").unwrap();
    let mut sync = PhysicsSceneSync::new(&world, Vec::new()).unwrap();
    let mut spawn = SpawnPhysics::default();
    sync.insert_objects(&world, &[ball], &spawn.geometry, &mut spawn.shapes)
        .unwrap();
    let body = sync.bindings()[0].body;

    world.set_active(ball, false).unwrap();
    apply_activity_changes(&mut world, Some(&mut sync), &mut spawn);
    spawn.changes.clear();
    world.despawn_many(&[ball]).unwrap();
    let removed = sync.remove_objects(&[ball]);
    assert!(removed.is_empty(), "{removed:?}");
    assert!(spawn.changes.is_empty());
    assert_eq!(sync.object_for_body(body), Some(ball));
}

#[test]
fn a_returned_body_is_created_next_to_an_object_that_cannot_have_one() {
    let ball = |id: &str| {
        format!(
            "[[objects]]\nid='{id}'\n[objects.transform]\nposition=[1e30,0,0]\n[objects.collider]\n"
        )
    };
    let source = format!(
        "[[objects]]\nid='camera'\n[objects.camera]\n{}{}",
        ball("broken"),
        ball("good")
    );
    let document = SceneDocument::parse("returned.rvescene", &source).unwrap();
    let mut world = World::from_document(&document).unwrap();
    let mut sync = PhysicsSceneSync::new(&world, Vec::new()).unwrap();
    let mut spawn = SpawnPhysics::default();
    let handles = ["broken", "good"].map(|id| world.handle(id).unwrap());
    let inserted = spawn.insert_scene_bodies(&mut sync, &world, &handles);
    assert!(inserted.is_ok() && sync.bindings().is_empty());

    for handle in handles {
        let mut transform = world.object(handle).unwrap().transform;
        transform.position = Vec3::ZERO;
        if handle == handles[0] {
            transform.scale = Vec3::ZERO;
        }
        world.set_local_transform(handle, transform).unwrap();
    }
    for _ in 0..3 {
        spawn.insert_returned(&mut sync, &mut world);
    }
    assert!(matches!(
        spawn.changes.as_slice(),
        [BodyChange::Insert { .. }]
    ));
    assert_eq!(sync.bindings()[0].object, handles[1]);
    assert_eq!(sync.take_warnings().len(), 1);
}
