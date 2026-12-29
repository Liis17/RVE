//! Готовый персонаж добавляется одной правкой. Общие ресурсы и настройки ввода
//! остаются в проекте при Undo, чтобы ими могли пользоваться другие сцены.
use super::*;
use crate::project::OpenProject;
use engine_project::ProjectSettings;
use engine_scene::{
    CharacterProfile, MatchingClip, MotionMatching, NpcControllerComponent,
    PlayerControllerComponent, VisionComponent,
};
use std::io::{ErrorKind, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharacterRole {
    Player,
    Npc,
}

impl CharacterRole {
    pub const ALL: [Self; 2] = [Self::Player, Self::Npc];

    pub fn name(self) -> &'static str {
        match self {
            Self::Player => "Player Controller",
            Self::Npc => "NPC Controller",
        }
    }
}

#[cfg(test)]
mod tests;

const FOLDER: &str = "Characters/Mika";
const MODEL: &str = "Mika.fbx";
const MIKA: &[u8] = include_bytes!("../../resources/characters/mika/Mika.fbx");

macro_rules! clip {
    ($name:literal, $tag:literal, $x:expr, $y:expr, $z:expr) => {
        (
            $name,
            $tag,
            [$x, $y, $z],
            include_bytes!(concat!(
                "../../resources/characters/mika/motions/",
                $name,
                ".fbx"
            )),
        )
    };
}

// Скорости в локальных осях FBX (+Z вперёд). Brace запускается отдельно от locomotion.
const CLIPS: &[(&str, &str, [f32; 3], &[u8])] = &[
    clip!("idle", "stand", 0., 0., 0.),
    clip!("low", "crouch", 0., 0., 0.),
    clip!("launch", "air", 0., 3., 0.),
    clip!("fall", "air", 0., -4., 0.),
    clip!("brace", "", 0., 0., 0.),
    clip!("walk_f", "stand", 0., 0., 2.325),
    clip!("walk_fr", "stand", -1.411, 0., 1.411),
    clip!("walk_r", "stand", -1.53, 0., 0.),
    clip!("walk_br", "stand", -1.411, 0., -1.411),
    clip!("walk_b", "stand", 0., 0., -2.325),
    clip!("walk_bl", "stand", 1.411, 0., -1.411),
    clip!("walk_l", "stand", 1.53, 0., 0.),
    clip!("walk_fl", "stand", 1.411, 0., 1.411),
    clip!("run_f", "stand", 0., 0., 4.83),
    clip!("run_fr", "stand", -2.792, 0., 2.792),
    clip!("run_r", "stand", -2.856, 0., 0.),
    clip!("run_br", "stand", -2.792, 0., -2.792),
    clip!("run_b", "stand", 0., 0., -4.83),
    clip!("run_bl", "stand", 2.792, 0., -2.792),
    clip!("run_l", "stand", 2.856, 0., 0.),
    clip!("run_fl", "stand", 2.792, 0., 2.792),
    clip!("crouch_f", "crouch", 0., 0., 0.83),
    clip!("crouch_fr", "crouch", -0.566, 0., 0.566),
    clip!("crouch_r", "crouch", -0.65, 0., 0.),
    clip!("crouch_br", "crouch", -0.566, 0., -0.566),
    clip!("crouch_b", "crouch", 0., 0., -0.83),
    clip!("crouch_bl", "crouch", 0.566, 0., -0.566),
    clip!("crouch_l", "crouch", 0.65, 0., 0.),
    clip!("crouch_fl", "crouch", 0.566, 0., 0.566),
];

fn path(relative: &str) -> VirtualPath {
    VirtualPath::parse(&format!("{FOLDER}/{relative}")).expect("built-in Mika asset path")
}

fn animator(profile: &CharacterProfile) -> AnimatorComponent {
    let mut matching = MotionMatching::new(profile.motion.clone());
    matching.bones = vec![
        profile.feet[0].clone(),
        profile.feet[1].clone(),
        profile.pelvis.clone(),
    ];
    matching.blend_time = 0.12;
    matching.velocity_weight = 0.5;
    matching.trajectory_weight = 6.0;
    let mut clips = Vec::new();
    for &(name, tag, velocity, _) in CLIPS {
        clips.push(path(&format!("motions/{name}.fbx")));
        if !tag.is_empty() {
            matching.clips.push(MatchingClip {
                clip: name.into(),
                tag: tag.into(),
                velocity,
                looping: true,
            });
        }
    }
    AnimatorComponent {
        clips,
        default_motion: Some(profile.motion.clone()),
        matching: vec![matching],
        ..Default::default()
    }
}

