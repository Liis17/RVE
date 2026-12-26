use engine_render::NormalMipChain;
use texture_compressor::{Effort, Format, ImageView, Settings, encode};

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
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::Arc,
};

pub(crate) struct Cooker {
    pub decal_materials: BTreeMap<VirtualPath, String>,
    pub roles: BTreeMap<VirtualPath, BTreeSet<LitMap>>,
    mode: ModelPreparationMode,
    root: PathBuf,
    pub temp: Option<Arc<TempDir>>,
    tables: BTreeMap<VirtualPath, Vec<Entry>>,
    roots: BTreeSet<VirtualPath>,
    dependencies: BTreeMap<VirtualPath, BTreeSet<VirtualPath>>,
    sizes: BTreeMap<[u8; 32], usize>,
    staged: BTreeMap<[u8; 32], PathBuf>,
}
impl Cooker {
    pub fn new(root: PathBuf, mode: ModelPreparationMode) -> Self {
        Self {
            decal_materials: BTreeMap::new(),
            roles: BTreeMap::new(),
            mode,
            root,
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
    ) -> Result<(), BuildError> {
        if self.mode == ModelPreparationMode::Direct {
            return Ok(());
        }
        let Some(model) = assets
            .staged_model(&format!("/{path}"), bytes)
            .map_err(|e| BuildError::input(e.to_string()))?
        else {
            return Ok(());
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
        Ok(())
    }

    fn stage(&mut self, bytes: &[u8]) -> Result<PathBuf, BuildError> {
        if self.temp.is_none() {
            self.temp = Some(Arc::new(TempDir::create(&std::env::temp_dir(), "rve-lit")?))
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
        let mut key = blake3::Hasher::new_derive_key(
            "RVE Lit KTX2 v1 mip v1 texture-compressor 0.2.4 scalar Balanced",
        );
        key.update(&[map as u8]);
        key.update(&map.vk_format().to_le_bytes());
        key.update(&t.width.to_le_bytes());
        key.update(&t.height.to_le_bytes());
        key.update(&t.rgba);
        let key = key.finalize();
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
            let Some(tex) =
                compress(map, t).map_err(|e| BuildError::input(format!("/{path} {map:?}: {e}")))?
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

    pub fn finish(
        &mut self,
        assets: &Assets,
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
            let t = assets
                .load_texture(&format!("/{path}"))
                .map_err(|e| BuildError::input(e.to_string()))?;
            for map in roles {
                self.add(&path, 0, map, &t, false)?
            }
        }
        self.validate_scopes()?;
        for (path, entries) in std::mem::take(&mut self.tables) {
            let owner = assignments[&path].clone();
            let mut table = owner.as_bytes().to_vec();
            table.push(0);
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

fn compress(map: LitMap, t: &TextureData) -> Result<Option<LitTexture>, String> {
    let format = match map {
        LitMap::Normal => Format::Bc5,
        LitMap::Occlusion => Format::Bc4,
        _ => Format::Bc7,
    };
    let mut data = Vec::new();
    let (mut w, mut h) = (t.width, t.height);
    let chain = if map == LitMap::Normal {
        if t.rgba.as_chunks::<4>().0.iter().any(|p| p[2] < 128) {
            return Ok(None);
        }
        Some(NormalMipChain::build(w, h, &t.rgba).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let mut pixels = chain.as_ref().map_or(t.rgba.as_slice(), |c| c.data());
    let mut next;
    loop {
        let len = w as usize * h as usize * 4;
        let view =
            ImageView::rgba8(&pixels[..len], w, h, w as usize * 4).map_err(|e| format!("{e:?}"))?;
        data.extend(
            encode(view, &Settings::new(format, Effort::Balanced)).map_err(|e| format!("{e:?}"))?,
        );
        if w == 1 && h == 1 {
            break;
        }
        if chain.is_some() {
            pixels = &pixels[len..]
        } else {
            next = downsample(
                pixels,
                w as usize,
                h as usize,
                map.vk_format() == engine_assets::lit::VK_FORMAT_BC7_SRGB_BLOCK,
            );
            pixels = &next;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1)
    }
    LitTexture::new(map, t.width, t.height, data).map(Some)
}

fn downsample(src: &[u8], w: usize, h: usize, srgb: bool) -> Vec<u8> {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut dst = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        for x in 0..nw {
            let mut sum = [0.; 4];
            let mut count = 0.;
            for j in y * h / nh..((y + 1) * h).div_ceil(nh) {
                for i in x * w / nw..((x + 1) * w).div_ceil(nw) {
                    let dx = ((x + 1) * w).min((i + 1) * nw) - (x * w).max(i * nw);
                    let dy = ((y + 1) * h).min((j + 1) * nh) - (y * h).max(j * nh);
                    let weight = (dx * dy) as f32;
                    for (c, total) in sum.iter_mut().enumerate() {
                        let v = src[(j * w + i) * 4 + c] as f32 / 255.;
                        *total += weight
                            * if !srgb || c == 3 {
                                v
                            } else if v <= 0.04045 {
                                v / 12.92
                            } else {
                                ((v + 0.055) / 1.055).powf(2.4)
                            }
                    }
                    count += weight;
                }
            }
            for (c, total) in sum.into_iter().enumerate() {
                let v = total / count;
                let value = if !srgb || c == 3 {
                    v
                } else if v <= 0.0031308 {
                    v * 12.92
                } else {
                    1.055 * v.powf(1. / 2.4) - 0.055
                };
                dst.push((value * 255.).round() as u8);
            }
        }
    }
    dst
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
                    &Assets::new("."),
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
    fn corrupt_cache_is_rebuilt_and_read_only_never_publishes() {
        let dir = TempDir::create(&std::env::temp_dir(), "lit-cache").unwrap();
        let p = VirtualPath::parse("/orm.png").unwrap();
        let t = TextureData {
            width: 1,
            height: 1,
            rgba: vec![123, 65, 210, 255],
        };
        let mut c = Cooker::new(dir.path().join("cache"), ModelPreparationMode::ReadOnly);
        c.add(&p, 0, LitMap::Occlusion, &t, false).unwrap();
        assert!(!c.root.exists());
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
        c.add(&p, 0, LitMap::Occlusion, &t, false).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original);
        c.add(&p, 0, LitMap::MetallicRoughness, &t, false).unwrap();
        assert_ne!(c.tables[&p][0].hash, c.tables[&p][3].hash);
    }

    #[test]
    fn profile_and_odd_edges() {
        for (width, height) in [(1, 1), (3, 5), (4, 4), (7, 9)] {
            let mut t = TextureData {
                width,
                height,
                rgba: [64, 128, 255, 127].repeat((width * height) as usize),
            };
            for map in [
                LitMap::Base,
                LitMap::Normal,
                LitMap::MetallicRoughness,
                LitMap::Emissive,
                LitMap::Occlusion,
            ] {
                let tex = compress(map, &t).unwrap().unwrap();
                let mut bytes = tex.encode();
                let read = LitTexture::parse(map, &bytes).unwrap();
                assert_eq!(read.blocks(), tex.blocks());
                assert!(read.rgba()[0].abs_diff(64) <= 2);
                assert!(LitTexture::parse(map, &bytes[1..]).is_err());
                bytes[80] ^= 1;
                assert!(LitTexture::parse(map, &bytes).is_err());
            }
            t.rgba[2] = 0;
            assert!(compress(LitMap::Normal, &t).unwrap().is_none())
        }
        assert_eq!(
            downsample(&[0, 0, 0, 0, 255, 255, 255, 255], 2, 1, true),
            [188, 188, 188, 128]
        );
    }
    #[test]
    fn normal_direction_and_orm_channels_survive_every_level() {
        let t = TextureData {
            width: 7,
            height: 5,
            rgba: [204, 128, 230, 255].repeat(35),
        };
        let normal = compress(LitMap::Normal, &t).unwrap().unwrap().rgba();
        for pixel in normal.as_chunks::<4>().0 {
            let x = f32::from(pixel[0]) / 127.5 - 1.;
            let y = f32::from(pixel[1]) / 127.5 - 1.;
            let z = (1. - x * x - y * y).max(0.).sqrt();
            assert!(0.6 * x + 0.8 * z > 2f32.to_radians().cos());
        }
        let orm = compress(LitMap::MetallicRoughness, &t)
            .unwrap()
            .unwrap()
            .rgba();
        for pixel in orm.as_chunks::<4>().0 {
            assert!(pixel[1].abs_diff(128) <= 2 && pixel[2].abs_diff(230) <= 2)
        }
    }
    #[test]
    fn gradient_quality_and_alpha() {
        let t = TextureData {
            width: 64,
            height: 64,
            rgba: (0..64u8)
                .flat_map(|y| {
                    (0..64u8).flat_map(move |x| {
                        [x * 4, y * 4, (x + y) * 2, if x < 32 { 0 } else { 255 }]
                    })
                })
                .collect(),
        };
        let tex = compress(LitMap::Base, &t).unwrap().unwrap();
        let decoded = tex.rgba();
        let mut error = 0.;
        for (a, b) in t
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(decoded.as_chunks::<4>().0.iter())
        {
            assert_eq!(a[3] >= 128, b[3] >= 128);
            for c in 0..3 {
                error += f64::from(a[c].abs_diff(b[c])).powi(2);
            }
        }
        assert!(error / (64. * 64. * 3.) <= 255f64.powi(2) / 10f64.powf(3.5));
    }
}
