//! Подготовка декалей сцены и обоих видов префабов.

use super::*;
use engine_scene_render::DecalMaterial;

pub(crate) struct DecalSource {
    pub(super) base_color: [f32; 3],
    pub(super) texture: Option<String>,
    pub(super) texture_scale: f32,
}

impl RenderAssetSet {
    pub(super) fn decal_source(
        &self,
        object: &str,
        decal: &engine_scene::DecalComponent,
    ) -> Result<DecalSource, String> {
        let path = decal.material.as_str();
        let asset = self
            .material_assets
            .get(path)
            .ok_or_else(|| format!("{object}: decal: missing material /{path}"))?
            .as_ref()
            .map_err(|error| format!("{object}: decal /{path}: {error}"))?;
        let resolved = asset
            .resolve_decal()
            .map_err(|error| format!("{object}: decal /{path}: {error}"))?;
        let texture = resolved.textures[0]
            .as_ref()
            .map(|(p, _)| p.as_str().to_owned());
        if let Some(name) = &texture
            && !self.textures.contains_key(name)
            && !self
                .cooked
                .scene
                .contains_key(&(name.clone(), LitMap::Base))
        {
            return Err(format!(
                "{object}: decal /{path}: missing base color texture /{name}"
            ));
        }
        Ok(DecalSource {
            base_color: resolved.lit.expect("resolved built-in Lit").base_color,
            texture,
            texture_scale: resolved.texture_scales[0],
        })
    }

    pub(super) fn template_decals(
        &self,
        template: &PrefabTemplate,
    ) -> Result<Vec<(usize, DecalSource)>, String> {
        if !self.graphical {
            return Ok(Vec::new());
        }
        template
            .objects()
            .iter()
            .enumerate()
            .filter_map(|(index, object)| {
                object.decal.as_ref().map(|d| {
                    self.decal_source(&object.id, d)
                        .map(|source| (index, source))
                })
            })
            .collect()
    }
}

impl DecalSource {
    pub(crate) fn upload(
        &self,
        renderer: &mut Renderer,
        assets: MaterialAssetView<'_>,
        cache: &mut GpuTextureCache<TextureId>,
    ) -> Result<DecalMaterial, RenderError> {
        let texture = self
            .texture
            .as_ref()
            .map(|path| {
                let source = MaterialTextureSource::Scene(path.clone());
                if let Some((hash, data)) =
                    assets
                        .normal_chains
                        .cooked
                        .get("", &source, Some(LitMap::Base))
                {
                    return get_or_insert_gpu(&mut cache.cooked, hash, || {
                        renderer.create_lit_texture(data)
                    });
                }
                let data = assets
                    .texture(path)
                    .ok_or_else(|| RenderError::InvalidTexture(format!("decal: /{path}")))?;
                let key = (path.clone(), TextureColorSpace::Srgb, TextureRole::Color);
                get_or_insert_gpu(&mut cache.scene, key, || {
                    create_material_texture(
                        renderer,
                        data,
                        TextureColorSpace::Srgb,
                        TextureRole::Color,
                        None,
                    )
                })
            })
            .transpose()?;
        Ok(DecalMaterial {
            base_color: self.base_color,
            texture,
            texture_scale: self.texture_scale,
        })
    }
}
