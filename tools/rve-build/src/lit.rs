use crate::{
    error::BuildError,
    models::{self, ModelPreparationMode},
    temporary::TempDir,
    trace::{ArchiveReason, BuildTrace},
};
use engine_assets::lit::{MAX_LIT_BYTES, MAX_LIT_ENTRIES};
use engine_assets::{
    Assets, ModelAlphaMode, TextureData,
    lit::{Entry, LitMap, LitTexture, SLOTS, manifest_path, payload_path},
};
use engine_files::VirtualPath;
use engine_scene::{SceneAsset, SceneObject};
use engine_scene_render::compression::{compress, prepare, recipe};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::Arc,
};

pub(crate) struct Cooker {
    pub decal_materials: BTreeMap<VirtualPath, String>,
    #[cfg(test)]
    encodes: usize,
    pub roles: BTreeMap<VirtualPath, BTreeSet<LitMap>>,
    mode: ModelPreparationMode,
    root: PathBuf,
    project_dir: PathBuf,
    pub temp: Option<Arc<TempDir>>,
    tables: BTreeMap<VirtualPath, Vec<Entry>>,
    roots: BTreeSet<VirtualPath>,
    dependencies: BTreeMap<VirtualPath, BTreeSet<VirtualPath>>,
    sizes: BTreeMap<[u8; 32], usize>,
    staged: BTreeMap<[u8; 32], PathBuf>,
    encoded: BTreeMap<[u8; 32], [u8; 32]>,
    terrains: BTreeMap<VirtualPath, engine_assets::lit::TerrainMaps>,
}
impl Cooker {
    pub fn new(project_dir: PathBuf, mode: ModelPreparationMode) -> Self {
        Self {
            decal_materials: BTreeMap::new(),
            #[cfg(test)]
            encodes: 0,
            encoded: BTreeMap::new(),
            terrains: BTreeMap::new(),
            roles: BTreeMap::new(),
            mode,
            root: project_dir.join(".rve/texture-cache"),
            project_dir,
            temp: None,
            tables: BTreeMap::new(),
            staged: BTreeMap::new(),
            roots: BTreeSet::new(),
            dependencies: BTreeMap::new(),
            sizes: BTreeMap::new(),
        }
    }
    pub fn dependency(&mut self, source: &VirtualPath, path: &VirtualPath) {
        self.dependencies
            .entry(source.clone())
            .or_default()
            .insert(path.clone());
    }
    pub fn decals(&mut self, root: &VirtualPath, objects: &[SceneObject]) {
        for object in objects {
            if let Some(decal) = &object.decal {
                self.decal_materials
                    .entry(decal.material.clone())
                    .or_insert_with(|| format!("/{root}, объект {}", object.id));
            }
        }
    }

    // Runtime prepares all declared materials, but only referenced models and Lit maps.
    pub fn objects(&mut self, root: &VirtualPath, objects: &[SceneObject], assets: &[SceneAsset]) {
        self.decals(root, objects);
        if self.mode == ModelPreparationMode::Direct {
            return;
        }
        self.roots.insert(root.clone());
        let paths = self.dependencies.entry(root.clone()).or_default();
        paths.extend(
            assets
                .iter()
                .filter(|a| a.path.as_str().to_ascii_lowercase().ends_with(".rvemat"))
                .map(|a| a.path.clone()),
        );
        for o in objects {
            if let Some(t) = &o.terrain {
                paths.insert(t.terrain.clone());
            }
            let Some(mesh) = &o.mesh_renderer else {
                continue;
            };
            paths.insert(mesh.model.clone());
            paths.extend(mesh.materials.iter().flatten().cloned());
            if let Some(path) = &mesh.texture {
                paths.insert(path.clone());
                self.roles
                    .entry(path.clone())
                    .or_default()
                    .insert(LitMap::Base);
            }
            if let Some(lod) = &o.lod_group {
                for level in &lod.levels {
                    if let Ok(model) = VirtualPath::parse(&level.model) {
                        paths.insert(model);
                    }
                    if let Some(path) = &level.texture
                        && let Ok(path) = VirtualPath::parse(path)
                    {
                        paths.insert(path.clone());
                        self.roles.entry(path).or_default().insert(LitMap::Base);
                    }
                }
            }
            if let Some(m) = &mesh.material {
                for (p, role) in [
                    &m.metallic_roughness_texture,
                    &m.normal_texture,
                    &m.emissive_texture,
                    &m.occlusion_texture,
                ]
                .into_iter()
                .zip(&SLOTS[1..])
                {
                    if let Some(path) = p {
                        paths.insert(path.clone());
                        self.roles.entry(path.clone()).or_default().insert(*role);
                    }
                }
            }
        }
    }

