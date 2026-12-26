//! Shared CPU preparation of vegetation resources for player and editor.
use engine_assets::{Model, ModelAlphaMode, TextureData};
use engine_files::VirtualPath;
use engine_scene::{MaterialAlphaMode, MaterialAsset};
use engine_terrain::{TerrainFoliageKind, TerrainFoliageType};
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub struct FoliageAssets {
    pub models: HashMap<String, Model>,
    pub textures: HashMap<String, TextureData>,
    pub material_assets: HashMap<String, Result<MaterialAsset, String>>,
    pub normal_scene_paths: BTreeSet<String>,
}

pub fn prepare_type(
    ty: &TerrainFoliageType,
    set: &mut FoliageAssets,
    read_text: &mut impl FnMut(&str) -> Result<String, String>,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
) -> Result<(), String> {
    prepare_type_with_maps(ty, set, read_text, load_model, load_texture, &mut |_, _| {
        Ok(false)
    })
}

/// A covered Lit slot does not require CPU pixels unless a billboard is baked.
pub fn prepare_type_with_maps(
    ty: &TerrainFoliageType,
    set: &mut FoliageAssets,
    read_text: &mut impl FnMut(&str) -> Result<String, String>,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
    covered: &mut impl FnMut(&str, usize) -> Result<bool, String>,
) -> Result<(), String> {
    match ty.kind {
        None => Err("kind is not set".into()),
        Some(TerrainFoliageKind::Card) => {
            let path = VirtualPath::parse(ty.texture.as_deref().ok_or("missing card texture")?)
                .map_err(|error| error.to_string())?;
            let path = path.as_str();
            if !covered(path, 0)? && !set.textures.contains_key(path) {
                set.textures.insert(path.into(), load_texture(path)?);
            }
            Ok(())
        }
        Some(TerrainFoliageKind::Mesh) => {
            let path = VirtualPath::parse(ty.model.as_deref().ok_or("missing foliage model")?)
                .map_err(|error| error.to_string())?;
            let path = path.as_str();
            let model = match set.models.get(path) {
                Some(model) => model.clone(),
                None => load_model(path)?,
            };
            if model.skeleton.is_some() || model.meshes.iter().any(|mesh| mesh.skin.is_some()) {
                return Err("skinned foliage is unsupported".into());
            }
            if model.meshes.is_empty() || model.meshes.iter().any(|mesh| mesh.vertices.is_empty()) {
                return Err("empty foliage model".into());
            }
            for (index, mesh) in model.meshes.iter().enumerate() {
                if let Some(path) = ty.materials.get(index) {
                    let path = VirtualPath::parse(path).map_err(|error| error.to_string())?;
                    let path = path.as_str();
                    let material = match set.material_assets.get(path) {
                        Some(result) => result.clone()?,
                        None => MaterialAsset::parse(path, &read_text(path)?)
                            .map_err(|error| error.to_string())?,
                    };
                    if material.shader.is_some() || material.alpha_mode == MaterialAlphaMode::Blend
                    {
                        return Err(format!(
                            "{path}: only standard Lit Opaque/Mask foliage is supported"
                        ));
                    }
                    let resolved = material.resolve(&engine_scene::ShaderSchema::lit());
                    if let Some(Some((path, _))) = resolved.textures.get(2) {
                        set.normal_scene_paths.insert(path.as_str().into());
                    }
                    for (slot, value) in resolved.textures.into_iter().enumerate() {
                        let Some((texture, _)) = value else { continue };
                        let path = texture.as_str();
                        if covered(path, slot)? && !ty.has_billboards() {
                            continue;
                        }
                        if !set.textures.contains_key(path) {
                            set.textures.insert(path.into(), load_texture(path)?);
                        }
                    }
                    set.material_assets.insert(path.to_owned(), Ok(material));
                } else if mesh.material.alpha_mode == ModelAlphaMode::Blend {
                    return Err("Blend foliage is unsupported".into());
                }
            }
            set.models.insert(path.into(), model);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::{ModelMaterial, ModelMesh, ModelTreeVertex, ModelVertex};

    fn tree_type() -> TerrainFoliageType {
        let mut ty = TerrainFoliageType::new(3, "Oak");
        ty.kind = Some(TerrainFoliageKind::Mesh);
        ty.model = Some("/trees/oak.RVETREE".into());
        ty
    }

    fn tree_model() -> Model {
        let mesh = ModelMesh {
            vertices: vec![ModelVertex {
                position: [0.0; 3],
                normal: [0.0, 1.0, 0.0],
                uv: [0.0; 2],
                tangent: [0.0; 4],
            }],
            indices: vec![0, 0, 0],
            material: ModelMaterial::default(),
            skin: None,
            tree: Some(vec![ModelTreeVertex {
                color: [0.4, 0.8, 0.2],
                bend: 0.5,
                flutter: 0.1,
                phase: 0.25,
            }]),
        };
        let mut leaves = mesh.clone();
        leaves.material.alpha_mode = ModelAlphaMode::Mask { cutoff: 0.5 };
        Model {
            lods: Vec::new(),
            meshes: vec![mesh, leaves],
            textures: vec![],
            skeleton: None,
            animations: vec![],
        }
    }

    fn prepare(ty: &TerrainFoliageType, model: &Model, material: &str) -> Result<Model, String> {
        let mut set = FoliageAssets::default();
        let result = prepare_type(
            ty,
            &mut set,
            &mut |_| Ok(material.into()),
            &mut |path| {
                assert_eq!(path, "trees/oak.RVETREE");
                Ok(model.clone())
            },
            &mut |_| unreachable!(),
        );
        result.map(|()| set.models.remove("trees/oak.RVETREE").unwrap())
    }

    #[test]
    fn cooked_foliage_reads_original_only_for_billboards() {
        for billboard in [false, true] {
            let mut ty = tree_type();
            ty.materials = vec!["/oak.rvemat".into()];
            ty.billboard_distance = 60.;
            ty.max_distance = if billboard { 120. } else { 60. };
            let mut assets = FoliageAssets::default();
            prepare_type_with_maps(
                &ty,
                &mut assets,
                &mut |_| Ok("[properties]\nnormal_texture='/oak.png'".into()),
                &mut |_| Ok(tree_model()),
                &mut |_| {
                    Ok(TextureData {
                        width: 1,
                        height: 1,
                        rgba: vec![128, 128, 255, 255],
                    })
                },
                &mut |path, slot| Ok(path == "oak.png" && slot == 2),
            )
            .unwrap();
            assert_eq!(assets.textures.contains_key("oak.png"), billboard);
        }
    }
    #[test]
    fn generated_trees_are_prepared_with_their_wind_data() {
        let model = tree_model();
        assert_eq!(prepare(&tree_type(), &model, "").unwrap(), model);
        // A Lit override replaces the look; the wind data stays in the model.
        let mut ty = tree_type();
        ty.materials = vec!["/bark.rvemat".into()];
        assert_eq!(prepare(&ty, &model, "").unwrap(), model);
    }

    #[test]
    fn generated_trees_follow_the_limits_of_other_meshes() {
        let mut skinned = tree_model();
        skinned.skeleton = Some(Default::default());
        assert_eq!(
            prepare(&tree_type(), &skinned, "").unwrap_err(),
            "skinned foliage is unsupported"
        );
        let mut blend = tree_model();
        blend.meshes[1].material.alpha_mode = ModelAlphaMode::Blend;
        assert_eq!(
            prepare(&tree_type(), &blend, "").unwrap_err(),
            "Blend foliage is unsupported"
        );
        let mut ty = tree_type();
        ty.materials = vec!["/leaves.rvemat".into()];
        for material in ["shader = '/wave.rveshader'", "alpha_mode = 'blend'"] {
            assert_eq!(
                prepare(&ty, &tree_model(), material).unwrap_err(),
                "leaves.rvemat: only standard Lit Opaque/Mask foliage is supported"
            );
        }
    }
}
