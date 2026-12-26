use engine_render::NormalMipChain;
use texture_compressor::{Effort, Format, ImageView, Settings, encode};

use super::terrain::{TerrainImage, resample_red, resample_rgba, terrain_normal, validate_image};
use engine_assets::{
    TextureData,
    lit::{LitMap, LitTexture, TerrainMaps, terrain_map_bytes},
};
use engine_terrain::TerrainLayer;

pub fn recipe(map: LitMap, t: &TextureData) -> blake3::Hash {
    let mut key = blake3::Hasher::new_derive_key(
        "RVE Lit KTX2 v1 mip v1 texture-compressor 0.2.4 scalar Balanced",
    );
    key.update(&[map as u8]);
    key.update(&map.vk_format().to_le_bytes());
    key.update(&t.width.to_le_bytes());
    key.update(&t.height.to_le_bytes());
    key.update(&t.rgba);
    key.finalize()
}

/// Emit one prepared map at a time. The caller discards all normal slots if bc5 is false.
pub fn prepare(
    layers: &[TerrainLayer],
    size: [u32; 2],
    mut load: impl FnMut(&str) -> Result<TextureData, String>,
    mut emit: impl FnMut(u8, LitMap, &TextureData) -> Result<(), String>,
) -> Result<TerrainMaps, String> {
    let [width, height] = size;
    terrain_map_bytes(size, layers.len(), [true; 3])?;
    let mut meta = TerrainMaps {
        size,
        bc5: true,
        layers: Vec::new(),
    };
    let count = width as usize * height as usize;
    for layer in layers {
        for (role, path) in [
            (LitMap::Base, Some(layer.albedo.as_str())),
            (LitMap::Normal, layer.normal.as_deref()),
            (LitMap::Occlusion, layer.height.as_deref()),
        ] {
            if role == LitMap::Normal && !meta.bc5 {
                // The original normal array is still a required runtime dependency.
                if let Some(p) = path {
                    load(p)?;
                }
                continue;
            }
            let rgba = if let Some(path) = path {
                let t = load(path)?;
                let image = TerrainImage {
                    size: [t.width, t.height],
                    rgba: &t.rgba,
                };
                validate_image(image)?;
                match role {
                    LitMap::Normal => terrain_normal(image, size)?,
                    LitMap::Occlusion => resample_red(image, size)?
                        .into_iter()
                        .flat_map(|r| [r, 0, 0, 255])
                        .collect(),
                    _ => resample_rgba(image, size, false)?,
                }
            } else if role == LitMap::Normal {
                [128, 128, 255, 255].repeat(count)
            } else {
                [128, 0, 0, 255].repeat(count)
            };
            if role == LitMap::Base {
                meta.layers.push((
                    layer.id,
                    layer.height.is_some(),
                    engine_render::average_srgb_rgba8(&rgba).map_err(|e| e.to_string())?,
                ));
            }
            if role == LitMap::Normal && rgba.as_chunks::<4>().0.iter().any(|p| p[2] < 128) {
                meta.bc5 = false;
                terrain_map_bytes(size, layers.len(), [true, false, true])?;
                continue;
            }
            emit(
                layer.id,
                role,
                &TextureData {
                    width,
                    height,
                    rgba,
                },
            )?;
        }
    }
    Ok(meta)
}

pub fn compress(map: LitMap, t: &TextureData) -> Result<Option<LitTexture>, String> {
    LitTexture::validate_dimensions(t.width, t.height)?;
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
    fn oversized_card_fails_before_touching_pixels_or_encoding() {
        let card = TextureData {
            width: 10240,
            height: 10240,
            rgba: Vec::new(),
        };
        let error = compress(LitMap::Base, &card).unwrap_err();
        assert!(error.contains("mip chain"));
        assert_eq!(
            LitTexture::new(LitMap::Base, 10240, 10240, vec![]).unwrap_err(),
            error
        );
        let mut header = [0; 80];
        header[20..24].copy_from_slice(&10240u32.to_le_bytes());
        header[24..28].copy_from_slice(&10240u32.to_le_bytes());
        assert_eq!(LitTexture::parse(LitMap::Base, &header).unwrap_err(), error);
    }

    #[test]
    fn negative_z_still_validates_the_following_original_normals() {
        let mut layers = [
            TerrainLayer::new(0, "a", "a.png"),
            TerrainLayer::new(1, "b", "b.png"),
        ];
        layers[0].normal = Some("negative.png".into());
        layers[1].normal = Some("damaged.png".into());
        let error = prepare(
            &layers,
            [1, 1],
            |path| {
                if path == "damaged.png" {
                    return Err(path.into());
                }
                Ok(TextureData {
                    width: 1,
                    height: 1,
                    rgba: vec![128, 128, 0, 255],
                })
            },
            |_, _, _| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error, "damaged.png");
    }

    #[test]
    fn terrain_preserves_layer_order_defaults_and_negative_z_policy() {
        let mut rock = TerrainLayer::new(14, "rock", "rock.png");
        rock.normal = Some("normal.png".into());
        rock.height = Some("height.png".into());
        let grass = TerrainLayer::new(3, "grass", "grass.png");
        let layers = [grass, rock];
        for negative in [false, true] {
            let mut slots = std::collections::HashMap::new();
            let meta = prepare(
                &layers,
                [5, 3],
                |path| {
                    let (width, height, p) = match path {
                        "normal.png" => (5, 1, [128, 128, if negative { 0 } else { 255 }, 255]),
                        "height.png" => (1, 3, [31, 127, 254, 255]),
                        _ => (1, 1, [255, 0, 0, 255]),
                    };
                    Ok(TextureData {
                        width,
                        height,
                        rgba: p.repeat((width * height) as usize),
                    })
                },
                |id, role, t| {
                    slots.insert((id, role), compress(role, t)?.unwrap());
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(meta.bc5, !negative);
            assert_eq!(
                meta.layers,
                [(3, false, [1., 0., 0., 1.]), (14, true, [1., 0., 0., 1.])]
            );
            for (id, v) in [(3, 128), (14, 31)] {
                let h = &slots[&(id, LitMap::Occlusion)];
                assert_eq!((h.width(), h.height(), h.levels().count()), (5, 3, 3));
                assert!(
                    h.rgba()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| p[0].abs_diff(v) <= 1)
                );
            }
            assert_eq!(slots.contains_key(&(14, LitMap::Normal)), !negative);
            assert!(
                slots[&(3, LitMap::Normal)]
                    .rgba()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[0].abs_diff(128) <= 1 && p[1].abs_diff(128) <= 1)
            );
        }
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
