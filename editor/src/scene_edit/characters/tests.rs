use super::*;
use engine_scene::World;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-character-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Assets")).unwrap();
        fs::write(
            root.join("project.rveproject"),
            "id='game'\nname='Game'\nversion='1'\n[[scenes]]\npath='/main.rvescene'\n",
        )
        .unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn player<'a>(scene: &'a EditorScene, id: &str) -> &'a PlayerControllerComponent {
    scene
        .object(id)
        .unwrap()
        .player_controller
        .as_deref()
        .unwrap()
}

fn active(scene: &EditorScene) -> &str {
    &scene
        .view()
        .objects
        .iter()
        .find(|o| o.camera.as_ref().is_some_and(|c| c.active))
        .unwrap()
        .id
}

#[test]
fn characters_share_files_and_creation_is_one_validated_edit() {
    let temp = Temp::new();
    let mut project = OpenProject::open(&temp.0).unwrap();
    let mut scene = EditorScene::new_untitled().unwrap();
    let before = scene.document().to_toml().unwrap();
    let first = scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    assert_eq!(active(&scene), player(&scene, &first).camera);
    assert!(scene.undo());
    assert!(!scene.can_undo());
    assert_eq!(scene.document().to_toml().unwrap(), before);
    assert!(scene.redo());
    assert_eq!(active(&scene), player(&scene, &first).camera);
    let config = ProjectSettings::load(project.root.join("project.rveproject")).unwrap();
    assert_eq!(config, project.settings);
    assert!(config.input.contexts["game"].contains_key("PlayerMove"));
    let model = project.assets_dir.root().join(path(MODEL).as_str());
    fs::write(&model, "edited").unwrap();
    let second = scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    let npc = scene
        .create_character(&mut project, CharacterRole::Npc)
        .unwrap();
    let object = scene.object(&npc).unwrap();
    assert_eq!(
        scene.object(&first).unwrap().transform.position,
        [0., 0.86, 0.]
    );
    assert_eq!(
        scene.object(&second).unwrap().transform.position,
        [1.5, 0.86, 0.]
    );
    assert_eq!(object.transform.position, [3., 0.86, 0.]);
    assert_eq!(object.vision.unwrap().eye_offset, [0., 0.6, 0.]);
    assert!(object.hearing.is_some() && object.player_controller.is_none());
    assert_eq!(fs::read_to_string(model).unwrap(), "edited");
    assert_eq!(scene.document().assets.len(), 30);
    assert!(scene.document().assets.iter().all(|a| a.auto_character));
    assert_eq!(active(&scene), player(&scene, &first).camera);
    scene.delete_object(&first).unwrap();
    assert_eq!(active(&scene), player(&scene, &second).camera);
    scene.delete_object("camera").unwrap();
    let error = scene.delete_object(&second).unwrap_err();
    assert!(error.contains("камер"), "{error}");
    scene.document().validate().unwrap();
    assert_eq!(active(&scene), player(&scene, &second).camera);
    let saved = scene.document().to_toml().unwrap();
    SceneDocument::parse("saved", &saved).unwrap();
}

#[test]
fn manual_assets_and_project_edits_survive_installation_and_failure() {
    let temp = Temp::new();
    let mut project = OpenProject::open(&temp.0).unwrap();
    let mut scene = EditorScene::new_untitled().unwrap();
    ensure_asset(&mut scene.document, &path(MODEL));
    let config = project.root.join("project.rveproject");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(&config, original.replace("Game", "Changed")).unwrap();
    assert!(
        scene
            .create_character(&mut project, CharacterRole::Player)
            .is_err()
    );
    assert!(fs::read_to_string(&config).unwrap().contains("Changed"));
    fs::write(&config, &original).unwrap();
    let blocked = project.root.join("project.rveproject.tmp");
    fs::write(&blocked, "existing").unwrap();
    assert!(
        scene
            .create_character(&mut project, CharacterRole::Player)
            .is_err()
    );
    assert!(!scene.can_undo());
    assert!(!project.assets_dir.root().join("Characters").exists());
    assert_eq!(fs::read_to_string(blocked).unwrap(), "existing");
    scene
        .create_character(&mut project, CharacterRole::Npc)
        .unwrap();
    assert_eq!(fs::read_to_string(config).unwrap(), original);
    assert_eq!(scene.document().assets.len(), 30);
    assert!(!scene.document().assets[0].auto_character);
}

#[test]
fn player_references_follow_duplicates_prefab_overrides_and_unpack() {
    let temp = Temp::new();
    let mut project = OpenProject::open(&temp.0).unwrap();
    let mut scene = EditorScene::new_untitled().unwrap();
    let id = scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    let copy = scene.duplicate_object(&id).unwrap();
    assert_ne!(player(&scene, &copy).camera, player(&scene, &id).camera);
    scene
        .change_id(&player(&scene, &copy).camera.clone(), "new_camera")
        .unwrap();
    assert_eq!(player(&scene, &copy).camera, "new_camera");
    let prefab = scene
        .prefab_from_subtree(&copy, "player.rveprefab")
        .unwrap();
    assert_eq!(
        prefab.assets.iter().filter(|a| a.auto_character).count(),
        30
    );
    scene
        .set_prefab_loader(Rc::new(move |_| Ok(prefab.clone())))
        .unwrap();
    scene
        .replace_with_instance(&copy, &VirtualPath::parse("player.rveprefab").unwrap())
        .unwrap();
    scene
        .edit_object(&copy, None, |object| {
            let player = object.player_controller.as_mut().unwrap();
            player.sensitivity = 0.5;
            player.profile.rig_height = 1.85;
            player.profile.brace.clear();
            Ok(())
        })
        .unwrap();
    assert!(scene.is_overridden(&copy, &OverrideField::PlayerController));
    let (_, applied) = scene.prefab_with_override(&copy).unwrap();
    applied.validate().unwrap();
    let duplicate = scene.duplicate_object(&copy).unwrap();
    assert_eq!(
        player(&scene, &duplicate).camera,
        format!("{duplicate}.new_camera")
    );
    scene.unpack(&duplicate).unwrap();
    assert_eq!(player(&scene, &duplicate).sensitivity, 0.5);
    assert_eq!(player(&scene, &duplicate).profile.rig_height, 1.85);
    assert!(player(&scene, &duplicate).profile.brace.is_empty());
    assert_eq!(
        scene
            .object(&player(&scene, &duplicate).camera)
            .unwrap()
            .parent
            .as_deref(),
        Some(duplicate.as_str())
    );
    scene.view().validate().unwrap();
}

