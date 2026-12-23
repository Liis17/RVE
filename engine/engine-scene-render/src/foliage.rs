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
    match ty.kind {
        None => Err("kind is not set".into()),
        Some(TerrainFoliageKind::Card) => {
            let path = VirtualPath::parse(ty.texture.as_deref().ok_or("missing card texture")?)
                .map_err(|error| error.to_string())?;
            let path = path.as_str();
            if !set.textures.contains_key(path) {
                set.textures.insert(path.into(), load_texture(path)?);
            }
            Ok(())
        }
        Some(TerrainFoliageKind::Mesh) => {
            let path = VirtualPath::parse(ty.model.as_deref().ok_or("missing foliage model")?)
                .map_err(|error| error.to_string())?;
            let path = path.as_str();
            if path
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("rvetree"))
            {
                return Err(format!(
                    "{path}: use a Mesh Renderer for .rvetree, terrain foliage requires FBX"
                ));
            }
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
                    for (texture, _) in resolved.textures.into_iter().flatten() {
                        let path = texture.as_str();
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
