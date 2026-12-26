use super::*;
use engine_scene_render::billboard::{BILLBOARD_SIZE, bake_billboard};
use engine_terrain::{TerrainFoliageKind, TerrainFoliageType};

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    resources: &ResourceHandle,
    desc: &TerrainDesc,
    warn: &mut impl FnMut(&TerrainFoliageType, &str),
    set: &mut RenderAssetSet,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
    interrupted: &dyn Fn() -> bool,
) -> Result<(HashSet<u8>, HashMap<u8, Billboard>), LoadError> {
    let mut disabled = HashSet::new();
    let mut billboards = HashMap::new();
    let assets = Assets::with_resources(resources.clone());
    for ty in &desc.foliage_types {
        check_scene_interrupted(interrupted)?;
        let model_path = ty.model.as_deref().and_then(|p| VirtualPath::parse(p).ok());
        let mut cooked = None;
        if ty.kind == Some(TerrainFoliageKind::Mesh)
            && let Some(p) = &model_path
            && !set.models.contains_key(p.as_str())
        {
            cooked = set.cooked.read(&assets, p.as_str(), interrupted, true)?;
        }
        let mut failure = None;
        let result = prepare_type(
            resources,
            ty,
            set,
            &mut |path| {
                if !ty.has_billboards()
                    && let Some(model) = cooked.take()
                {
                    return Ok(model);
                }
                load_model(path)
            },
            load_texture,
            &mut |maps, path, slot| {
                let Some(&map) = SLOTS.get(slot) else {
                    return Ok(false);
                };
                if let Err(e) = maps.read(&assets, path, interrupted, false) {
                    failure = Some(e);
                    return Err(format!("{path}: Lit load failed"));
                }
                Ok(maps.scene.contains_key(&(path.to_owned(), map)))
            },
        );
        if let Some(e) = failure {
            return Err(e);
        }
        if result.is_ok()
            && let (Some(path), Some(model)) = (model_path, cooked)
        {
            set.models.insert(path.as_str().into(), model);
        }
        match result {
            Ok(billboard) => billboards.extend(billboard.map(|billboard| (ty.id, billboard))),
            Err(error) => {
                warn(ty, &error);
                disabled.insert(ty.id);
            }
        }
    }
    check_scene_interrupted(interrupted)?;
    Ok((disabled, billboards))
}

fn prepare_type(
    resources: &ResourceHandle,
    ty: &TerrainFoliageType,
    set: &mut RenderAssetSet,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
    covered: &mut impl FnMut(&mut Cooked, &str, usize) -> Result<bool, String>,
) -> Result<Option<Billboard>, String> {
    let mut assets = engine_scene_render::foliage::FoliageAssets {
        models: std::mem::take(&mut set.models),
        textures: std::mem::take(&mut set.textures),
        material_assets: std::mem::take(&mut set.material_assets),
        normal_scene_paths: std::mem::take(&mut set.normal_scene_paths),
    };
    // Billboard baking needs the original RGBA, even for a mesh shared with the scene.
    let original = ty
        .model
        .as_deref()
        .and_then(|s| VirtualPath::parse(s).ok())
        .filter(|_| ty.has_billboards())
        .filter(|p| {
            assets.models.get(p.as_str()).is_some_and(|m| {
                m.meshes
                    .iter()
                    .any(|part| part.material.lit_slots.iter().any(Option::is_some))
            })
        })
        .and_then(|p| assets.models.remove_entry(p.as_str()));
    let result = engine_scene_render::foliage::prepare_type_with_maps(
        ty,
        &mut assets,
        &mut |path| read_utf8(resources, path),
        load_model,
        load_texture,
        &mut |path, slot| covered(&mut set.cooked, path, slot),
    )
    .map(|()| {
        ty.has_billboards()
            .then(|| bake_billboard(ty, &assets))
            .flatten()
    });
    if let Some((path, model)) = original {
        assets.models.insert(path, model);
    }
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
    key: &TerrainResourceKey,
    prepared: &PreparedTerrain,
    types: &mut [engine_render::terrain_foliage::FoliageType],
    gpu_models: &HashMap<String, Vec<(MeshId, MaterialId)>>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    shader_cache: &mut HashMap<String, Result<ShaderId, String>>,
    material_cache: &mut HashMap<String, MaterialId>,
    error_material: &mut Option<MaterialId>,
    dependencies: &mut MaterialDependencyMap,
    texture_dependencies: &mut HashSet<TextureId>,
    created: &mut SceneUploadResources<Renderer>,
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
                let texture = if let Some((key, t)) = assets.normal_chains.cooked.get(
                    "",
                    &MaterialTextureSource::Scene(path.clone()),
                    Some(LitMap::Base),
                ) {
                    get_or_insert_gpu(&mut texture_cache.cooked, key, || {
                        renderer.create_lit_texture(t)
                    })?
                } else {
                    let data = &assets.textures[&path];
                    get_or_insert_gpu(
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
                    )?
                };
                target.texture = Some(texture);
                texture_dependencies.insert(texture);
            }
            Some(TerrainFoliageKind::Mesh) => {
                let path = VirtualPath::parse(source.model.as_ref().unwrap()).unwrap();
                let path = path.as_str().to_owned();
                let object = ObjectModel {
                    lod_thresholds: Vec::new(),
                    leaf_collision_levels: Vec::new(),
                    levels: vec![(path.clone(), None)],
                    sphere: None,
                    material: None,
                    material_slots: source
                        .materials
                        .iter()
                        .map(|path| Some(VirtualPath::parse(path).unwrap().as_str().to_owned()))
                        .collect(),
                    animated: false,
                    skin: None,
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
                if let Some(billboard) = prepared.billboards.get(&source.id) {
                    let name = format!("{}#{}/billboard{}", key.path, key.owner, source.id);
                    let albedo = get_or_insert_gpu(
                        &mut texture_cache.scene,
                        (name.clone(), TextureColorSpace::Srgb, TextureRole::Color),
                        || {
                            renderer.create_color_texture_from_mips(
                                BILLBOARD_SIZE,
                                BILLBOARD_SIZE,
                                &billboard.albedo,
                            )
                        },
                    )?;
                    let normals = get_or_insert_gpu(
                        &mut texture_cache.scene,
                        (name, TextureColorSpace::Linear, TextureRole::Normal),
                        || renderer.create_texture_from_mip_chain(&billboard.normals),
                    )?;
                    let material =
                        renderer.create_material(&billboard.material(albedo, normals))?;
                    created.materials.insert(material);
                    dependencies.insert(
                        material,
                        MaterialResourceDependencies {
                            textures: HashSet::from([albedo, normals]),
                            shader: None,
                        },
                    );
                    let mesh = create_model_mesh(renderer, &billboard.mesh)?;
                    created.meshes.insert(mesh);
                    target.billboard = Some((mesh, material));
                    levels.push(vec![(mesh, material)]);
                    for (shadow, (_, material)) in billboard.shadows.iter().zip(&target.mesh_parts)
                    {
                        let mesh = create_model_mesh(renderer, shadow)?;
                        created.meshes.insert(mesh);
                        target.shadow_parts.push((mesh, material.unwrap()));
                    }
                    levels.push(target.shadow_parts.clone());
                }
            }
            None => target.kind = None,
        }
    }
    Ok(levels)
}

