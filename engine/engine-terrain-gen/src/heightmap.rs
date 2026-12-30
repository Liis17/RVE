use crate::{Error, Grid, RawEndian, image_size};
use std::io::{BufRead, Cursor, Seek};

const DECODER_BYTES: usize = 16 << 20;

/// Normalized samples. Source row zero is minimum global Z.
pub struct Heightmap {
    size: [u32; 2],
    samples: Vec<u16>,
}
impl Heightmap {
    pub fn from_raw(bytes: &[u8], size: [u32; 2], endian: RawEndian) -> Result<Self, Error> {
        let count = image_size(size)?;
        if bytes.len() != count * 2 {
            return Err("heightmap: invalid RAW byte length".into());
        }
        let samples = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| match endian {
                RawEndian::Little => u16::from_le_bytes([b[0], b[1]]),
                RawEndian::Big => u16::from_be_bytes([b[0], b[1]]),
            })
            .collect();
        Ok(Self { size, samples })
    }
    /// Peak additional storage for decoder metadata, its frame and the
    /// normalized u16 samples. Only the PNG header is needed for preflight.
    pub fn png_working_bytes(input: impl BufRead + Seek) -> Result<u64, Error> {
        let mut decoder = Self::decoder(input);
        Self::png_header(&mut decoder).map(|(_, _, bytes)| bytes)
    }

    fn decoder<R: BufRead + Seek>(input: R) -> png::Decoder<R> {
        let mut decoder = png::Decoder::new_with_limits(
            input,
            png::Limits {
                bytes: DECODER_BYTES,
            },
        );
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        decoder
    }

    fn png_header(
        decoder: &mut png::Decoder<impl BufRead + Seek>,
    ) -> Result<([u32; 2], png::BitDepth, u64), Error> {
        let info = decoder.read_header_info().map_err(|e| e.to_string())?;
        let size = [info.width, info.height];
        let pixels = image_size(size)? as u64;
        if info.color_type != png::ColorType::Grayscale
            || !matches!(
                info.bit_depth,
                png::BitDepth::Eight | png::BitDepth::Sixteen
            )
        {
            return Err("heightmap: expected 8/16 bit grayscale PNG".into());
        }
        let depth = info.bit_depth;
        let frame_bytes = if depth == png::BitDepth::Sixteen {
            2
        } else {
            1
        };
        let working = pixels
            .checked_mul(frame_bytes + 2)
            .and_then(|n| n.checked_add(DECODER_BYTES as u64))
            .ok_or("heightmap: decoded PNG size overflow")?;
        Ok((size, depth, working))
    }

    pub fn from_png(bytes: &[u8]) -> Result<Self, Error> {
        let mut decoder = Self::decoder(Cursor::new(bytes));
        let (size, depth, working) = Self::png_header(&mut decoder)?;
        // A source can change between preflight and loading.
        crate::budget::memory(working.into())?;
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut data = vec![
            0;
            reader
                .output_buffer_size()
                .ok_or("heightmap: invalid buffer size")?
        ];
        reader.next_frame(&mut data).map_err(|e| e.to_string())?;
        reader.finish().map_err(|e| e.to_string())?;
        if depth == png::BitDepth::Sixteen {
            Self::from_raw(&data, size, RawEndian::Big)
        } else {
            Ok(Self {
                size,
                samples: data.into_iter().map(|v| u16::from(v) * 257).collect(),
            })
        }
    }
    /// Bicubic interpolation stretched over the entire grid; clamps overshoot to [0,1].
    pub fn sample(&self, grid: Grid, x: i64, z: i64) -> Result<f64, Error> {
        grid.validate()?;
        let u = ((x as f64 - f64::from(grid.origin[0]) * 256.0)
            / (f64::from(grid.size[0]) * 256.0))
            .clamp(0.0, 1.0)
            * f64::from(self.size[0] - 1);
        let v = ((z as f64 - f64::from(grid.origin[1]) * 256.0)
            / (f64::from(grid.size[1]) * 256.0))
            .clamp(0.0, 1.0)
            * f64::from(self.size[1] - 1);
        let ix = u.floor() as i64;
        let iz = v.floor() as i64;
        let get = |x: i64, z: i64| {
            f64::from(
                self.samples[z.clamp(0, i64::from(self.size[1]) - 1) as usize
                    * self.size[0] as usize
                    + x.clamp(0, i64::from(self.size[0]) - 1) as usize],
            ) / 65535.0
        };
        let mut rows = [0.0; 4];
        for (i, row) in rows.iter_mut().enumerate() {
            let z = iz + i as i64 - 1;
            *row = cubic(
                [get(ix - 1, z), get(ix, z), get(ix + 1, z), get(ix + 2, z)],
                u - ix as f64,
            );
        }
        Ok(cubic(rows, v - iz as f64).clamp(0.0, 1.0))
    }
}
/// Catmull-Rom interpolation between `p[1]` and `p[2]`.
pub(crate) fn cubic(p: [f64; 4], t: f64) -> f64 {
    p[1] + 0.5
        * t
        * (p[2] - p[0]
            + t * (2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3]
                + t * (3.0 * (p[1] - p[2]) + p[3] - p[0])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    #[test]
    fn raw_orientation_and_validation() {
        let grid = Grid {
            origin: [-1, -1],
            size: [1, 1],
        };
        let values = [0u16, 65535, 32768, 16384];
        let le: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let be: Vec<_> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        for h in [
            Heightmap::from_raw(&le, [2, 2], RawEndian::Little).unwrap(),
            Heightmap::from_raw(&be, [2, 2], RawEndian::Big).unwrap(),
        ] {
            assert_eq!(h.sample(grid, -256, -256).unwrap(), 0.0);
            assert_eq!(h.sample(grid, 0, -256).unwrap(), 1.0);
            assert_eq!(h.sample(grid, -256, 0).unwrap(), 32768.0 / 65535.0);
            assert_eq!(h.sample(grid, 0, 0).unwrap(), 16384.0 / 65535.0);
        }
        for size in [[1, 2], [16385, 2], [2, 2]] {
            assert!(Heightmap::from_raw(&[], size, RawEndian::Little).is_err());
        }
        assert!(Heightmap::from_png(b"broken").is_err());
    }
    #[test]
    fn png_depths_and_color() {
        for depth in [png::BitDepth::Eight, png::BitDepth::Sixteen] {
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
                encoder.set_color(png::ColorType::Grayscale);
                encoder.set_depth(depth);
                let mut w = encoder.write_header().unwrap();
                let data = if depth == png::BitDepth::Eight {
                    vec![0, 255, 128, 64]
                } else {
                    vec![0, 0, 255, 255, 128, 128, 64, 64]
                };
                w.write_image_data(&data).unwrap();
            }
            let bytes_per_pixel = if depth == png::BitDepth::Eight { 3 } else { 4 };
            assert_eq!(
                Heightmap::png_working_bytes(Cursor::new(&bytes)).unwrap(),
                DECODER_BYTES as u64 + 4 * bytes_per_pixel
            );
            let h = Heightmap::from_png(&bytes).unwrap();
            let grid = Grid {
                origin: [0, 0],
                size: [1, 1],
            };
            assert_eq!(h.sample(grid, 256, 0).unwrap(), 1.0);
            assert_eq!(h.sample(grid, 0, 256).unwrap(), 128.0 / 255.0);
        }
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, 2, 2);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            e.write_header()
                .unwrap()
                .write_image_data(&[0; 12])
                .unwrap();
        }
        assert!(Heightmap::from_png(&bytes).is_err());
    }
}

#[cfg(test)]
mod image_limits_tests {
    use super::*;
    #[test]
    fn png_header_limits_precede_image_allocation() {
        for side in [1, 16385, u32::MAX] {
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, side, 2);
                encoder.set_color(png::ColorType::Grayscale);
                encoder.set_depth(png::BitDepth::Sixteen);
                let _writer = encoder.write_header().unwrap();
            }
            assert!(Heightmap::from_png(&bytes).is_err());
        }
        for len in [7, 9] {
            assert!(Heightmap::from_raw(&vec![0; len], [2, 2], RawEndian::Little).is_err());
        }
    }
}
