use engine_assets::{
    TextureData,
    lit::{LitMap, LitTexture},
};
use engine_render::NormalMipChain;
use texture_compressor::{Effort, Format, ImageView, Settings, encode};

pub fn compress(map: LitMap, t: &TextureData) -> Result<Option<LitTexture>, String> {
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
            next = downsample(pixels, w as usize, h as usize, map.vk_format() == 146);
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
