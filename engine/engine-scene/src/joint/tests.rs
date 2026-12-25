use super::*;
use crate::prefab::{PrefabTemplate, expand};
use crate::{RigidBodyComponent, SceneDocument, SpawnOptions, World};
use engine_files::VirtualPath;
use std::collections::HashMap;

const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

fn body(id: &str, kind: &str, extra: &str) -> String {
    format!(
        "[[objects]]\nid = \"{id}\"\n{extra}[objects.collider]\n[objects.rigid_body]\nkind = \"{kind}\"\n"
    )
}

fn parse(text: &str) -> Result<SceneDocument, crate::SceneError> {
    SceneDocument::parse("joint.rvescene", text)
}

fn world(text: &str) -> World {
    World::from_document(&parse(text).unwrap()).unwrap()
}

fn chained(joint: &str) -> String {
    format!(
        "{CAMERA}{}{}[objects.joint]\nconnected = \"base\"\n{joint}",
        body("base", "static", ""),
        body("arm", "dynamic", ""),
    )
}

#[test]
fn every_field_survives_a_round_trip_and_defaults_are_stable() {
    let document = parse(&chained(
        "kind = \"hinge\"\nanchor = [0.5, 0.0, 0.0]\nconnected_anchor = [0.0, 1.0, 0.0]\n\
         axis = [0.0, 0.0, 1.0]\nlimits_deg = [-45.0, 90.0]\nmotor_speed_deg = 30.0\n\
         motor_max_torque = 4.0\ncollide_connected = true\nbreak_force = 100.0\nbreak_torque = 50.0\n",
    ))
    .unwrap();
    let joint = document.objects[2].joint.clone().unwrap();
    assert_eq!(joint.kind, JointType::Hinge);
    assert_eq!(joint.connected.as_deref(), Some("base"));
    assert_eq!(joint.limits_deg, Some([-45.0, 90.0]));
    let round_trip = parse(&document.to_toml().unwrap()).unwrap();
    assert_eq!(round_trip.objects[2].joint, Some(joint));

    let defaults = parse(&format!(
        "{CAMERA}{}[objects.joint]\n",
        body("lone", "dynamic", "")
    ))
    .unwrap();
    assert_eq!(defaults.objects[1].joint, Some(JointComponent::default()));
    for kind in JointType::ALL {
        assert_eq!(JointType::parse(kind.name()), Some(kind));
    }
    assert_eq!(JointType::parse("weld"), None);
}

#[test]
fn invalid_numbers_are_rejected() {
    for field in [
        "anchor = [nan, 0.0, 0.0]",
        "axis = [0.0, 0.0, 0.0]",
        "limits_deg = [10.0, -10.0]",
        "limits_deg = [-181.0, 0.0]",
        "motor_max_torque = -1.0",
        "min_distance = 2.0\nmax_distance = 1.0",
        "min_distance = -1.0",
        "rest_length = -1.0",
        "stiffness = inf",
        "damping = -0.1",
        "break_force = 0.0",
        "break_torque = -5.0",
        "kind = \"weld\"",
        "strength = 1.0",
    ] {
        assert!(
            parse(&chained(&format!("{field}\n"))).is_err(),
            "accepted {field}"
        );
    }
}

#[test]
fn participants_need_bodies_and_one_of_them_must_be_dynamic() {
    let joint = |connected: &str| format!("[objects.joint]\nconnected = \"{connected}\"\n");
    let rejected = |text: String, message: &str| {
        let error = parse(&format!("{CAMERA}{text}")).unwrap_err();
        assert!(error.message.contains(message), "{error}");
        assert_eq!(error.object_id.as_deref(), Some("arm"));
    };
    let arm = body("arm", "dynamic", "");
    rejected(format!("{arm}{}", joint("missing")), "не существует");
    rejected(format!("{arm}{}", joint("arm")), "сам объект");
    rejected(format!("{arm}{}", joint("camera")), "без collider");
    rejected(
        format!("[[objects]]\nid = \"arm\"\n{}", joint("camera")),
        "требует collider",
    );
    rejected(
        format!(
            "{}{}{}",
            body("base", "kinematic", ""),
            body("arm", "static", ""),
            joint("base")
        ),
        "хотя бы одно dynamic",
    );
    rejected(
        format!("{}[objects.joint]\n", body("arm", "kinematic", "")),
        "хотя бы одно dynamic",
    );
    rejected(
        format!(
            "[[objects]]\nid = \"hero\"\n[objects.character_controller]\n{arm}{}",
            joint("hero")
        ),
        "character_controller",
    );
    rejected(
        "[[objects]]\nid = \"arm\"\n[objects.character_controller]\n[objects.joint]\n".to_owned(),
        "character_controller",
    );
    // Dynamic телом может быть и второй участник.
    parse(&format!(
        "{CAMERA}{}{}{}",
        body("base", "dynamic", ""),
        body("arm", "static", ""),
        joint("base")
    ))
    .unwrap();
}

