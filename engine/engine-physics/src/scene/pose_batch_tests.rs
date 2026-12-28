use super::*;
use engine_scene::SceneDocument;

const SOURCE: &str = "[[objects]]\nid='cam'\n[objects.camera]\n\
 [[objects]]\nid='a'\n[objects.transform]\nscale=[0,-2,1]\n\
 [[objects]]\nid='child'\nparent='a'\n[objects.transform]\nposition=[2,3,4]\n\
 [[objects]]\nid='b'\n[[objects]]\nid='other'\n[[objects]]\nid='fixed'\n[[objects]]\nid='kin'\n";

fn setup(shared: bool) -> (World, PhysicsSceneSync) {
    let w = World::from_document(&SceneDocument::parse("batch", SOURCE).unwrap()).unwrap();
    let mut binds = Vec::new();
    for (id, kind) in [
        ("a", BodyKind::Dynamic),
        (if shared { "a" } else { "b" }, BodyKind::Dynamic),
        ("fixed", BodyKind::Static),
        ("kin", BodyKind::Kinematic),
    ] {
        binds.push(PhysicsSceneBinding {
            object: w.handle(id).unwrap(),
            body: BodyHandle(binds.len() as u64 + 1),
            kind,
            character_controller: None,
        });
    }
    let sync = PhysicsSceneSync::new(&w, binds).unwrap();
    (w, sync)
}

fn p(x: f32) -> ExactPose {
    ExactPose {
        position: Vec3::new(x, -x, x * 0.5).into(),
        rotation: Quat::from_euler(EulerRot::YXZ, 0.734 * x, 0.9, 0.2) * 2.0,
    }
}

fn compare_caches(a: &World, b: &World) {
    for obj in a.objects() {
        let h = obj.handle;
        assert_eq!(obj.transform, b.object(h).unwrap().transform);
        assert_eq!(
            a.world_matrix(h).unwrap().to_cols_array().map(f32::to_bits),
            b.world_matrix(h).unwrap().to_cols_array().map(f32::to_bits)
        );
        assert_eq!(
            a.world_rotation(h).unwrap().to_array().map(f32::to_bits),
            b.world_rotation(h).unwrap().to_array().map(f32::to_bits)
        );
    }
}

#[test]
fn batch_matches_scalar_including_failure_prefix_aliases_and_next_commands() {
    let bad = ExactPose {
        rotation: Quat::from_xyzw(0., 0., 0., 0.),
        ..ExactPose::IDENTITY
    };
    for shared in [false, true] {
        for input in [
            vec![(1, p(1.)), (3, bad), (2, p(2.)), (4, bad), (1, p(3.))],
            vec![(1, p(1.)), (1, p(3.)), (2, p(5.))],
            vec![(1, p(1.)), (2, bad), (1, p(3.))],
            vec![(97, bad), (1, p(1.)), (3, bad), (2, bad), (1, p(3.))],
            vec![(1, p(1.)), (1, bad), (2, p(3.))],
            vec![(2, bad), (1, p(3.))],
            vec![(3, bad), (97, bad), (4, bad)],
            vec![],
        ] {
            let (w, sync) = setup(shared);
            let (mut a, mut b) = (w.clone(), w);
            let (mut sa, mut sb) = (sync.clone(), sync);
            let other = a.handle("other").unwrap();
            let dirty = LocalTransform {
                position: Vec3::splat(9.),
                ..LocalTransform::default()
            };
            a.set_local_transform(other, dirty).unwrap();
            b.set_local_transform(other, dirty).unwrap();
            let input: Vec<_> = input
                .into_iter()
                .map(|(id, p)| (BodyHandle(id), p))
                .collect();
            let expected = input.iter().try_for_each(|&(id, p)| {
                let Some(&i) = sb.binding_indices.get(&id) else {
                    return Ok(());
                };
                let bind = sb.bindings[i];
                if bind.kind == BodyKind::Dynamic {
                    b.set_root_pose(bind.object, p.position.to_vec3(), p.rotation)
                        .map_err(|_| PhysicsSceneSyncError::MissingObject(bind.object))?;
                    sb.last_synced[i] = world_pose(&b, bind.object)?;
                }
                Ok(())
            });
            assert_eq!(sa.apply_physics_poses(&mut a, &input), expected);
            compare_caches(&a, &b);
            assert_eq!(sa.last_synced, sb.last_synced);
            assert_eq!(
                sa.sync_world_commands(&mut a),
                sb.sync_world_commands(&mut b)
            );
        }
    }
}

