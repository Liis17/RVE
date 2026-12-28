//! Точные локальные и мировые позиции: прямой, инкрементальный и полный расчёт, семантика
//! прежних записей и смена родителя на расстоянии до ±10 000 км.

use super::{
    LocalTransform, ObjectEdit, ObjectHandle, SpawnOptions, World, take_transform_updates,
};
use crate::document::SceneDocument;
use crate::prefab::PrefabTemplate;
use engine_core::position::WorldPosition;
use engine_files::VirtualPath;
use glam::{DMat3, DVec3, EulerRot, Mat4, Quat, Vec3};

const FAR: f64 = 10_000_000.0;
const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

fn at(meters: [f64; 3]) -> WorldPosition {
    WorldPosition::from_meters(meters).unwrap()
}

fn world(objects: &str) -> World {
    let text = format!("{CAMERA}{objects}");
    World::from_document(&SceneDocument::parse("exact.rvescene", &text).unwrap()).unwrap()
}

fn object(id: &str, parent: Option<&str>, transform: &str) -> String {
    let parent = parent.map_or(String::new(), |parent| format!("parent = \"{parent}\"\n"));
    format!("[[objects]]\nid = \"{id}\"\n{parent}[objects.transform]\n{transform}\n")
}

fn parts(meters: [f64; 3]) -> String {
    let (sector, offset) = at(meters).parts();
    format!("position_parts = {{ sector = {sector:?}, offset = {offset:?} }}")
}

fn handle(world: &World, id: &str) -> ObjectHandle {
    world.handle(id).unwrap()
}

fn distance(actual: WorldPosition, expected: WorldPosition) -> f64 {
    DVec3::from_array(actual.relative_to(expected)).length()
}

/// Кеш, прямой расчёт и полный пересчёт дают одну позицию; возвращает её.
fn everywhere(world: &World, object: ObjectHandle) -> WorldPosition {
    let mut clean = world.clone();
    clean.recalculate_world_matrices();
    let cached = clean.exact_world_position(object).unwrap();
    assert_eq!(world.current_exact_world_position(object), Some(cached));
    clean.recalculate_all_for_test();
    assert_eq!(clean.exact_world_position(object), Some(cached));
    cached
}

fn y90(point: DVec3) -> DVec3 {
    DVec3::new(point.z, point.y, -point.x)
}

#[test]
fn centimeters_survive_far_roots_and_children() {
    for far in [0.0, FAR, -FAR] {
        for axis in 0..3 {
            for step in [-0.01, 0.01] {
                let mut start = [far; 3];
                start[axis] += step;
                let mut local = [-far; 3];
                local[axis] += step;
                let mut world = world(&format!(
                    "{}{}{}",
                    object("root", None, &parts(start)),
                    object("child", Some("root"), &parts(local)),
                    object("grand", Some("child"), &parts(start)),
                ));
                let root = handle(&world, "root");
                let child = handle(&world, "child");
                let grand = handle(&world, "grand");
                let mut child_expected = [0.0; 3];
                child_expected[axis] = 2.0 * step;
                let mut grand_expected = start;
                grand_expected[axis] += 2.0 * step;
                assert!(distance(everywhere(&world, root), at(start)) < 1e-4);
                assert!(distance(everywhere(&world, child), at(child_expected)) < 1e-4);
                assert!(distance(everywhere(&world, grand), at(grand_expected)) < 1e-4);

                // Явный сдвиг на сантиметр через границу сектора и обратно.
                let mut boundary = [far; 3];
                boundary[axis] = (far / 1024.0).round() * 1024.0 + 512.0;
                for shift in [-0.01, 0.01] {
                    let mut target = boundary;
                    target[axis] += shift;
                    world.set_exact_world_position(child, at(target)).unwrap();
                    assert!(distance(everywhere(&world, child), at(target)) < 1e-4);
                    assert!(distance(everywhere(&world, root), at(start)) < 1e-4);
                }
            }
        }
    }
}