#[test]
fn body_kind_and_joint_changes_are_checked_together() {
    let mut world = world(&chained(""));
    let (arm, base) = (world.handle("arm").unwrap(), world.handle("base").unwrap());
    let kind = |kind| RigidBodyComponent {
        kind,
        ..RigidBodyComponent::default()
    };
    assert!(
        world
            .set_rigid_body(arm, kind(RigidBodyKind::Static))
            .is_err()
    );
    assert!(world.object(arm).unwrap().is_dynamic_body());
    // Обе правки вместе верны, хотя первая по отдельности — нет.
    let swapped = HashMap::from([(arm, RigidBodyKind::Static), (base, RigidBodyKind::Dynamic)]);
    world.check_joints(&HashMap::new(), &swapped).unwrap();
    world
        .check_joints(
            &HashMap::from([(arm, None)]),
            &HashMap::from([(arm, RigidBodyKind::Static)]),
        )
        .unwrap();
    let to_itself = JointComponent {
        connected: Some("arm".to_owned()),
        ..JointComponent::default()
    };
    assert!(world.set_joint(arm, Some(to_itself)).is_err());
    assert!(world.joint(arm).is_some());
    world.set_joint(arm, None).unwrap();
    assert_eq!(world.joint(arm), None);
    world
        .set_rigid_body(arm, kind(RigidBodyKind::Static))
        .unwrap();
}

#[test]
fn despawning_the_target_clears_the_joint_of_the_survivor() {
    let mut world = world(&chained(""));
    let (arm, base) = (world.handle("arm").unwrap(), world.handle("base").unwrap());
    world.despawn_many(&[base]).unwrap();
    assert!(world.is_alive(arm));
    assert_eq!(world.joint(arm), None);
}

const PREFAB: &str = "[[objects]]\nid = \"crane\"\n[objects.collider]\n[objects.rigid_body]\n\
[[objects]]\nid = \"hook\"\nparent = \"crane\"\n[objects.collider]\n[objects.joint]\nconnected = \"crane\"\n";

fn prefab_path() -> VirtualPath {
    VirtualPath::parse("prefabs/crane.rveprefab").unwrap()
}

#[test]
fn prefab_expansion_overrides_and_spawn_remap_the_target() {
    let scene = format!(
        "[[assets]]\npath = \"/prefabs/crane.rveprefab\"\n{CAMERA}{}[[instances]]\nid = \"left\"\n\
         prefab = \"/prefabs/crane.rveprefab\"\n[[instances]]\nid = \"right\"\n\
         prefab = \"/prefabs/crane.rveprefab\"\n[[instances.overrides]]\ntarget = \"hook\"\n\
         [instances.overrides.joint]\nconnected = \"anvil\"\n",
        body("anvil", "dynamic", "")
    );
    let mut load = |_: &VirtualPath| SceneDocument::parse_prefab("crane.rveprefab", PREFAB);
    let expanded = expand(&parse(&scene).unwrap(), &mut load).unwrap().document;
    let connected = |id: &str| {
        let object = expanded
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        object.joint.as_ref().unwrap().connected.clone().unwrap()
    };
    assert_eq!(connected("left.hook"), "left");
    assert_eq!(connected("right.hook"), "anvil");

    let mut read = |_: &VirtualPath| Ok(PREFAB.to_owned());
    let template = PrefabTemplate::load(&prefab_path(), &mut read).unwrap();
    let mut world = World::from_document(&expanded).unwrap();
    let reserved = vec![world.reserve_object(), world.reserve_object()];
    let options = SpawnOptions {
        id: Some("third".to_owned()),
        ..SpawnOptions::default()
    };
    world.spawn(reserved, &template, options).unwrap();
    let hook = world.object_by_id("third.hook").unwrap();
    assert_eq!(
        hook.joint.as_ref().unwrap().connected.as_deref(),
        Some("third")
    );
}