    fn validate_scopes(&self) -> Result<(), BuildError> {
        // Shared archives do not create separate budgets. Fast templates share their scene.
        for root in &self.roots {
            let mut paths = BTreeSet::new();
            let mut hashes = BTreeSet::new();
            let mut pending = vec![root];
            let mut entries = 0;
            let mut bytes = 0;
            while let Some(path) = pending.pop() {
                if !paths.insert(path) {
                    continue;
                }
                if let Some(deps) = self.dependencies.get(path) {
                    pending.extend(deps);
                }
                let Some(table) = self.tables.get(path) else {
                    continue;
                };
                if table.len() > MAX_LIT_ENTRIES - entries {
                    return Err(BuildError::input(format!(
                        "/{root}: too many Lit entries at /{path}"
                    )));
                }
                entries += table.len();
                for e in table {
                    if hashes.insert(e.hash) {
                        let len = self.sizes[&e.hash];
                        if len > MAX_LIT_BYTES - bytes {
                            return Err(BuildError::input(format!(
                                "/{root}: Lit block budget exceeded at /{path}"
                            )));
                        }
                        bytes += len;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn model(
        &mut self,
        assets: &Assets,
        path: &VirtualPath,
        bytes: &[u8],
    ) -> Result<usize, BuildError> {
        if self.mode == ModelPreparationMode::Direct {
            return Ok(0);
        }
        let Some(model) = assets
            .staged_model(&format!("/{path}"), bytes)
            .map_err(|e| BuildError::input(e.to_string()))?
        else {
            return Ok(0);
        };
        // RVEMODEL v3 LODs reuse these slots in the same order.
        for (i, mesh) in model.meshes.iter().enumerate() {
            let m = &mesh.material;
            for (idx, map) in [
                m.base_color_texture,
                m.metallic_roughness_texture,
                m.normal_texture,
                m.emissive_texture,
                m.occlusion_texture,
            ]
            .into_iter()
            .zip(SLOTS)
            {
                if let Some(idx) = idx {
                    self.add(
                        path,
                        i as u32,
                        map,
                        &model.textures[idx],
                        m.alpha_mode == ModelAlphaMode::Blend,
                    )?
                }
            }
        }
        Ok(model.meshes.len())
    }

    fn stage(&mut self, bytes: &[u8]) -> Result<PathBuf, BuildError> {
        if self.temp.is_none() {
            self.temp = Some(Arc::new(TempDir::create(&self.project_dir, "rve-lit")?))
        }
        let file = self
            .temp
            .as_ref()
            .unwrap()
            .path()
            .join(blake3::hash(bytes).to_hex().as_str());
        fs::write(&file, bytes)
            .map_err(|e| BuildError::operational(format!("Lit staging: {e}")))?;
        Ok(file)
    }

    fn add(
        &mut self,
        path: &VirtualPath,
        part: u32,
        map: LitMap,
        t: &TextureData,
        blend: bool,
    ) -> Result<(), BuildError> {
        let key = recipe(map, t);
        let hash = if let Some(hash) = self.encoded.get(key.as_bytes()) {
            *hash
        } else {
            let hex = key.to_hex();
            let file = self.root.join(&hex[..2]).join(format!("{hex}.ktx2"));
            let cached = models::read_cache_record(&file)
                .ok()
                .and_then(|b| models::decode_cache_record(b, key.as_bytes()))
                .and_then(|b| {
                    let tex = LitTexture::parse(map, &b).ok()?;
                    (tex.width() == t.width && tex.height() == t.height)
                        .then_some((b, tex.blocks().len()))
                });
            let (bytes, size) = if let Some(pair) = cached {
                pair
            } else {
                #[cfg(test)]
                {
                    self.encodes += 1;
                }
                let Some(tex) = compress(map, t)
                    .map_err(|e| BuildError::input(format!("/{path} {map:?}: {e}")))?
                else {
                    eprintln!("/{path}: negative Z, keeping original normal map");
                    return Ok(());
                };
                let b = tex.encode();
                if self.mode == ModelPreparationMode::Build
                    && let Err(e) = models::write_entry(&file, key.as_bytes(), &b)
                {
                    eprintln!("Lit cache: {e}")
                }
                (b, tex.blocks().len())
            };
            let hash = *blake3::hash(&bytes).as_bytes();
            self.sizes.insert(hash, size);
            if self.mode == ModelPreparationMode::Build && !self.staged.contains_key(&hash) {
                let staged = self.stage(&bytes)?;
                self.staged.insert(hash, staged);
            }
            self.encoded.insert(*key.as_bytes(), hash);
            hash
        };
        let entries = self.tables.entry(path.clone()).or_default();
        if entries.len() >= engine_assets::lit::MAX_LIT_ENTRIES {
            return Err(BuildError::input(format!("/{path}: too many Lit entries")));
        }
        entries.push(Entry {
            part,
            map,
            blend,
            hash,
        });
        Ok(())
    }

    pub fn card(&mut self, path: &VirtualPath, bytes: &[u8]) -> Result<(), BuildError> {
        if self.mode != ModelPreparationMode::Direct {
            let [w, h] = engine_assets::png_dimensions(bytes)
                .map_err(|e| BuildError::input(format!("/{path}: {e}")))?;
            LitTexture::validate_dimensions(w, h)
                .map_err(|e| BuildError::input(format!("/{path}: {e}")))?;
            self.roles
                .entry(path.clone())
                .or_default()
                .insert(LitMap::Base);
        }
        Ok(())
    }

    pub fn layer_dimensions(&self, bytes: &[u8]) -> Result<[u32; 2], String> {
        if self.mode == ModelPreparationMode::Direct {
            let t = engine_assets::decode_png(bytes)?;
            Ok([t.width, t.height])
        } else {
            engine_assets::png_dimensions(bytes)
        }
    }

    pub fn terrain(
        &mut self,
        mut load: impl FnMut(&VirtualPath) -> Result<TextureData, BuildError>,
        path: &VirtualPath,
        desc: &engine_terrain::TerrainDesc,
        size: [u32; 2],
    ) -> Result<(), BuildError> {
        if self.mode == ModelPreparationMode::Direct || self.terrains.contains_key(path) {
            return Ok(());
        }
        // The compression callbacks carry strings. Keep operational I/O errors typed.
        let failure = std::cell::Cell::new(None);
        let failed = |error: BuildError| {
            failure.set(Some(error));
            String::new()
        };
        let meta = prepare(
            &desc.layers,
            size,
            |p| load(&VirtualPath::parse(p).map_err(|e| e.to_string())?).map_err(failed),
            |id, map, t| self.add(path, u32::from(id), map, t, false).map_err(failed),
        )
        .map_err(|e| {
            failure
                .take()
                .unwrap_or_else(|| BuildError::input(e))
                .context(format!("/{path}"))
        })?;
        if !meta.bc5 {
            eprintln!("/{path}: negative Z, keeping original terrain normal array");
            self.tables
                .get_mut(path)
                .unwrap()
                .retain(|e| e.map != LitMap::Normal);
        }
        self.terrains.insert(path.clone(), meta);
        Ok(())
    }

    pub fn finish(
        &mut self,
        mut load: impl FnMut(&VirtualPath) -> Result<TextureData, BuildError>,
        files: &mut BTreeMap<VirtualPath, PathBuf>,
        assignments: &mut BTreeMap<VirtualPath, String>,
        reasons: &mut BTreeMap<VirtualPath, ArchiveReason>,
        mut trace: Option<&mut BuildTrace>,
    ) -> Result<(), BuildError> {
        if self.mode == ModelPreparationMode::Direct {
            return Ok(());
        }
        if assignments
            .keys()
            .any(|p| p.as_str().starts_with("rve/lit/"))
        {
            return Err(BuildError::input("reserved /rve/lit/ path"));
        }
        for (path, roles) in std::mem::take(&mut self.roles) {
            if !assignments.contains_key(&path) {
                continue;
            }
            let t = load(&path)?;
            for map in roles {
                self.add(&path, 0, map, &t, false)?
            }
        }
        self.validate_scopes()?;
        for (path, entries) in std::mem::take(&mut self.tables) {
            let owner = assignments[&path].clone();
            let mut table = owner.as_bytes().to_vec();
            table.push(0);
            if let Some(meta) = self.terrains.get(&path) {
                meta.append(&mut table)
            }
            let mut generated = Vec::new();
            for e in entries {
                e.append(&mut table);
                generated.push((
                    payload_path(&owner, &e.hash),
                    self.staged.get(&e.hash).cloned(),
                ));
            }
            let staged = if self.mode == ModelPreparationMode::Build {
                Some(self.stage(&table)?)
            } else {
                None
            };
            generated.push((manifest_path(path.as_str()), staged));
            for (name, file) in generated {
                let derived =
                    VirtualPath::parse(&name).map_err(|e| BuildError::input(e.to_string()))?;
                if let Some(file) = file {
                    files.insert(derived.clone(), file);
                }
                if let Some(trace) = trace.as_deref_mut() {
                    for (root, _) in trace.roots.clone() {
                        trace.add_dependency(&root, &path, &derived, "Lit KTX2")
                    }
                }
                assignments.insert(derived.clone(), owner.clone());
                reasons.insert(derived, reasons[&path].clone());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_limits_match_check_and_build_across_archives() {
        let path = |p: &str| VirtualPath::parse(p).unwrap();
        let scene = path("main.rvescene");
        let prefab = path("tower.rveprefab");
        let shared = path("shared.gltf");
        let local = path("local.gltf");
        let other = path("other.gltf");
        let entry = |id| Entry {
            part: 0,
            map: LitMap::Base,
            blend: false,
            hash: [id; 32],
        };
        for mode in [ModelPreparationMode::ReadOnly, ModelPreparationMode::Build] {
            let mut c = Cooker::new(PathBuf::new(), mode);
            let add_template = |c: &mut Cooker, root: &VirtualPath, model: &VirtualPath| {
                let template = engine_scene::PrefabTemplate::load(&prefab, &mut |_| {
                    Ok(format!("[[assets]]\npath='/{model}'\n[[objects]]\nid='mesh'\n[objects.mesh_renderer]\nmodel='/{model}'"))
                }).unwrap();
                c.objects(root, template.objects(), template.assets());
            };
            add_template(&mut c, &scene, &shared);
            add_template(&mut c, &scene, &shared);
            add_template(&mut c, &scene, &local);
            add_template(&mut c, &prefab, &shared);
            add_template(&mut c, &prefab, &other);
            c.sizes
                .extend([([1; 32], MAX_LIT_BYTES - 16), ([2; 32], 16), ([3; 32], 16)]);
            c.tables.insert(shared.clone(), vec![entry(1)]);
            c.tables.insert(local.clone(), vec![entry(1), entry(2)]);
            c.tables.insert(other.clone(), vec![entry(3)]);
            c.validate_scopes().unwrap();
            c.tables
                .get_mut(&local)
                .unwrap()
                .resize(MAX_LIT_ENTRIES - 1, entry(2));
            c.validate_scopes().unwrap();
            c.tables.get_mut(&local).unwrap().push(entry(2));
            assert!(c.validate_scopes().is_err());
            c.tables.get_mut(&local).unwrap().truncate(2);
            c.sizes.insert([2; 32], 17);
            let owners = BTreeMap::from([
                (shared.clone(), "shared".into()),
                (local.clone(), "scene-main".into()),
                (other.clone(), "tower".into()),
            ]);
            let finish = |c: &mut Cooker| {
                let mut assignments = owners.clone();
                let mut reasons = owners
                    .keys()
                    .map(|p| (p.clone(), ArchiveReason::NoScene))
                    .collect();
                c.finish(
                    |_| unreachable!("no standalone maps in this fixture"),
                    &mut BTreeMap::new(),
                    &mut assignments,
                    &mut reasons,
                    None,
                )?;
                Ok::<_, BuildError>(assignments)
            };
            assert!(
                finish(&mut c)
                    .unwrap_err()
                    .to_string()
                    .contains("main.rvescene")
            );
            c.sizes.insert([2; 32], 16);
            c.sizes.insert([3; 32], 17);
            assert!(
                finish(&mut c)
                    .unwrap_err()
                    .to_string()
                    .contains("tower.rveprefab")
            );
            c.sizes.insert([3; 32], 16);
            let assignments = finish(&mut c).unwrap();
            for owner in ["shared", "scene-main"] {
                assert_eq!(assignments[&path(&payload_path(owner, &[1; 32]))], owner);
            }
        }
    }

    #[test]
    fn cold_read_only_deduplicates_before_encoding_even_neutral_layers() {
        let dir = TempDir::create(&std::env::temp_dir(), "terrain-cold").unwrap();
        let mut c = Cooker::new(dir.path().to_path_buf(), ModelPreparationMode::ReadOnly);
        let p = VirtualPath::parse("test.rveterrain").unwrap();
        let layers: Vec<_> = (0..32)
            .map(|id| engine_terrain::TerrainLayer::new(id, "ground", "same.png"))
            .collect();
        prepare(
            &layers,
            [1, 1],
            |_| {
                Ok(TextureData {
                    width: 1,
                    height: 1,
                    rgba: vec![80, 130, 90, 255],
                })
            },
            |id, map, t| {
                c.add(&p, id.into(), map, t, false)
                    .map_err(|e| e.to_string())
            },
        )
        .unwrap();
        assert_eq!((c.tables[&p].len(), c.encodes), (96, 3));
        assert!(!c.root.exists());
    }

    #[test]
    fn corrupt_cache_is_rebuilt_and_read_only_never_publishes() {
        let dir = TempDir::create(&std::env::temp_dir(), "lit-cache").unwrap();
        let p = VirtualPath::parse("/orm.png").unwrap();
        let t = TextureData {
            width: 1,
            height: 1,
            rgba: vec![123, 65, 210, 255],
        };
        let mut c = Cooker::new(dir.path().to_path_buf(), ModelPreparationMode::ReadOnly);
        c.add(&p, 0, LitMap::Occlusion, &t, false).unwrap();
        assert!(!c.root.exists());
        c.encoded.clear();
        c.mode = ModelPreparationMode::Build;
        c.add(&p, 0, LitMap::Occlusion, &t, false).unwrap();
        let folder = fs::read_dir(&c.root)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let file = fs::read_dir(folder)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let original = fs::read(&file).unwrap();
        fs::write(&file, b"broken").unwrap();
        c.encoded.clear();
        c.add(&p, 0, LitMap::Occlusion, &t, false).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original);
        c.add(&p, 0, LitMap::MetallicRoughness, &t, false).unwrap();
        assert_ne!(c.tables[&p][0].hash, c.tables[&p][3].hash);
    }
}