#[test]
fn rotated_scaled_parent_uses_a_precise_basis() {
    let start = [FAR + 0.01, -FAR, FAR];
    let local = DVec3::new(-FAR / 2.0, FAR / 2.0 + 0.01, FAR / 2.0);
    let world = world(&format!(
        "{}{}",
        object(
            "root",
            None,
            &format!("{}\nrotation = [0, 90, 0]\nscale = [2, 2, 2]", parts(start))
        ),
        object("child", Some("root"), &parts(local.to_array())),
    ));
    let expected = DVec3::from_array(start) + y90(local * 2.0);
    let actual = everywhere(&world, handle(&world, "child"));
    assert!(distance(actual, at(expected.to_array())) < 1e-4);
}

#[test]
fn sheared_chain_matches_an_f64_reference() {
    let rotations = [[10.0, 30.0, -20.0], [-35.0, 5.0, 70.0], [0.0, -120.0, 15.0]];
    let scales = [[2.0, 1.0, 0.5], [-1.0, 1.5, 1.0], [1.0, 1.0, 3.0]];
    let position = [12_345.678, -600.1, 9_876.54];
    let mut text = String::new();
    let mut basis = DMat3::IDENTITY;
    let mut expected = DVec3::ZERO;
    for index in 0..3_usize {
        let id = format!("o{index}");
        let parent = index.checked_sub(1).map(|index: usize| format!("o{index}"));
        text += &object(
            &id,
            parent.as_deref(),
            &format!(
                "{}\nrotation = {:?}\nscale = {:?}",
                parts(position),
                rotations[index],
                scales[index]
            ),
        );
        expected += basis * DVec3::from_array(position);
        let angles = DVec3::from_array(rotations[index]) * (std::f64::consts::PI / 180.0);
        basis *= DMat3::from_euler(EulerRot::YXZ, angles.y, angles.x, angles.z)
            * DMat3::from_diagonal(DVec3::from_array(scales[index]));
    }
    let mut world = world(&text);
    let last = handle(&world, "o2");
    // Части входа округлены до 1.5e-5 м и растянуты масштабом не больше чем втрое на уровень.
    assert!(distance(everywhere(&world, last), at(expected.to_array())) < 5e-4);

    let target = at([FAR + 0.01, -FAR, 7.77]);
    world.set_exact_world_position(last, target).unwrap();
    assert!(distance(everywhere(&world, last), target) < 5e-4);
}

#[test]
fn small_moves_accumulate_through_a_deep_chain() {
    let mut text = object("o0", None, "position = [4096.0, 0.0, 0.0]");
    for index in 1..32 {
        text += &object(
            &format!("o{index}"),
            Some(&format!("o{}", index - 1)),
            "position = [0.00001, 0.0, 0.0]",
        );
    }
    let world = world(&text);
    let actual = everywhere(&world, handle(&world, "o31"));
    let expected = at([4096.0 + 31.0 * f64::from(0.000_01_f32), 0.0, 0.0]);
    assert!(distance(actual, expected) < 2e-5);
    assert!(actual.relative_to(at([4096.0, 0.0, 0.0]))[0] > 2.5e-4);
}

#[test]
fn old_matrices_do_not_depend_on_precise_positions() {
    let text = format!(
        "{}{}",
        object(
            "root",
            None,
            &format!("{}\nrotation = [5, 30, 7]", parts([FAR + 0.01, 1.0, 2.0]))
        ),
        object(
            "child",
            Some("root"),
            "position = [-10000000.0, 600.1, -0.0]\nscale = [1, 2, 3]"
        ),
    );
    let world = world(&text);
    let root = LocalTransform {
        position: Vec3::new(10_000_000.01_f64 as f32, 1.0, 2.0),
        rotation_deg: Vec3::new(5.0, 30.0, 7.0),
        scale: Vec3::ONE,
    };
    let child = LocalTransform {
        position: Vec3::new(-10_000_000.0, 600.1, -0.0),
        rotation_deg: Vec3::ZERO,
        scale: Vec3::new(1.0, 2.0, 3.0),
    };
    let expected = root.matrix() * child.matrix();
    let actual = world.world_matrix(handle(&world, "child")).unwrap();
    let bits = |matrix: Mat4| matrix.to_cols_array().map(f32::to_bits);
    assert_eq!(bits(actual), bits(expected));
    assert_eq!(
        world.world_position(handle(&world, "child")),
        Some(expected.w_axis.truncate())
    );
}

