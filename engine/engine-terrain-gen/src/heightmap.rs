use crate::{Error, Grid, RawEndian, image_size};
use std::io::Cursor;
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
    pub fn from_png(bytes: &[u8]) -> Result<Self, Error> {
        let mut decoder = png::Decoder::new_with_limits(
            Cursor::new(bytes),
            png::Limits {
                bytes: 16 * 1024 * 1024,
            },
        );
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let info = decoder.read_header_info().map_err(|e| e.to_string())?;
        let size = [info.width, info.height];
        image_size(size)?;
        if info.color_type != png::ColorType::Grayscale
            || !matches!(
                info.bit_depth,
                png::BitDepth::Eight | png::BitDepth::Sixteen
            )
        {
            return Err("heightmap: expected 8/16 bit grayscale PNG".into());
        }
        let depth = info.bit_depth;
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
fn cubic(p: [f64; 4], t: f64) -> f64 {
    p[1] + 0.5
        * t
        * (p[2] - p[0]
            + t * (2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3]
                + t * (3.0 * (p[1] - p[2]) + p[3] - p[0])))
}
