use crate::{SceneDocument, World, prefab::expand};

const PLAYER: &str = r#"
[[assets]]
path = "/skin.fbx"
auto_character = true
[[objects]]
id = "root"
[objects.character_controller]
[objects.player_controller]
camera = "eyes"
mode = "third_person"
[objects.player_controller.profile]
model = "skin"
feet = ["ankle_l", "ankle_r"]
[[objects]]
id = "eyes"
parent = "root"
[objects.camera]
[[objects]]
id = "skin"
parent = "root"
[objects.mesh_renderer]
model = "/skin.fbx"
[[objects.animator.matching]]
name = "locomotion"
clips = [{clip="idle"}]
"#;

#[test]
fn player_round_trip_and_prefab_remap() {
    let prefab = SceneDocument::parse_prefab("actor", PLAYER).unwrap();
    let saved = prefab.to_toml().unwrap();
    let loaded = SceneDocument::parse_prefab("actor", &saved).unwrap();
    assert_eq!(prefab.objects, loaded.objects);
    let scene = SceneDocument::parse(
        "level",
        r#"
[[assets]]
path = "/actor.rveprefab"
[[instances]]
id = "pilot"
prefab = "/actor.rveprefab"
"#,
    )
    .unwrap();
    let expanded = expand(&scene, &mut |_| Ok(loaded.clone())).unwrap();
    let mut world = World::from_document(&expanded.document).unwrap();
    let player = world
        .object_by_id("pilot")
        .unwrap()
        .player_controller
        .as_ref()
        .unwrap();
    assert_eq!(player.camera, "pilot.eyes");
    assert_eq!(player.profile.model.as_deref(), Some("pilot.skin"));
    assert_eq!(player.profile.feet, ["ankle_l", "ankle_r"]);
    assert_eq!(player.profile.rig_height, 1.713);
    assert_eq!(player.profile.brace, "brace");
    assert_eq!(player.mode, super::PlayerCameraMode::ThirdPerson);
    let root = world.object_by_id("pilot").unwrap().handle;
    assert_eq!(
        world.has_component(root, &crate::ComponentKind::PlayerController),
        Some(true)
    );
    assert_eq!(
        world.has_component(root, &crate::ComponentKind::NpcController),
        Some(false)
    );
    world
        .set_player_camera_mode(root, super::PlayerCameraMode::FirstPerson)
        .unwrap();
    assert_eq!(
        world
            .object(root)
            .unwrap()
            .player_controller
            .as_ref()
            .unwrap()
            .mode,
        super::PlayerCameraMode::FirstPerson
    );
    assert_eq!(
        expanded.document.objects[0]
            .player_controller
            .as_ref()
            .unwrap()
            .mode,
        super::PlayerCameraMode::ThirdPerson
    );
    assert!(
        world
            .set_player_camera_mode(
                world.object_by_id("pilot.eyes").unwrap().handle,
                super::PlayerCameraMode::FirstPerson
            )
            .is_err()
    );
}

#[test]
fn replacement_rig_and_optional_brace_survive_round_trip() {
    for brace in ["", "wall_touch"] {
        let text = format!(
            "[[objects]]\nid='npc'\n[objects.character_controller]\n[objects.npc_controller.profile]\nrig_height=1.24\nbrace='{brace}'"
        );
        let doc = SceneDocument::parse_prefab("actor", &text).unwrap();
        let saved = doc.to_toml().unwrap();
        let loaded = SceneDocument::parse_prefab("actor", &saved).unwrap();
        let profile = &loaded.objects[0].npc_controller.as_ref().unwrap().profile;
        assert_eq!(profile.rig_height, 1.24);
        assert_eq!(profile.brace, brace);
    }
    for invalid in [
        "rig_height=0",
        "rig_height=-1",
        "rig_height=nan",
        "rig_height=inf",
        "brace='   '",
        "brace='locomotion'",
    ] {
        let text = PLAYER.replace("model = \"skin\"", &format!("model = \"skin\"\n{invalid}"));
        assert!(SceneDocument::parse("level", &text).is_err(), "{invalid}");
    }
}