#[test]
fn precise_reads_follow_the_cache_contract() {
    let mut world = world(&format!(
        "{}{}",
        object("root", None, &parts([FAR + 0.01, 0.0, 0.0])),
        object("child", Some("root"), &parts([-FAR, 0.0, 0.0])),
    ));
    let root = handle(&world, "root");
    let child = handle(&world, "child");
    // Старый перенос матрицы теряет сантиметр, точная позиция его сохраняет.
    assert_eq!(world.world_position(child).unwrap().x, 0.0);
    assert!(distance(everywhere(&world, child), at([0.01, 0.0, 0.0])) < 1e-4);

    let before = world.exact_world_position(child).unwrap();
    world
        .set_exact_local_position(root, at([FAR + 0.02, 0.0, 0.0]))
        .unwrap();
    assert_eq!(world.exact_world_position(child), Some(before));
    let fresh = world.current_exact_world_position(child).unwrap();
    assert!(distance(fresh, at([0.02, 0.0, 0.0])) < 1e-4);
    take_transform_updates();
    world.recalculate_world_matrices();
    assert_eq!(take_transform_updates(), 2);
    assert_eq!(world.exact_world_position(child), Some(fresh));
    world.recalculate_world_matrices();
    assert_eq!(take_transform_updates(), 0);
}

#[test]
fn precise_writes_reject_without_changes() {
    let edge = at([f64::from(i32::MAX) * 1024.0, 0.0, 0.0]);
    let mut world = world(&format!(
        "{}{}{}{}[[objects]]\nid = \"rock\"\nstatic = true\n",
        object("root", None, &parts([FAR + 0.01, 0.0, 0.0])),
        object("child", Some("root"), "position = [1.0, 2.0, 3.0]"),
        object("flat", None, "scale = [1.0, 0.0, 1.0]"),
        object("inner", Some("flat"), "position = [1.0, 0.0, 0.0]"),
    ));
    let child = handle(&world, "child");
    let inner = handle(&world, "inner");
    let rock = handle(&world, "rock");
    let before = world.local_pose(child).unwrap();
    assert!(world.set_exact_local_position(child, edge).is_err());
    assert_eq!(world.local_pose(child), Some(before));
    let before = world.local_pose(inner).unwrap();
    assert!(world.set_exact_world_position(inner, edge).is_err());
    assert_eq!(world.local_pose(inner), Some(before));
    assert!(world.set_exact_world_position(rock, edge).is_err());
    assert!(world.set_exact_local_position(rock, edge).is_err());
    assert!(
        world
            .set_exact_local_position(super::NO_OBJECT, edge)
            .is_err()
    );
    assert_eq!(world.exact_world_position(super::NO_OBJECT), None);

    // Проверки прежней записи действуют и для значения, равного текущему.
    let shown = world.world_position(rock).unwrap();
    assert!(world.set_world_position(rock, shown).is_err());
    let shown = world.world_position(inner).unwrap();
    assert!(world.set_world_position(inner, shown).is_err());
    assert!(world.check_world_position(inner, shown).is_err());
}

