//! Видимость частей скелетной модели в игровой камере от первого лица.

use engine_assets::{Model, ModelSkeleton, ModelSkin};
use engine_scene::{ObjectHandle, PlayerCameraMode, World, WorldObject};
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
    if model.parent != Some(root) || world.active_in_hierarchy(model.handle) != Some(true) {
        return None;
    }
    // The profile always names the pose source, even when its own mesh is hidden.
    Some((model.handle, &player.profile.head))
}

/// Индексы частей, все ненулевые веса которых принадлежат поддереву одной кости.
/// Маски общие для экземпляров, выбор кости профилем не требует аллокаций в кадре.
#[derive(Clone, Debug, Default)]
pub struct ModelParts {
    pub skinned: Vec<bool>,
    by_bone: HashMap<String, Arc<[usize]>>,
    // LODs and inherited meshes can omit ancestors. Keep distinct joints with nonzero weights.
    weighted_joints: Vec<(usize, Vec<usize>)>,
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
        let mut weighted_joints = Vec::new();
        let mut used = vec![false; skeleton.joints.len()];
        'parts: for (part, skin) in skins.enumerate() {
            skinned.push(skin.is_some());
            let Some(skin) = skin else { continue };
            used.fill(false);
            for (joints, weights) in skin.joints.iter().zip(&skin.weights) {
                for (&joint, &weight) in joints.iter().zip(weights) {
                    if weight != 0.0 {
                        let Some(slot) = used.get_mut(joint as usize) else {
                            continue 'parts;
                        };
                        *slot = true;
                    }
                }
            }
            let joints: Vec<_> = used
                .iter()
                .enumerate()
                .filter_map(|(i, &used)| used.then_some(i))
                .collect();
            if joints.is_empty() {
                continue;
            }
            let mut index = Self::common_ancestor(skeleton, &joints);
            weighted_joints.push((part, joints));
            while let Some(i) = index {
                let node = &skeleton.nodes[i];
                indices.entry(node.name.clone()).or_default().push(part);
                index = node.parent;
            }
        }
        Self {
            skinned,
            weighted_joints,
            by_bone: indices
                .into_iter()
                .map(|(name, parts)| (name, parts.into()))
                .collect(),
        }
    }

    /// Узел родителя всегда предшествует ребёнку, поэтому больший индекс можно
    /// поднимать до совпадения.
    fn common_ancestor(skeleton: &ModelSkeleton, joints: &[usize]) -> Option<usize> {
        let (&first, rest) = joints.split_first()?;
        let mut common = skeleton.joints[first].node;
        for &joint in rest {
            let mut node = skeleton.joints[joint].node;
            while common != node {
                let higher = if common > node {
                    &mut common
                } else {
                    &mut node
                };
                *higher = skeleton.nodes[*higher].parent?;
            }
        }
        Some(common)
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

    /// Append absolute draw indices for this visible mesh to the view's single shadow mask.
    pub fn append_shadow_only<F: Fn(usize) -> bool>(
        &self,
        object: &WorldObject,
        head: (ObjectHandle, &str),
        remapped_subtree: impl FnOnce() -> Option<F>,
        first: usize,
        draws: &mut Vec<usize>,
    ) {
        if object.handle != head.0
            && (object.parent != Some(head.0)
                || !object.animator.as_ref().is_some_and(|a| a.inherit_pose))
        {
            return;
        }
        if let Some(in_head) = remapped_subtree() {
            for (part, joints) in &self.weighted_joints {
                if joints.iter().copied().all(&in_head) {
                    draws.push(first + part);
                }
            }
        } else if let Some(parts) = self.by_bone.get(head.1) {
            draws.extend(parts.iter().map(|part| first + part));
        }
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
[[objects]]
id = "prop"
parent = "body"
[objects.mesh_renderer]
model = "/actor.fbx"
[[objects]]
id = "coat"
parent = "body"
[objects.mesh_renderer]
model = "/actor.fbx"
[objects.animator]
inherit_pose = true
[[objects]]
id = "shirt"
parent = "body"
[objects.mesh_renderer]
model = "/actor.fbx"
[objects.animator]
inherit_pose = true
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
        let coat = world.handle("coat").unwrap();
        let shirt = world.handle("shirt").unwrap();
        // The reduced mesh has hair and jaw as separate roots. Only the source has a skull.
        let mut reduced = skeleton.clone();
        reduced.nodes.remove(1);
        reduced.nodes[1].parent = None;
        reduced.nodes[2].parent = None;
        reduced.joints[0].node = 1;
        reduced.joints[1].node = 2;
        let reduced_parts = ModelParts::from_skins(&reduced, skins.iter().map(Option::as_ref));
        for object in [body, coat] {
            let mut draws = Vec::new();
            reduced_parts.append_shadow_only(
                world.object(object).unwrap(),
                head.unwrap(),
                || Some(|joint| joint != 3),
                4,
                &mut draws,
            );
            assert_eq!(draws, [4, 6]);
        }
        let mask = |world: &mut World, coat_parts: &ModelParts| {
            let mut draws = Vec::new();
            let frame = world.build_frame().0;
            if let Some(head) = first_person_head(world) {
                for (index, mesh) in frame.meshes.iter().enumerate() {
                    let model = if mesh.object == coat {
                        coat_parts
                    } else {
                        &parts
                    };
                    model.append_shadow_only(
                        world.object(mesh.object).unwrap(),
                        head,
                        || None::<fn(usize) -> bool>,
                        index * 4,
                        &mut draws,
                    );
                }
            }
            draws
        };
        // Body, unrelated prop, hair and clothing all occupy separate draw ranges.
        assert_eq!(mask(&mut world, &parts), [0, 2, 8, 10, 12, 14]);
        world.set_mesh_visible(body, false).unwrap();
        // A mesh without head parts preceding the replacement body must not hide it from the mask.
        assert_eq!(mask(&mut world, &ModelParts::default()), [8, 10]);
        assert_eq!(mask(&mut world, &parts), [4, 6, 8, 10]);
        world.set_mesh_visible(coat, false).unwrap();
        assert_eq!(mask(&mut world, &parts), [4, 6]);
        let frame = world.build_frame().0;
        let visible: Vec<_> = frame.meshes.iter().map(|mesh| mesh.object).collect();
        assert_eq!(visible, [world.handle("prop").unwrap(), shirt]);
        world.set_mesh_visible(shirt, false).unwrap();
        assert!(mask(&mut world, &parts).is_empty());
        world.set_mesh_visible(coat, true).unwrap();
        assert_eq!(mask(&mut world, &parts), [4, 6]);
        world.set_active(coat, false).unwrap();
        assert!(mask(&mut world, &parts).is_empty());
        world.set_active(coat, true).unwrap();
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
