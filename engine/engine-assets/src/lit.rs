//! Canonical 2D KTX2 profile shared by the packer and player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LitMap {
    Base,
    Emissive,
    Normal,
    Occlusion,
    MetallicRoughness,
}

impl LitMap {
    pub fn vk_format(self) -> u32 {
        match self {
            Self::Base | Self::Emissive => 146,
            Self::MetallicRoughness => 145,
            Self::Normal => 141,
            Self::Occlusion => 139,
        }
    }
    pub fn block(self) -> usize {
        if self == Self::Occlusion { 8 } else { 16 }
    }
}

#[derive(Clone, Debug)]
pub struct LitTexture {
    map: LitMap,
    width: u32,
    height: u32,
    data: Vec<u8>,
}

fn word(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(data[i..i + 4].try_into().unwrap())
}

impl LitTexture {
    pub fn map(&self) -> LitMap {
        self.map
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn blocks(&self) -> &[u8] {
        &self.data
    }
    pub fn levels(&self) -> impl DoubleEndedIterator<Item = (usize, usize, usize)> + '_ {
        (0..self.width.max(self.height).ilog2() + 1).map(|n| {
            let w = (self.width >> n).max(1) as usize;
            let h = (self.height >> n).max(1) as usize;
            (w, h, w.div_ceil(4) * h.div_ceil(4) * self.map.block())
        })
    }
    pub fn new(map: LitMap, width: u32, height: u32, data: Vec<u8>) -> Result<Self, String> {
        let t = Self {
            map,
            width,
            height,
            data,
        };
        if width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > super::PNG_DECODE_LIMIT as u64 / 4
            || t.levels().map(|(w, h, _)| w * h * 4).sum::<usize>() > super::PNG_DECODE_LIMIT
            || t.levels().map(|(_, _, len)| len).sum::<usize>() != t.data.len()
        {
            return Err("invalid Lit texture dimensions or size".into());
        }
        Ok(t)
    }
    // Exact header comparison also excludes aliases, overlapping ranges and unsupported metadata.
    fn header(&self, len: usize) -> Vec<u8> {
        let n = self.levels().count() as u32;
        let dfd = 80 + 24 * n;
        let bc5 = self.map == LitMap::Normal;
        let size = if bc5 { 60 } else { 44 };
        let model = match self.map {
            LitMap::Occlusion => 131,
            LitMap::Normal => 132,
            _ => 134,
        };
        let transfer = if self.map.vk_format() == 146 { 2 } else { 1 };
        let mut out = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
        for x in [
            self.map.vk_format(),
            1,
            self.width,
            self.height,
            0,
            0,
            1,
            n,
            0,
            dfd,
            size,
            dfd + size,
            20,
            0,
            0,
            0,
            0,
        ] {
            out.extend(x.to_le_bytes())
        }
        out.resize(dfd as usize, 0);
        for x in [
            size,
            0,
            2 | ((size - 4) << 16),
            model | (1 << 8) | (transfer << 16),
            0x303,
            self.map.block() as u32,
            0,
            (if model == 134 { 127 } else { 63 }) << 16,
            0,
            0,
            u32::MAX,
        ] {
            out.extend(x.to_le_bytes())
        }
        if bc5 {
            for x in [64 | (63 << 16) | (1 << 24), 0, 0, u32::MAX] {
                out.extend(x.to_le_bytes())
            }
        }
        out.extend(b"\x0e\0\0\0KTXwriter\0RVE\0\0\0");
        out.resize(out.len().next_multiple_of(self.map.block()), 0);
        let mut pos = out.len() + len;
        for (entry, (_, _, len)) in out[80..dfd as usize]
            .as_chunks_mut::<24>()
            .0
            .iter_mut()
            .zip(self.levels())
        {
            pos -= len;
            for (dst, x) in entry.as_chunks_mut::<8>().0.iter_mut().zip([pos, len, len]) {
                dst.copy_from_slice(&(x as u64).to_le_bytes())
            }
        }
        out
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.header(self.data.len());
        let mut end = self.data.len();
        for (_, _, len) in self.levels().rev() {
            out.extend_from_slice(&self.data[end - len..end]);
            end -= len
        }
        out
    }
    pub fn parse(map: LitMap, bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 80 || bytes.len() > super::PNG_DECODE_LIMIT {
            return Err("invalid KTX2 length".into());
        }
        let mut t = Self {
            map,
            width: word(bytes, 20),
            height: word(bytes, 24),
            data: Vec::new(),
        };
        if t.width == 0
            || t.height == 0
            || u64::from(t.width) * u64::from(t.height) > super::PNG_DECODE_LIMIT as u64 / 4
        {
            return Err("invalid KTX2 extent".into());
        }
        let len = t.levels().map(|(_, _, l)| l).sum::<usize>();
        if len > bytes.len()
            || t.levels().map(|(w, h, _)| w * h * 4).sum::<usize>() > super::PNG_DECODE_LIMIT
        {
            return Err("invalid KTX2 size".into());
        }
        if t.header(len) != bytes[..bytes.len() - len] {
            return Err(format!("invalid {map:?} KTX2 profile"));
        }
        let mut data = Vec::with_capacity(len);
        let mut end = bytes.len();
        for (_, _, l) in t.levels() {
            data.extend_from_slice(&bytes[end - l..end]);
            end -= l
        }
        t.data = data;

        Ok(t)
    }
    pub fn rgba(&self) -> Vec<u8> {
        let mut src = self.data.chunks_exact(self.map.block());
        let mut out = Vec::new();
        for (w, h, _) in self.levels() {
            let base = out.len();
            out.resize(base + w * h * 4, 0);
            for y in (0..h).step_by(4) {
                for x in (0..w).step_by(4) {
                    let block = src.next().unwrap();
                    let mut pixels = [0; 64];
                    let channels = match self.map {
                        LitMap::Normal => {
                            bcdec_rs::bc5(block, &mut pixels, 8, false);
                            2
                        }
                        LitMap::Occlusion => {
                            bcdec_rs::bc4(block, &mut pixels, 4, false);
                            1
                        }
                        _ => {
                            bcdec_rs::bc7(block, &mut pixels, 16);
                            4
                        }
                    };
                    for j in 0..4.min(h - y) {
                        for i in 0..4.min(w - x) {
                            let p = base + ((y + j) * w + x + i) * 4;
                            let q = (j * 4 + i) * channels;
                            out[p + 3] = 255;
                            out[p..p + channels].copy_from_slice(&pixels[q..q + channels])
                        }
                    }
                }
            }
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bc4_known_block_and_profile_bounds() {
        let t = LitTexture::new(LitMap::Occlusion, 1, 1, vec![42, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(t.rgba(), [42, 0, 0, 255]);
        let bytes = t.encode();
        assert!(LitTexture::parse(LitMap::Normal, &bytes).is_err());
        for offset in [
            0, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64, 72, 80, 88, 96, 104, 116,
            128,
        ] {
            let mut bad = bytes.clone();
            bad[offset] ^= 255;
            assert!(
                LitTexture::parse(LitMap::Occlusion, &bad).is_err(),
                "{offset}"
            );
        }
        for end in 0..bytes.len() {
            assert!(LitTexture::parse(LitMap::Occlusion, &bytes[..end]).is_err());
        }
    }
}