#[test]
fn auto_character_rejects_non_models_before_and_after_expansion() {
    for path in ["/logic.lua", "/skin.png", "/actor.rveprefab", "/unknown"] {
        let text = format!("[[assets]]\npath = '{path}'\nauto_character = true\n{PLAYER}");
        let error = SceneDocument::parse_prefab("actor", &text).unwrap_err();
        assert!(error.message.contains("auto_character") && error.message.contains(path));

        let scene = SceneDocument::parse("level", &text.replacen("true", "false", 1)).unwrap();
        let mut expanded = expand(&scene, &mut |_| unreachable!()).unwrap().document;
        expanded.assets[0].auto_character = true;
        let error = expanded.validate().unwrap_err();
        assert!(error.message.contains("auto_character") && error.message.contains(path));
    }
}

#[test]
fn explicit_asset_registration_wins_even_with_own_archive() {
    for (own, nested, expected) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        let mut prefab = SceneDocument::parse_prefab("actor", PLAYER).unwrap();
        prefab.assets[0].auto_character = nested;
        let scene = SceneDocument::parse(
            "level",
            &format!(
                r#"
[[assets]]
path = "/skin.fbx"
archive = "level"
auto_character = {own}
[[assets]]
path = "/actor.rveprefab"
[[instances]]
id = "pilot"
prefab = "/actor.rveprefab"
"#
            ),
        )
        .unwrap();
        let expanded = expand(&scene, &mut |_| Ok(prefab.clone())).unwrap();
        assert_eq!(expanded.document.assets[0].auto_character, expected);
    }
}

#[test]
fn roles_require_capsule_distinct_camera_and_valid_motion() {
    for (from, to) in [
        ("[objects.character_controller]", ""),
        (
            "[objects.character_controller]",
            "[objects.character_controller]\n[objects.npc_controller]",
        ),
        ("camera = \"eyes\"", "camera = \"missing\""),
        ("model = \"skin\"", "model = \"eyes\""),
        ("parent = \"root\"", ""),
        ("name = \"locomotion\"", "name = \"other\""),
        (
            "[objects.player_controller]",
            "[objects.player_controller]\narrival_radius = 1.0",
        ),
        (
            "[objects.player_controller]",
            "[objects.player_controller]\ncamera_radius = nan",
        ),
        (
            "[objects.player_controller.profile]",
            "[objects.player_controller.locomotion]\ncrouch_height_ratio = 1.1\n[objects.player_controller.profile]",
        ),
        (
            "[objects.player_controller.profile]",
            "[objects.player_controller.profile]\nyaw_offset_deg = inf",
        ),
    ] {
        assert!(
            SceneDocument::parse("level", &PLAYER.replace(from, to)).is_err(),
            "{to}"
        );
    }
}

#[test]
fn sensors_are_independent_and_values_are_checked() {
    let scene = "[[objects]]\nid='observer'\n[objects.camera]\n[objects.vision]\nangle_deg=75\n[objects.hearing]\nthreshold=0.2\n";
    let doc = SceneDocument::parse("level", scene).unwrap();
    let world = World::from_document(&doc).unwrap();
    let observer = world.object_by_id("observer").unwrap();
    assert_eq!(
        world.has_component(observer.handle, &crate::ComponentKind::Vision),
        Some(true)
    );
    assert_eq!(
        world.has_component(observer.handle, &crate::ComponentKind::Hearing),
        Some(true)
    );
    assert_eq!(observer.vision.unwrap().angle_deg, 75.0);
    assert_eq!(observer.hearing.unwrap().threshold, 0.2);
    for invalid in [
        "angle_deg=361",
        "range=nan",
        "interval=0",
        "shadow_multiplier=-0.5",
    ] {
        assert!(SceneDocument::parse("level", &scene.replace("angle_deg=75", invalid)).is_err());
    }
    for invalid in ["threshold=-1", "occluded_multiplier=inf", "interval=0"] {
        assert!(SceneDocument::parse("level", &scene.replace("threshold=0.2", invalid)).is_err());
    }
    for invalid in [
        "arrival_radius=0",
        "repath_interval=nan",
        "[objects.npc_controller.locomotion]\ngravity=-1",
    ] {
        let input = format!(
            "{scene}[[objects]]\nid='npc'\n[objects.character_controller]\n[objects.npc_controller]\n{invalid}"
        );
        assert!(SceneDocument::parse("level", &input).is_err());
    }
}
