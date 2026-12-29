//! Видимость частей скелетной модели в игровой камере от первого лица.

use engine_assets::{Model, ModelSkeleton, ModelSkin};
use engine_scene::{ObjectHandle, PlayerCameraMode, World};
use std::collections::HashMap;
use std::sync::Arc;

/// Модель и кость головы только того игрока, чья дочерняя камера сейчас активна.
pub fn first_person_head(world: &World) -> Option<(ObjectHandle, &str)> {
    let camera = world.object(world.active_camera())?;
    let root = camera.parent?;
    let player = world.object(root)?.player_controller.as_deref()?;
    if player.mode != PlayerCameraMode::FirstPerson || player.camera != camera.id {
        return None;
    }
    let model = world.object_by_id(player.profile.model.as_deref()?)?;
    (model.parent == Some(root)).then_some((model.handle, &player.profile.head))
}

/// Индексы частей, все ненулевые веса которых принадлежат поддереву одной кости.
/// Маски общие для экземпляров, выбор кости профилем не требует аллокаций в кадре.
#[derive(Clone, Debug, Default)]
pub struct ModelParts {
    pub skinned: Vec<bool>,
    by_bone: HashMap<String, Arc<[usize]>>,
}

impl ModelParts {
    pub fn new(model: &Model) -> Self {
        let Some(skeleton) = &model.skeleton else {
            return Self::default();
        };
        Self::from_skins(skeleton, model.meshes.iter().map(|mesh| mesh.skin.as_ref()))
    }

    fn from_skins<'a>(
        skeleton: &ModelSkeleton,
        skins: impl Iterator<Item = Option<&'a ModelSkin>>,
    ) -> Self {
        let mut indices = HashMap::<String, Vec<usize>>::new();
        let mut skinned = Vec::new();
        for (part, skin) in skins.enumerate() {
            skinned.push(skin.is_some());
            let Some(skin) = skin else { continue };
            let mut index = Self::common_ancestor(skeleton, skin);
            while let Some(i) = index {
                let node = &skeleton.nodes[i];
                indices.entry(node.name.clone()).or_default().push(part);
                index = node.parent;
            }
        }
        Self {
            skinned,
            by_bone: indices
                .into_iter()
                .map(|(name, parts)| (name, parts.into()))
                .collect(),
        }
    }

    /// Единственный проход по весам при загрузке модели. Узел родителя всегда
    /// предшествует ребёнку, поэтому больший индекс можно поднимать до совпадения.
    fn common_ancestor(skeleton: &ModelSkeleton, skin: &ModelSkin) -> Option<usize> {
        let mut common = None;
        for (joints, weights) in skin.joints.iter().zip(&skin.weights) {
            for (&joint, &weight) in joints.iter().zip(weights) {
                if weight == 0.0 {
                    continue;
                }
                let joint = skeleton.joints.get(joint as usize)?;
                let mut a = joint.node;
                let mut b = common.unwrap_or(a);
                while a != b {
                    let higher = if a > b { &mut a } else { &mut b };
                    *higher = skeleton.nodes[*higher].parent?;
                }
                common = Some(a);
            }
        }
        common
    }

    /// Смешанные части головы и тела остаются видимыми целиком.
    pub fn shadow_only(
        &self,
        object: ObjectHandle,
        head: Option<(ObjectHandle, &str)>,
    ) -> Option<Arc<[usize]>> {
        let (model, name) = head?;
        if model != object {
            return None;
        }
        self.by_bone.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::{ModelJoint, ModelNode, ModelTransform};
    use engine_scene::SceneDocument;

    #[test]
    fn only_the_active_first_person_view_hides_head_and_hair_but_not_mixed_parts() {
        let scene = r#"
[[assets]]
path = "/actor.fbx"
[[objects]]
id = "player"
[objects.character_controller]
[objects.player_controller]
camera = "eyes"
[objects.player_controller.profile]
model = "body"
head = "skull"
[[objects]]
id = "eyes"
parent = "player"
[objects.camera]
active = true
[[objects]]
id = "other"
parent = "player"
[objects.camera]
active = false
[[objects]]
id = "body"
parent = "player"
[objects.mesh_renderer]
model = "/actor.fbx"
[[objects.animator.matching]]
name = "locomotion"
clips = [{clip="idle"}]
[[objects]]
id = "npc"
"#;
        let mut world = World::from_document(&SceneDocument::parse("fps", scene).unwrap()).unwrap();
        let player = world.handle("player").unwrap();
        let body = world.handle("body").unwrap();
        let head = first_person_head(&world);
        assert_eq!(head, Some((body, "skull")));
        let skeleton = ModelSkeleton {
            nodes: [
                ("neck", None),
                ("skull", Some(0)),
                ("hair", Some(1)),
                ("jaw", Some(1)),
            ]
            .map(|(name, parent)| ModelNode {
                name: name.into(),
                parent,
                inherit_mode: Default::default(),
                inherit_scale_node: None,
                rest: ModelTransform {
                    translation: [0.; 3],
                    rotation: [0., 0., 0., 1.],
                    scale: [1.; 3],
                },
            })
            .into(),
            joints: [2, 3, 1, 0]
                .map(|node| ModelJoint {
                    node,
                    inverse_bind: [[0.; 4]; 4],
                })
                .into(),
        };
        let part = |joint, weight| ModelSkin {
            joints: vec![[0, 3, 3, 3], [1, joint, 3, 3]],
            weights: vec![[1., 0., 0., 0.], [1. - weight, weight, 0., 0.]],
        };
        let skins = [
            Some(part(3, 0.)),
            None,
            Some(part(2, 0.2)),
            Some(part(3, 0.01)),
        ];
        let parts = ModelParts::from_skins(&skeleton, skins.iter().map(Option::as_ref));
        assert_eq!(&*parts.shadow_only(body, head).unwrap(), &[0, 2]);
        assert!(
            parts
                .shadow_only(world.handle("npc").unwrap(), head)
                .is_none()
        );
        assert!(parts.shadow_only(body, None).is_none());
        world
            .set_player_camera_mode(player, PlayerCameraMode::ThirdPerson)
            .unwrap();
        assert!(first_person_head(&world).is_none());
        world
            .set_player_camera_mode(player, PlayerCameraMode::FirstPerson)
            .unwrap();
        world
            .set_active_camera(world.handle("other").unwrap())
            .unwrap();
        assert!(first_person_head(&world).is_none());
    }
}