#[test]
fn old_local_writes_keep_unchanged_axes() {
    let start = [FAR + 0.01, 600.1, -FAR - 0.01];
    let mut world = world(&object("root", None, &parts(start)));
    let root = handle(&world, "root");
    let mut transform = *world.local_transform(root).unwrap();
    transform.rotation_deg = Vec3::new(1.0, 2.0, 3.0);
    transform.scale = Vec3::splat(2.0);
    world.set_local_transform(root, transform).unwrap();
    assert_eq!(world.exact_local_position(root), Some(at(start)));
    transform.position.y = -4.0;
    world.set_local_transform(root, transform).unwrap();
    assert_eq!(
        world.exact_local_position(root),
        Some(at([start[0], -4.0, start[2]]))
    );

    // Падение физики меняет только Y.
    let shown = world.local_transform(root).unwrap().position;
    let rotation = Quat::from_rotation_y(0.3);
    world
        .set_root_pose(root, Vec3::new(shown.x, -5.0, shown.z), rotation)
        .unwrap();
    assert_eq!(
        world.exact_local_position(root),
        Some(at([start[0], -5.0, start[2]]))
    );

    // Явное целое значение сбрасывает дробь, хотя проекция f32 та же.
    world
        .set_exact_local_position(root, at([FAR, -5.0, start[2]]))
        .unwrap();
    assert_eq!(world.local_transform(root).unwrap().position.x, shown.x);
    assert_eq!(
        world.exact_local_position(root),
        Some(at([FAR, -5.0, start[2]]))
    );
}

#[test]
fn batch_root_poses_keep_the_successful_prefix() {
    let start = [FAR + 0.01, 1.0, 600.1];
    let mut world = world(&format!(
        "{}{}{}",
        object("a", None, &parts(start)),
        object("b", None, &parts(start)),
        object("child", Some("a"), "position = [0.0, 1.0, 0.0]"),
    ));
    let [a, b, child] = ["a", "b", "child"].map(|id| handle(&world, id));
    let shown = world.local_transform(a).unwrap().position;
    let fallen = shown.with_y(-3.0);
    take_transform_updates();
    let error = world
        .set_root_poses([
            (a, fallen, Quat::IDENTITY),
            (child, fallen, Quat::IDENTITY),
            (b, fallen, Quat::IDENTITY),
        ])
        .unwrap_err();
    assert_eq!(error.0, 1);
    assert_eq!(take_transform_updates(), 2);
    assert_eq!(
        world.exact_world_position(a),
        Some(at([start[0], -3.0, start[2]]))
    );
    assert_eq!(world.exact_world_position(b), Some(at(start)));
}

#[test]
fn writing_back_the_old_world_position_is_lossless() {
    let mut world = world(&format!(
        "{}{}",
        object(
            "root",
            None,
            &format!("{}\nrotation = [10, 30, 5]", parts([FAR + 0.01, 1.0, -FAR]))
        ),
        object("child", Some("root"), &parts([-600.1, 20.01, 1000.01])),
    ));
    let root = handle(&world, "root");
    let child = handle(&world, "child");
    for stale in [false, true] {
        for object in [root, child] {
            if stale {
                let start = world.exact_local_position(root).unwrap();
                world
                    .set_exact_local_position(root, start.translated([0.03, 0.0, 0.0]).unwrap())
                    .unwrap();
            }
            let pose = world.local_pose(object).unwrap();
            let shown = world.world_position(object).unwrap();
            world.check_world_position(object, shown).unwrap();
            world.set_world_position(object, shown).unwrap();
            assert_eq!(world.local_pose(object), Some(pose));

            let before = world
                .current_exact_world_position(object)
                .unwrap()
                .to_meters();
            world
                .apply_edit(&ObjectEdit::SetWorldPosition {
                    object,
                    position: shown.with_y(7.25),
                })
                .unwrap();
            let expected = at([before[0], 7.25, before[2]]);
            assert!(distance(everywhere(&world, object), expected) < 1e-3);
            world.recalculate_world_matrices();
        }
    }
}