#[test]
fn player_prefab_keeps_its_camera_and_visibility_when_more_cameras_are_added() {
    let temp = Temp::new();
    let mut project = OpenProject::open(&temp.0).unwrap();
    let mut scene = EditorScene::new_untitled().unwrap();
    let id = scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    scene.set_wind(Some(Default::default()), None).unwrap();
    let mut prefab = scene.prefab_from_subtree(&id, "player.rveprefab").unwrap();
    assert!(prefab.wind.is_none());
    let visible = prefab.clone();
    scene
        .set_prefab_loader(Rc::new(move |_| Ok(visible.clone())))
        .unwrap();
    scene
        .replace_with_instance(&id, &VirtualPath::parse("player.rveprefab").unwrap())
        .unwrap();
    let camera = player(&scene, &id).camera.clone();
    let placed = scene
        .create_object(
            &NewObject::Prefab(
                VirtualPath::parse("player.rveprefab").unwrap(),
                [4., 0.86, 0.].into(),
            ),
            None,
        )
        .unwrap();
    assert_eq!(active(&scene), camera);
    assert_eq!(
        scene.object(&placed).unwrap().transform.position,
        [4., 0.86, 0.]
    );
    let other = scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    assert_eq!(active(&scene), camera);
    let copy = scene.duplicate_object(&id).unwrap();
    assert_ne!(player(&scene, &copy).camera, camera);
    scene
        .edit_object(&copy, None, |object| {
            object.player_controller.as_mut().unwrap().sensitivity = 0.35;
            Ok(())
        })
        .unwrap();
    assert_eq!(player(&scene, &copy).sensitivity, 0.35);
    assert_eq!(active(&scene), camera);
    prefab
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .unwrap()
        .active = false;
    scene
        .set_prefab_loader(Rc::new(move |_| Ok(prefab.clone())))
        .unwrap();
    scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    scene.duplicate_object(&other).unwrap();
    scene
        .insert_copies(scene.subtrees(std::slice::from_ref(&other)).unwrap())
        .unwrap();
    scene.create_object(&NewObject::Camera, None).unwrap();
    assert!(scene.inactive_in_hierarchy().contains(&camera));
    assert_eq!(active(&scene), camera);
    scene.delete_object(&id).unwrap();
    assert_eq!(active(&scene), player(&scene, &other).camera);
    scene.view().validate().unwrap();
}

#[test]
fn bundled_mika_imports_and_matches_external_clips() {
    let temp = Temp::new();
    let mut project = OpenProject::open(&temp.0).unwrap();
    let mut scene = EditorScene::new_untitled().unwrap();
    let id = scene
        .create_character(&mut project, CharacterRole::Player)
        .unwrap();
    let model_id = player(&scene, &id).profile.model.as_ref().unwrap();
    let avatar = scene.object(model_id).unwrap();
    let animator = avatar.animator.as_ref().unwrap();
    assert_eq!(animator.clips.len(), 29);
    assert_eq!(animator.matching[0].clips.len(), 28);
    let world = World::from_document(scene.view()).unwrap();
    let handle = world.handle(model_id).unwrap();
    let mut bridge = engine_animation::AnimationBridge::build(
        &world,
        |path| {
            let model = project.assets.load_model(path.as_str()).unwrap();
            assert!(!model.textures.is_empty());
            let skeleton = model.skeleton.as_ref().unwrap();
            for name in ["Pelvis", "Head", "Foot.L", "Foot.R"] {
                assert!(
                    skeleton.nodes.iter().any(|node| node.name == name),
                    "{name}"
                );
            }
            assert!(
                !model.meshes.is_empty() && model.meshes.iter().all(|mesh| mesh.skin.is_some())
            );
            assert!(
                model
                    .textures
                    .iter()
                    .all(|t| t.width > 0 && t.height > 0 && !t.rgba.is_empty())
            );
            assert!(
                project
                    .assets
                    .model_dependencies(path.as_str())
                    .unwrap()
                    .is_empty()
            );
            Ok(model.into())
        },
        |path| {
            let clips = project.assets.load_animations(path.as_str()).unwrap();
            assert!(
                !clips.is_empty()
                    && clips
                        .iter()
                        .all(|clip| !clip.tracks.is_empty() && clip.duration > 0.)
            );
            Ok(clips.into())
        },
    );
    assert_eq!(bridge.take_warnings(), Vec::<String>::new());
    let actor = bridge.animator_mut(handle).unwrap();
    assert!(actor.motion_names().any(|name| name == "brace"));
    actor.set_goal([0., 0., 2.325], "stand").unwrap();
    for _ in 0..12 {
        bridge.advance(1. / 60.);
    }
    let matches = bridge.matches();
    assert_eq!(matches[0].1.clip, "walk_f");
    assert!(!bridge.palette(handle).unwrap().is_empty());
}