#[test]
fn prefab_joint_cannot_leave_the_prefab() {
    let outside = PREFAB.replace("connected = \"crane\"", "connected = \"anvil\"");
    let error = SceneDocument::parse_prefab("crane.rveprefab", &outside).unwrap_err();
    assert!(error.message.contains("за пределы префаба"), "{error}");
}

#[test]
fn override_requires_the_joint_component() {
    let scene = format!(
        "[[assets]]\npath = \"/prefabs/crane.rveprefab\"\n{CAMERA}[[instances]]\nid = \"left\"\n\
         prefab = \"/prefabs/crane.rveprefab\"\n[[instances.overrides]]\ntarget = \"crane\"\n\
         [instances.overrides.joint]\nkind = \"fixed\"\n",
    );
    let mut load = |_: &VirtualPath| SceneDocument::parse_prefab("crane.rveprefab", PREFAB);
    let error = expand(&parse(&scene).unwrap(), &mut load).unwrap_err();
    assert!(error.message.contains("нет joint"), "{error}");
}

#[test]
fn scene_replacement_rejects_a_persistent_joint_to_a_removed_object() {
    let next = world(CAMERA);
    let mut mixed = world(&format!(
        "{}{}{}[objects.joint]\nconnected = \"base\"\n",
        CAMERA
            .replace("camera", "old_camera")
            .replace("[objects.old_camera]", "[objects.camera]"),
        body("base", "static", ""),
        body("arm", "dynamic", "keep_on_load = true\n"),
    ));
    let error = mixed.replace_nonpersistent(next.clone()).unwrap_err();
    assert!(error.message.contains("base"), "{error}");
    assert!(
        mixed.handle("base").is_some(),
        "a rejection changes nothing"
    );
    assert!(next.clone().append_persistent_from(&mixed).is_err());

    let mut kept = world(&format!(
        "{}{}{}[objects.joint]\nconnected = \"base\"\n",
        CAMERA
            .replace("camera", "old_camera")
            .replace("[objects.old_camera]", "[objects.camera]"),
        body("base", "static", "keep_on_load = true\n"),
        body("arm", "dynamic", "keep_on_load = true\n"),
    ));
    kept.replace_nonpersistent(next).unwrap();
    let arm = kept.handle("arm").unwrap();
    assert_eq!(kept.joint(arm).unwrap().connected.as_deref(), Some("base"));
}

#[test]
fn a_character_cannot_become_a_participant_on_either_side() {
    let mut world = world(&format!(
        "{CAMERA}{}[[objects]]\nid = \"hero\"\n[objects.character_controller]\n",
        body("arm", "dynamic", "")
    ));
    let (arm, hero) = (world.handle("arm").unwrap(), world.handle("hero").unwrap());
    let joint = |connected: Option<&str>| JointComponent {
        connected: connected.map(str::to_owned),
        ..JointComponent::default()
    };
    for (owner, connected) in [(arm, Some("hero")), (hero, Some("arm")), (hero, None)] {
        let error = world.set_joint(owner, Some(joint(connected))).unwrap_err();
        assert!(error.message.contains("character_controller"), "{error}");
        assert!(world.joint(owner).is_none());
        // Вид тела из той же пачки правок не делает персонажа участником.
        let error = world
            .check_joints(
                &HashMap::from([(owner, Some(joint(connected)))]),
                &HashMap::from([(hero, RigidBodyKind::Dynamic)]),
            )
            .unwrap_err();
        assert!(error.message.contains("character_controller"), "{error}");
    }
}