impl EditorScene {
    pub fn create_character(
        &mut self,
        project: &mut OpenProject,
        role: CharacterRole,
    ) -> Result<String, String> {
        if self.document.is_prefab() {
            return Err("Добавьте персонажа в корень сцены, затем создайте из него префаб".into());
        }
        self.commit_terrain_stroke();
        let mut next = self.document.clone();
        let base = match role {
            CharacterRole::Player => "player",
            CharacterRole::Npc => "npc",
        };
        let id = unique_id(&next, base, &HashSet::new());
        let model_id = unique_id(&next, &format!("{id}_model"), &HashSet::new());
        let profile = CharacterProfile {
            model: Some(model_id.clone()),
            ..Default::default()
        };
        let mut root = SceneObject {
            id: id.clone(),
            name: Some(role.name().into()),
            character_controller: Some(CharacterControllerComponent {
                radius: 0.43,
                height: 0.84,
                step_height: 0.24,
                snap_distance: 0.20,
                skin: 0.01,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut spawn = [0.0, 0.86, 0.0];
        // Две команды подряд не должны поместить игрока внутри соседней капсулы.
        while self.view().objects.iter().any(|object| {
            object.parent.is_none()
                && object.character_controller.is_some()
                && object.transform.position == spawn
        }) {
            spawn[0] += 1.5;
        }
        root.transform.position = spawn.into();
        let animator = animator(&profile);
        let assets = std::iter::once((path(MODEL), MIKA))
            .chain(
                animator
                    .clips
                    .iter()
                    .cloned()
                    .zip(CLIPS.iter().map(|clip| clip.3)),
            )
            .collect::<Vec<_>>();
        let mut model = SceneObject {
            id: model_id,
            name: Some("Mika".into()),
            parent: Some(id.clone()),
            mesh_renderer: Some(MeshRenderer {
                model: path(MODEL),
                texture: None,
                material: None,
                materials: Vec::new(),
            }),
            animator: Some(animator),
            ..Default::default()
        };
        model.transform.rotation[1] = profile.yaw_offset_deg;
        model.transform.position = [0.0, -spawn[1], 0.0].into();
        let mut camera = None;
        match role {
            CharacterRole::Player => {
                let first = !self
                    .view()
                    .objects
                    .iter()
                    .any(|object| object.player_controller.is_some());
                if let Some((id, origin, camera)) = self.camera_before_addition(first) {
                    write_camera(&mut next, id, origin, camera)?;
                }
                let player = PlayerControllerComponent {
                    camera: unique_id(&next, &format!("{id}_camera"), &HashSet::new()),
                    profile,
                    ..Default::default()
                };
                let mut position = player.first_person_offset;
                position[1] -= spawn[1];
                camera = Some(SceneObject {
                    id: player.camera.clone(),
                    parent: Some(id.clone()),
                    name: Some("Camera".into()),
                    camera: Some(CameraComponent {
                        active: first,
                        cursor: CameraCursor {
                            hide_on_start: true,
                            lock_on_start: true,
                        },
                        ..Default::default()
                    }),
                    transform: SceneTransform {
                        position: position.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                });
                root.player_controller = Some(Box::new(player));
            }
            CharacterRole::Npc => {
                root.npc_controller = Some(Box::new(NpcControllerComponent {
                    profile,
                    ..Default::default()
                }));
                root.vision = Some(VisionComponent {
                    eye_offset: [0., 0.60, 0.],
                    ..Default::default()
                });
                root.hearing = Some(Default::default());
            }
        }
        for (path, _) in &assets {
            if !next.assets.iter().any(|asset| &asset.path == path) {
                next.assets.push(SceneAsset {
                    path: path.clone(),
                    auto_character: true,
                    archive: None,
                    max_instances: None,
                });
            }
        }
        next.objects.extend([root, model]);
        next.objects.extend(camera);
        next.validate().map_err(|error| error.to_string())?;
        let expansion = expand_document(&next, self.path.as_ref(), &self.loader)?;
        install(project, role, &assets)?;
        self.accept_edit(next, expansion, None);
        self.selection = vec![id.clone()];
        Ok(id)
    }
}

// Создаём только недостающие файлы. До записи настроек все изменения обратимы.
fn install(
    project: &mut OpenProject,
    role: CharacterRole,
    assets: &[(VirtualPath, &[u8])],
) -> Result<(), String> {
    let mut settings = project.settings.clone();
    let config = project.root.join("project.rveproject");
    let previous = if role == CharacterRole::Player {
        settings.input.ensure_player_defaults()?;
        let text = fs::read_to_string(&config).map_err(|e| format!("{}: {e}", config.display()))?;
        if ProjectSettings::parse(&text)? != project.settings {
            return Err("project.rveproject изменён вне редактора. Откройте проект заново".into());
        }
        (settings != project.settings).then_some(text)
    } else {
        None
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let result = (|| {
        let root = project.assets_dir.root();
        for folder in ["Characters", FOLDER, "Characters/Mika/motions"] {
            let dir = root.join(folder);
            match fs::create_dir(&dir) {
                Ok(()) => dirs.push(dir),
                Err(e)
                    if e.kind() == ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&dir)
                            .is_ok_and(|m| m.is_dir() && !m.is_symlink()) => {}
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            }
        }
        for (path, bytes) in assets {
            let target = root.join(path.as_str());
            let mut file = match fs::File::create_new(&target) {
                Ok(file) => file,
                Err(e)
                    if e.kind() == ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&target).is_ok_and(|m| m.is_file()) =>
                {
                    continue;
                }
                Err(e) => return Err(format!("{}: {e}", target.display())),
            };
            files.push(target);
            file.write_all(bytes)
                .map_err(|e| format!("{}: {e}", path.as_str()))?;
        }
        if let Some(previous) = previous {
            let generated = settings.to_toml()?;
            let text = crate::toml_preserve::preserve_formatting(&previous, &generated, |text| {
                ProjectSettings::parse(text).is_ok_and(|parsed| parsed == settings)
            })
            .unwrap_or(generated);
            let temp = project.root.join("project.rveproject.tmp");
            let mut file =
                fs::File::create_new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
            files.push(temp.clone());
            file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
            drop(file);
            if !fs::read_to_string(&config).is_ok_and(|current| current == previous) {
                return Err("project.rveproject изменён во время добавления персонажа".into());
            }
            fs::rename(&temp, &config).map_err(|e| format!("{}: {e}", config.display()))?;
            project.settings = settings;
        }
        Ok(())
    })();
    if result.is_err() {
        for path in files {
            let _ = fs::remove_file(path);
        }
        for path in dirs.into_iter().rev() {
            let _ = fs::remove_dir(path);
        }
    }
    result
}
