//! Проекционная декаль и её экземпляр в кадре.

use crate::document::{require_asset_path, require_extension, virtual_path_serde};
use crate::{ObjectHandle, SceneError};
use engine_core::position::WorldPoint;
use engine_files::VirtualPath;
use glam::Mat4;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecalComponent {
    /// Полный размер локального бокса с центром в объекте, проекция вдоль −Z.
    pub size: [f32; 3],
    #[serde(with = "virtual_path_serde")]
    pub material: VirtualPath,
    #[serde(default)]
    pub order: i32,
    /// Биты слоёв приёмников.
    #[serde(default = "all_layers")]
    pub layer_mask: u32,
}

fn all_layers() -> u32 {
    u32::MAX
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecalInstance {
    pub object: ObjectHandle,
    /// Мировая матрица объекта без дополнительного масштаба size.
    pub model: Mat4,
    /// Точное мировое размещение.
    pub position: WorldPoint,
    pub decal: DecalComponent,
    pub is_static: bool,
}

pub(crate) fn validate_decal(
    source: &str,
    id: &str,
    assets: &HashSet<VirtualPath>,
    decal: &DecalComponent,
) -> Result<(), SceneError> {
    if !decal.size.iter().all(|v| v.is_finite() && *v > 0.0) {
        return Err(SceneError::new(
            source,
            Some(id),
            "decal.size должен содержать три конечных положительных размера",
        ));
    }
    require_asset_path(source, id, assets, &decal.material, "decal.material")?;
    require_extension(source, id, &decal.material, "rvemat", "decal.material")
}

#[cfg(test)]
mod tests {
    use crate::{SceneDocument, World};

    const SCENE: &str = r#"
[[assets]]
path = "/stamp.rvemat"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "stamp"
static = true
[objects.reflection_probe]
shape = "box"
size = [3, 3, 3]
[objects.decal]
size = [1, 2, 3]
material = "/stamp.rvemat"
"#;

    #[test]
    fn defaults_round_trip_and_probe_coexists() {
        let doc = SceneDocument::parse("scene", SCENE).unwrap();
        let saved = doc.to_toml().unwrap();
        let reopened = SceneDocument::parse("scene", &saved).unwrap();
        let mut world = World::from_document(&reopened).unwrap();
        let frame = world.build_frame().0;
        assert_eq!(frame.reflection_probes.len(), 1);
        assert_eq!(frame.decals.len(), 1);
        let instance = &frame.decals[0];
        assert!(instance.is_static);
        assert_eq!(instance.decal.order, 0);
        assert_eq!(instance.decal.layer_mask, u32::MAX);
        assert_eq!(world.decal(instance.object), doc.objects[1].decal.as_ref());
        let old =
            SceneDocument::parse("old", SCENE.split("[objects.decal]").next().unwrap()).unwrap();
        assert!(!old.to_toml().unwrap().contains("decal"));
        world
            .replace_nonpersistent(World::from_document(&old).unwrap())
            .unwrap();
        assert!(world.build_frame().0.decals.is_empty());
    }

    #[test]
    fn invalid_box_and_material_identify_the_projector() {
        for input in [
            SCENE.replace("[1, 2, 3]", "[0, 2, 3]"),
            SCENE.replace("[1, 2, 3]", "[1, -1, 3]"),
            SCENE.replace("[1, 2, 3]", "[1, 2, inf]"),
            SCENE.replace("[1, 2, 3]", "[nan, 2, 3]"),
            SCENE.replace("stamp.rvemat", "stamp.png"),
            SCENE.replace("material = \"/stamp", "material = \"/missing"),
        ] {
            let error = SceneDocument::parse("scene", &input).unwrap_err();
            assert_eq!(error.object_id.as_deref(), Some("stamp"), "{error}");
        }
        assert!(SceneDocument::parse("scene", &format!("{SCENE}typo = 1")).is_err());
    }
}
