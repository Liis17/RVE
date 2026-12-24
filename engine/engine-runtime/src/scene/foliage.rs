use super::*;
use engine_terrain::{TerrainFoliageKind, TerrainFoliageType};

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    resources: &ResourceHandle,
    terrain: &Terrain,
    warn: &mut impl FnMut(&TerrainFoliageType, &str),
    set: &mut RenderAssetSet,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
    interrupted: &dyn Fn() -> bool,
) -> Result<HashSet<u8>, LoadError> {
    let mut disabled = HashSet::new();
    for ty in &terrain.desc().foliage_types {
        check_scene_interrupted(interrupted)?;
        if let Err(error) = prepare_type(resources, ty, set, load_model, load_texture) {
            warn(ty, &error);
            disabled.insert(ty.id);
        }
    }
    check_scene_interrupted(interrupted)?;
    Ok(disabled)
}

fn prepare_type(
    resources: &ResourceHandle,
    ty: &TerrainFoliageType,
    set: &mut RenderAssetSet,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
) -> Result<(), String> {
    let mut assets = engine_scene_render::foliage::FoliageAssets {
        models: std::mem::take(&mut set.models),
        textures: std::mem::take(&mut set.textures),
        material_assets: std::mem::take(&mut set.material_assets),
        normal_scene_paths: std::mem::take(&mut set.normal_scene_paths),
    };
    let result = engine_scene_render::foliage::prepare_type(
        ty,
        &mut assets,
        &mut |path| read_utf8(resources, path),
        load_model,
        load_texture,
    );
    set.models = assets.models;
    set.textures = assets.textures;
    set.material_assets = assets.material_assets;
    set.normal_scene_paths = assets.normal_scene_paths;
    result
}