#[cfg(test)]
fn prepare_cpu_type(
    resources: &ResourceHandle,
    ty: &TerrainFoliageType,
    set: &mut RenderAssetSet,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
) -> Result<Option<Billboard>, String> {
    prepare_type(
        resources,
        ty,
        set,
        load_model,
        load_texture,
        &mut |_, _, _| Ok(false),
    )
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
            lods: Vec::new(),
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
            prepare_cpu_type(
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
    fn distant_types_get_a_picture_of_the_model_loaded_last() {
        with_resources(|resources| {
            let mut near = ty(TerrainFoliageKind::Mesh);
            near.texture = None;
            near.billboard_distance = 60.;
            near.max_distance = 60.;
            let mut far = near.clone();
            far.id = 1;
            far.max_distance = 300.;
            let layer = engine_terrain::TerrainLayer::new(0, "ground", "/ground.png");
            let mut desc = TerrainDesc::new(vec![layer]);
            desc.foliage_types = vec![near, far];
            let terrain = Terrain::from_parts(desc, vec![]).unwrap();
            let bake = |color: [f32; 3]| {
                let mut tree = model();
                let mesh = &mut tree.meshes[0];
                let corner = mesh.vertices[0];
                mesh.vertices = [[-1., 0., 0.], [1., 0., 0.], [0., 2., 0.]]
                    .map(|position| ModelVertex { position, ..corner })
                    .into();
                mesh.indices = vec![0, 1, 2];
                mesh.material.base_color = color;
                let (disabled, mut billboards) = prepare(
                    &resources,
                    terrain.desc(),
                    &mut |_, error| panic!("{error}"),
                    &mut RenderAssetSet::default(),
                    &mut |_| Ok(tree.clone()),
                    &mut |_| unreachable!(),
                    &|| false,
                )
                .unwrap();
                assert!(disabled.is_empty());
                // Billboards from the maximum distance on would never be drawn.
                assert_eq!(billboards.keys().collect::<Vec<_>>(), [&1]);
                billboards.remove(&1).unwrap().albedo
            };
            let covers = |albedo: &[u8], color: [u8; 4]| albedo.chunks(4).any(|t| t == color);
            let before = bake([1., 0., 0.]);
            assert!(covers(&before, [255, 0, 0, 255]));
            let after = bake([0., 0., 1.]);
            assert!(covers(&after, [0, 0, 255, 255]) && !covers(&after, [255, 0, 0, 255]));
        });
    }

    #[test]
    fn missing_card_and_mesh_are_optional_errors() {
        with_resources(|resources| {
            for kind in [TerrainFoliageKind::Card, TerrainFoliageKind::Mesh] {
                let mut set = RenderAssetSet::default();
                let error = prepare_cpu_type(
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
                    prepare_cpu_type(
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
                    prepare_cpu_type(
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
                    prepare_cpu_type(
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
            let (disabled, billboards) = prepare(
                &resources,
                terrain.desc(),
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
            assert!(billboards.is_empty());
            assert_eq!(warnings, vec![(0, "missing".into())]);
            assert_eq!(calls, 2);
            assert_eq!(terrain.desc().foliage_types.len(), 2);
            assert!(set.textures.contains_key("good.png"));
        });
    }
}