/// Два родителя с одинаковым базисом и внук в 10 000 км от переносимого объекта.
fn reparent_scene(second_basis: &str) -> World {
    world(&format!(
        "{}{}{}{}",
        object(
            "a",
            None,
            &format!("{}\nrotation = [0, 40, 0]", parts([FAR + 0.01, 0.0, 0.0]))
        ),
        object(
            "b",
            None,
            &format!("{}\n{second_basis}", parts([-FAR, 600.1, 3.0]))
        ),
        object(
            "mid",
            Some("a"),
            &format!(
                "{}\nrotation = [0, 30, 0]\nscale = [1, 1.5, 0.7]",
                parts([5.01, 6.0, 7.0])
            )
        ),
        object("grand", Some("mid"), &parts([FAR + 0.01, -FAR, FAR])),
    ))
}

#[test]
fn reparent_between_equal_bases_keeps_rotation_scale_and_descendants() {
    let mut world = reparent_scene("rotation = [0, 40, 0]");
    let [a, b, mid, grand] = ["a", "b", "mid", "grand"].map(|id| handle(&world, id));
    let pose = world.local_pose(mid).unwrap();
    let grand_pose = world.local_pose(grand).unwrap();
    let mid_world = everywhere(&world, mid);
    let grand_world = everywhere(&world, grand);
    for parent in [b, a, b] {
        world.set_parent(mid, Some(parent), true).unwrap();
        let bits = |v: Vec3| v.to_array().map(f32::to_bits);
        let moved = *world.local_transform(mid).unwrap();
        assert_eq!(
            bits(moved.rotation_deg),
            bits(pose.transform().rotation_deg)
        );
        assert_eq!(bits(moved.scale), bits(pose.transform().scale));
        assert_eq!(world.local_pose(grand), Some(grand_pose));
        assert!(distance(everywhere(&world, mid), mid_world) < 1e-3);
        assert!(distance(everywhere(&world, grand), grand_world) < 1e-3);
    }
}

#[test]
fn reparent_under_an_identical_frame_keeps_exact_parts() {
    let mut world = world(&format!(
        "{}{}",
        object("origin", None, "position = [0.0, 0.0, 0.0]"),
        object(
            "free",
            None,
            &format!(
                "{}\nrotation = [0, 30, 0]",
                parts([600.1, FAR + 0.01, -1.0])
            )
        ),
    ));
    let origin = handle(&world, "origin");
    let free = handle(&world, "free");
    let pose = world.local_pose(free).unwrap();
    for parent in [Some(origin), None] {
        world.set_parent(free, parent, true).unwrap();
        assert_eq!(world.local_pose(free), Some(pose));
    }
}

#[test]
fn reparent_between_different_bases_keeps_the_moved_object_and_local_descendants() {
    let mut world = reparent_scene("rotation = [12, -75, 33]\nscale = [2, 2, 2]");
    let [b, mid, grand] = ["b", "mid", "grand"].map(|id| handle(&world, id));
    let grand_pose = world.local_pose(grand).unwrap();
    let mid_world = everywhere(&world, mid);
    let grand_world = everywhere(&world, grand);
    world.set_parent(mid, Some(b), true).unwrap();
    assert!(distance(everywhere(&world, mid), mid_world) < 1e-3);
    assert_eq!(world.local_pose(grand), Some(grand_pose));
    // Поворот и масштаб округляются до f32: внук в 17 000 км может сместиться на метры.
    let shift = distance(everywhere(&world, grand), grand_world);
    println!("сдвиг внука при разных базисах: {shift} м");
    assert!(shift < 100.0, "{shift}");
}

