use engine_render::NormalMipChain;
use texture_compressor::{Effort, Format, ImageView, Settings, encode};

use crate::{
    error::BuildError,
    models::{self, ModelPreparationMode},
    temporary::TempDir,
    trace::{ArchiveReason, BuildTrace},
};
use engine_assets::{
    Assets, ModelAlphaMode, TextureData,
    lit::{Entry, LitMap, LitTexture, SLOTS, manifest_path, payload_path},
};
use engine_files::VirtualPath;
use engine_scene::SceneObject;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::Arc,
};

pub(crate) struct Cooker {
    pub roles: BTreeMap<VirtualPath, BTreeSet<LitMap>>,
    mode: ModelPreparationMode,
    root: PathBuf,
    pub temp: Option<Arc<TempDir>>,
    tables: BTreeMap<VirtualPath, Vec<Entry>>,
    staged: BTreeMap<[u8; 32], PathBuf>,
}
impl Cooker {
    pub fn new(root: PathBuf, mode: ModelPreparationMode) -> Self {
        Self {
            roles: BTreeMap::new(),
            mode,
            root,
            temp: None,
            tables: BTreeMap::new(),
            staged: BTreeMap::new(),
        }
    }
    pub fn objects(&mut self, objects: &[SceneObject]) {
        for o in objects {
            let Some(mesh) = &o.mesh_renderer else {
                continue;
            };
            if let Some(path) = &mesh.texture {
                self.roles
                    .entry(path.clone())
                    .or_default()
                    .insert(LitMap::Base);
            }
            if let Some(lod) = &o.lod_group {
                for level in &lod.levels {
                    if let Some(path) = &level.texture
                        && let Ok(path) = VirtualPath::parse(path)
                    {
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
                        self.roles.entry(path.clone()).or_default().insert(*role);
                    }
                }
            }
        }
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
            .filter(|b| {
                LitTexture::parse(map, b)
                    .is_ok_and(|v| v.width() == t.width && v.height() == t.height)
            });
        let bytes = if let Some(b) = cached {
            b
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
            b
        };
        let hash = *blake3::hash(&bytes).as_bytes();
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