#[allow(clippy::too_many_arguments)]
pub(super) fn upload(
    renderer: &mut Renderer,
    assets: &PreparedRenderAssets,
    prepared: &PreparedTerrain,
    types: &mut [engine_render::terrain_foliage::FoliageType],
    gpu_models: &HashMap<String, Vec<(MeshId, MaterialId)>>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    shader_cache: &mut HashMap<String, Result<ShaderId, String>>,
    material_cache: &mut HashMap<String, MaterialId>,
    error_material: &mut Option<MaterialId>,
    dependencies: &mut MaterialDependencyMap,
    texture_dependencies: &mut HashSet<TextureId>,
) -> Result<crate::pipeline::GpuLevels, RenderError> {
    let mut levels = Vec::new();
    for (source, target) in prepared.terrain.desc().foliage_types.iter().zip(types) {
        if prepared.disabled_foliage.contains(&source.id) {
            target.kind = None;
            continue;
        }
        match source.kind {
            Some(TerrainFoliageKind::Card) => {
                let path = VirtualPath::parse(source.texture.as_ref().unwrap()).unwrap();
                let path = path.as_str().to_owned();
                let data = &assets.textures[&path];
                let texture = get_or_insert_gpu(
                    &mut texture_cache.scene,
                    (path.clone(), TextureColorSpace::Srgb, TextureRole::Color),
                    || {
                        renderer.create_texture_with_color_space(
                            data.width,
                            data.height,
                            &data.rgba,
                            TextureColorSpace::Srgb,
                        )
                    },
                )?;
                target.texture = Some(texture);
                texture_dependencies.insert(texture);
            }
            Some(TerrainFoliageKind::Mesh) => {
                let path = VirtualPath::parse(source.model.as_ref().unwrap()).unwrap();
                let path = path.as_str().to_owned();
                let object = ObjectModel {
                    levels: vec![(path.clone(), None)],
                    material: None,
                    material_slots: source
                        .materials
                        .iter()
                        .map(|path| Some(VirtualPath::parse(path).unwrap().as_str().to_owned()))
                        .collect(),
                    animated: false,
                };
                let uploaded = upload_object_levels(
                    renderer,
                    MaterialAssetView::from_scene(assets),
                    gpu_models,
                    texture_cache,
                    shader_cache,
                    material_cache,
                    error_material,
                    Some(dependencies),
                    &object,
                )?;
                target.mesh_parts = uploaded[0]
                    .iter()
                    .map(|(mesh, material)| (Some(*mesh), Some(*material)))
                    .collect();
                let mut min = [f32::INFINITY; 3];
                let mut max = [f32::NEG_INFINITY; 3];
                for vertex in assets.models[&path]
                    .meshes
                    .iter()
                    .flat_map(|mesh| &mesh.vertices)
                {
                    for axis in 0..3 {
                        min[axis] = min[axis].min(vertex.position[axis]);
                        max[axis] = max[axis].max(vertex.position[axis]);
                    }
                }
                target.local_bounds = [min, max];
                // The shared model upload also creates its FBX materials. Retain those
                // dependencies until scene retirement even when all parts use overrides.
                if gpu_models[&path] != uploaded[0] {
                    levels.push(gpu_models[&path].clone());
                }
                levels.extend(uploaded);
            }
            None => target.kind = None,
        }
    }
    Ok(levels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::{ModelAlphaMode, ModelMesh, ModelVertex};
    use engine_resources::{ResourceConfig, ResourceSystem};

    fn ty(kind: TerrainFoliageKind) -> TerrainFoliageType {
        let mut ty = TerrainFoliageType::new(0, "test");
        ty.kind = Some(kind);
        ty.texture = Some("/card.png".into());
        ty.model = Some("/tree.fbx".into());
        ty
    }
    fn model() -> Model {
        Model {
            meshes: vec![ModelMesh {
                vertices: vec![ModelVertex {
                    position: [1., 2., 3.],
                    normal: [0., 1., 0.],
                    uv: [0.; 2],
                    tangent: [0.; 4],
                }],
                indices: vec![0, 0, 0],
                material: ModelMaterial::default(),
                skin: None,
                tree: None,
            }],
            textures: vec![],
            skeleton: None,
            animations: vec![],
        }
    }
    fn with_resources(test: impl FnOnce(ResourceHandle)) {
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: std::env::current_dir().unwrap(),
            ..ResourceConfig::default()
        })
        .unwrap();
        test(resources.handle());
        resources.shutdown().unwrap();
    }
    #[test]
    fn terrain_accepts_a_generated_tree() {
        with_resources(|resources| {
            let mut tree = ty(TerrainFoliageKind::Mesh);
            tree.model = Some("/oak.rvetree".into());
            let mut set = RenderAssetSet::default();
            prepare_type(
                &resources,
                &tree,
                &mut set,
                &mut |path| {
                    assert_eq!(path, "oak.rvetree");
                    Ok(model())
                },
                &mut |_| unreachable!(),
            )
            .unwrap();
            assert!(set.models.contains_key("oak.rvetree"));
        });
    }

    #[test]
    fn missing_card_and_mesh_are_optional_errors() {
        with_resources(|resources| {
            for kind in [TerrainFoliageKind::Card, TerrainFoliageKind::Mesh] {
                let mut set = RenderAssetSet::default();
                let error = prepare_type(
                    &resources,
                    &ty(kind),
                    &mut set,
                    &mut |_| Err("missing FBX".into()),
                    &mut |_| Err("missing PNG".into()),
                )
                .unwrap_err();
                assert!(error.starts_with("missing"));
                assert!(set.models.is_empty());
                assert!(set.textures.is_empty());
            }
        });
    }
    #[test]
    fn successful_card_and_mesh_share_scene_assets() {
        with_resources(|resources| {
            let mut set = RenderAssetSet::default();
            let mut models = 0;
            let mut textures = 0;
            let mut load_model = |_: &str| {
                models += 1;
                Ok(model())
            };
            let mut load_texture = |_: &str| {
                textures += 1;
                Ok(TextureData {
                    width: 1,
                    height: 1,
                    rgba: vec![255; 4],
                })
            };
            for _ in 0..2 {
                for kind in [TerrainFoliageKind::Card, TerrainFoliageKind::Mesh] {
                    prepare_type(
                        &resources,
                        &ty(kind),
                        &mut set,
                        &mut load_model,
                        &mut load_texture,
                    )
                    .unwrap();
                }
            }
            assert_eq!((models, textures), (1, 1));
            assert_eq!(set.models.len(), 1);
            assert_eq!(set.textures.len(), 1);
        });
    }
    #[test]
    fn blend_and_skinned_meshes_are_skipped() {
        with_resources(|resources| {
            let mut blend = model();
            blend.meshes[0].material.alpha_mode = ModelAlphaMode::Blend;
            let mut skinned = model();
            skinned.skeleton = Some(Default::default());
            for model in [blend, skinned] {
                let mut set = RenderAssetSet::default();
                assert!(
                    prepare_type(
                        &resources,
                        &ty(TerrainFoliageKind::Mesh),
                        &mut set,
                        &mut |_| Ok(model.clone()),
                        &mut |_| unreachable!()
                    )
                    .is_err()
                );
                assert!(set.models.is_empty());
            }
        });
    }
    #[test]
    fn custom_and_blend_slot_materials_are_skipped() {
        with_resources(|resources| {
            for custom in [false, true] {
                let mut material = MaterialAsset::default();
                if custom {
                    material.shader = Some(VirtualPath::parse("/custom.rveshader").unwrap());
                } else {
                    material.alpha_mode = MaterialAlphaMode::Blend;
                }
                let mut set = RenderAssetSet::default();
                set.material_assets
                    .insert("tree.rvemat".into(), Ok(material));
                let mut ty = ty(TerrainFoliageKind::Mesh);
                ty.materials.push("/tree.rvemat".into());
                assert!(
                    prepare_type(
                        &resources,
                        &ty,
                        &mut set,
                        &mut |_| Ok(model()),
                        &mut |_| unreachable!()
                    )
                    .is_err()
                );
            }
        });
    }

    #[test]
    fn failed_types_preserve_the_terrain_and_other_types() {
        with_resources(|resources| {
            let mut desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                0,
                "ground",
                "/ground.png",
            )]);
            let mut bad = ty(TerrainFoliageKind::Card);
            bad.model = None;
            let mut good = bad.clone();
            good.id = 1;
            good.texture = Some("/good.png".into());
            desc.foliage_types = vec![bad, good];
            let terrain = Terrain::from_parts(desc, vec![]).unwrap();
            let mut set = RenderAssetSet::default();
            let mut calls = 0;
            let mut warnings = Vec::new();
            let disabled = prepare(
                &resources,
                &terrain,
                &mut |ty, error| warnings.push((ty.id, error.to_owned())),
                &mut set,
                &mut |_| unreachable!(),
                &mut |path| {
                    calls += 1;
                    if path == "card.png" {
                        Err("missing".into())
                    } else {
                        Ok(TextureData {
                            width: 1,
                            height: 1,
                            rgba: vec![255; 4],
                        })
                    }
                },
                &|| false,
            )
            .unwrap();
            assert_eq!(disabled, HashSet::from([0]));
            assert_eq!(warnings, vec![(0, "missing".into())]);
            assert_eq!(calls, 2);
            assert_eq!(terrain.desc().foliage_types.len(), 2);
            assert!(set.textures.contains_key("good.png"));
        });
    }
}