#[test]
fn failed_reparent_changes_nothing() {
    let far = format!("{}\nscale = [1e-7, 1e-7, 1e-7]", parts([FAR, 0.0, 0.0]));
    let mut world = world(&format!(
        "{}{}{}",
        object("tiny", None, &far),
        object("flat", None, "scale = [1.0, 0.0, 1.0]"),
        object("free", None, &parts([-FAR - 0.01, 600.1, 0.0])),
    ));
    let free = handle(&world, "free");
    let pose = world.local_pose(free).unwrap();
    for parent in ["tiny", "flat"] {
        let parent = handle(&world, parent);
        assert!(world.set_parent(free, Some(parent), true).is_err());
        assert_eq!(world.object(free).unwrap().parent, None);
        assert_eq!(world.local_pose(free), Some(pose));
        assert!(world.take_activity_changes().is_empty());
    }
}

fn template(prefab: &str) -> PrefabTemplate {
    let path = VirtualPath::parse("prefabs/far.rveprefab").unwrap();
    PrefabTemplate::load(&path, &mut |_| Ok(prefab.to_owned())).unwrap()
}

fn spawn(world: &mut World, template: &PrefabTemplate, options: SpawnOptions) -> Vec<ObjectHandle> {
    let reserved = template
        .objects
        .iter()
        .map(|_| world.reserve_object())
        .collect();
    world.spawn(reserved, template, options).unwrap()
}

#[test]
fn spawn_scene_replacement_and_slot_reuse_carry_precise_positions() {
    let prefab = format!(
        "{}{}",
        object("root", None, &parts([FAR + 0.01, 0.0, 0.0])),
        object("child", Some("root"), &parts([600.1, 0.0, 0.0])),
    );
    let template = template(&prefab);
    assert!(template.precision_warning().unwrap().object_id.is_empty());
    let mut world = world(&object("pivot", None, "position = [0.0, 0.0, 0.0]"));
    let pivot = handle(&world, "pivot");
    // Предок изменён, но кеш ещё не пересчитан.
    world
        .set_exact_local_position(pivot, at([0.0, 0.0, 1000.01]))
        .unwrap();
    let options = SpawnOptions {
        parent: Some(pivot),
        ..SpawnOptions::default()
    };
    let first = spawn(&mut world, &template, options);
    let expected = at([FAR + 600.11, 0.0, 1000.01]);
    assert!(distance(everywhere(&world, first[1]), expected) < 1e-4);

    // Явная позиция спавна сбрасывает дробь, даже если её f32 тот же.
    let options = SpawnOptions {
        position: Some(Vec3::new(FAR as f32, 0.0, 0.0).into()),
        ..SpawnOptions::default()
    };
    let second = spawn(&mut world, &template, options);
    assert_eq!(everywhere(&world, second[0]), at([FAR, 0.0, 0.0]));

    world.despawn_many(&[first[0]]).unwrap();
    assert!(distance(everywhere(&world, second[1]), at([FAR + 600.1, 0.0, 0.0])) < 1e-4);
    let third = spawn(&mut world, &template, SpawnOptions::default());
    assert_eq!(everywhere(&world, third[0]), at([FAR + 0.01, 0.0, 0.0]));

    // Сохраняемый корень переживает замену сцены, новая сцена приносит свои позиции.
    assert!(world.set_keep_on_load(third[0], true));
    let kept = world.local_pose(third[1]).unwrap();
    let next = self::world(&object("next", None, &parts([-FAR - 0.01, 0.0, 0.0])));
    let mut appended = next.clone();
    appended.append_persistent_from(&world).unwrap();
    assert_eq!(appended.local_pose(third[1]), Some(kept));
    assert!(
        distance(
            everywhere(&appended, third[1]),
            at([FAR + 600.11, 0.0, 0.0])
        ) < 1e-4
    );
    world.replace_nonpersistent(next).unwrap();
    assert_eq!(world.local_pose(third[1]), Some(kept));
    assert!(distance(everywhere(&world, third[1]), at([FAR + 600.11, 0.0, 0.0])) < 1e-4);
    let next = handle(&world, "next");
    assert_eq!(everywhere(&world, next), at([-FAR - 0.01, 0.0, 0.0]));
}