#[test]
fn each_call_rotates_removed_bodies_once_even_if_no_pose_is_accepted() {
    let bad = ExactPose {
        position: Vec3::NAN.into(),
        ..ExactPose::IDENTITY
    };
    for input in [
        vec![],
        vec![(BodyHandle(3), bad), (BodyHandle(99), bad)],
        vec![(BodyHandle(1), bad), (BodyHandle(2), p(1.))],
        vec![(BodyHandle(2), p(1.)), (BodyHandle(1), bad)],
    ] {
        let (mut w, mut sync) = setup(false);
        let removed = w.handle("kin").unwrap();
        sync.remove_objects(&[removed]);
        let _ = sync.apply_physics_poses(&mut w, &input);
        assert_eq!(sync.object_for_body(BodyHandle(4)), Some(removed));
        sync.apply_physics_poses(&mut w, &[]).unwrap();
        assert_eq!(sync.object_for_body(BodyHandle(4)), None);
    }
}

#[test]
fn stale_bound_handle_stops_updates_after_the_valid_prefix() {
    let (mut w, mut sync) = setup(false);
    let stale = w.handle("b").unwrap();
    w.despawn_many(&[stale]).unwrap();
    assert_eq!(
        sync.apply_physics_poses(
            &mut w,
            &[
                (BodyHandle(1), p(1.)),
                (BodyHandle(2), p(2.)),
                (BodyHandle(1), p(3.))
            ]
        ),
        Err(PhysicsSceneSyncError::MissingObject(stale))
    );
    let h = w.handle("a").unwrap();
    assert_eq!(
        w.world_matrix(h).unwrap().w_axis.truncate(),
        p(1.).position.to_vec3()
    );
    assert_eq!(sync.last_synced[0], world_pose(&w, h).unwrap());
}

#[test]
fn simulation_and_interpolated_frames_match_the_scalar_path_then_restore() {
    let (mut w, mut sync) = setup(false);
    let (mut scalar, mut reference) = (w.clone(), sync.clone());
    let poses = [1., 2.].map(|x| {
        let v = p(x);
        (
            BodyHandle(x as u64),
            ExactPose::new(v.position, v.rotation).unwrap(),
        )
    });
    let prev = [ExactPose::IDENTITY; 2];
    for &entry in &poses {
        reference
            .apply_physics_poses(&mut scalar, &[entry])
            .unwrap();
    }
    sync.apply_physics_poses(&mut w, &poses).unwrap();
    for (&(body, _), saved) in poses.iter().zip(&sync.last_synced) {
        assert_eq!(
            *saved,
            world_pose(&w, sync.object_for_body(body).unwrap()).unwrap()
        );
    }
    for (s, scene) in [(&mut reference, &mut scalar), (&mut sync, &mut w)] {
        s.record_interpolation(&poses, &prev, 1, 0.5);
        s.apply_render_poses(scene).unwrap();
    }
    assert_eq!(scalar.build_frame(), w.build_frame());
    compare_caches(&w, &scalar);
    let a = w.handle("a").unwrap();
    assert_eq!(
        w.world_matrix(a).unwrap().w_axis.truncate(),
        poses[0].1.position.to_vec3() * 0.5
    );
    reference.restore_physics_poses(&mut scalar);
    sync.restore_physics_poses(&mut w);
    compare_caches(&w, &scalar);
    assert_eq!(
        w.world_matrix(a).unwrap().w_axis.truncate(),
        poses[0].1.position.to_vec3()
    );
    assert!(sync.sync_world_commands(&mut w).unwrap().is_empty());
}
