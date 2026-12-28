use crate::{BaseSettings, Error, GeneratorSettings, heightmap::cubic, range};
use serde::{Deserialize, Serialize};
use std::io::{BufReader, Read, Write};

const MAGIC: &[u8; 4] = b"RVGA";
const FORMAT_VERSION: u16 = 1;
pub const GEO_MAX_GRID_SIDE: u32 = 8192;
pub const GEO_MAX_VERTICES: usize = 16_000_000;
/// Widest line in metres.
pub const GEO_MAX_LINE_WIDTH: f32 = 60.0;
/// Sixteen height files and one OSM file.
const MAX_SOURCES: usize = 17;
const MAX_SOURCE_NAME: usize = 1024;

/// WGS84 degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

/// Contents of a `.rvegeo` file. Local coordinates are real metres from the center:
/// X points east, -Z points north. At least one of `heights` and `osm` is present.
#[derive(Clone, Debug, PartialEq)]
pub struct GeoArea {
    pub center: LatLon,
    /// Side of the square area in metres.
    pub size: f64,
    /// Imported file names without directories.
    pub sources: Vec<String>,
    pub heights: Option<HeightGrid>,
    pub osm: Option<Vec<GeoObject>>,
}

/// Row-major heights in metres covering the whole area; row zero is the northern edge.
#[derive(Clone, Debug, PartialEq)]
pub struct HeightGrid {
    /// Local X and Z of the first sample.
    pub origin: [f64; 2],
    /// Sample spacing in metres on both axes.
    pub step: f64,
    pub size: [u32; 2],
    pub heights: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum GeoClass {
    Forest,
    Scrub,
    Grass,
    Farmland,
    Water,
    Wetland,
    Sand,
    Rock,
    Urban,
    Building,
    Road,
    Track,
    Path,
    Railway,
}
impl GeoClass {
    /// All classes in file code order.
    pub const ALL: [Self; 14] = [
        Self::Forest,
        Self::Scrub,
        Self::Grass,
        Self::Farmland,
        Self::Water,
        Self::Wetland,
        Self::Sand,
        Self::Rock,
        Self::Urban,
        Self::Building,
        Self::Road,
        Self::Track,
        Self::Path,
        Self::Railway,
    ];
}

impl HeightGrid {
    /// Bicubic height at local coordinates; the edge continues outside the grid.
    pub(crate) fn sample(&self, x: f64, z: f64) -> f64 {
        let [width, height] = self.size.map(|v| i64::from(v) - 1);
        let u = ((x - self.origin[0]) / self.step).clamp(0.0, width as f64);
        let v = ((z - self.origin[1]) / self.step).clamp(0.0, height as f64);
        let ix = u.floor() as i64;
        let iz = v.floor() as i64;
        let row = |z: i64| {
            let start = z.clamp(0, height) as usize * self.size[0] as usize;
            let get = |x: i64| f64::from(self.heights[start + x.clamp(0, width) as usize]);
            cubic(
                [get(ix - 1), get(ix), get(ix + 1), get(ix + 2)],
                u - ix as f64,
            )
        };
        cubic(
            [row(iz - 1), row(iz), row(iz + 1), row(iz + 2)],
            v - iz as f64,
        )
    }
}

/// The loaded area must have everything the settings use and cover the vertices `lo..=hi`.
pub(crate) fn check_area(
    settings: &GeneratorSettings,
    area: Option<&GeoArea>,
    cell_size: f64,
    lo: [i64; 2],
    hi: [i64; 2],
) -> Result<(), Error> {
    let Some(geo) = &settings.geo else {
        return Ok(());
    };
    let area = area.ok_or("geo.path: area source required")?;
    if matches!(settings.base, BaseSettings::Geo(_)) && area.heights.is_none() {
        return Err("base.kind: the geo area has no heights".into());
    }
    if area.osm.is_none()
        && let Some(rule) = settings.area_rule()
    {
        return Err(format!("{rule}.areas: the geo area has no OSM objects"));
    }
    let mut reach = 0.0_f64;
    for axis in 0..2 {
        for v in [lo[axis], hi[axis]] {
            reach = reach.max((v as f64 * cell_size / geo.scale + geo.offset[axis]).abs());
        }
    }
    if reach > area.size * (0.5 + 1e-6) {
        return Err(format!(
            "geo.path: the terrain needs an area of {:.0} m, but the file covers {:.0} m; \
             import a larger area, reduce the grid or increase geo.scale",
            (reach * 2.0).ceil(),
            area.size.floor()
        ));
    }
    Ok(())
}

/// Points are local X and Z in metres and may lie outside the area.
#[derive(Clone, Debug, PartialEq)]
pub struct GeoObject {
    pub class: GeoClass,
    pub shape: GeoShape,
}
#[derive(Clone, Debug, PartialEq)]
pub enum GeoShape {
    /// Unclosed outer and inner rings, filled by the even-odd rule.
    Polygon(Vec<Vec<[f32; 2]>>),
    Line {
        points: Vec<[f32; 2]>,
        /// Full width in metres.
        width: f32,
        bridge: bool,
    },
}

impl GeoArea {
    pub fn validate(&self) -> Result<(), Error> {
        validate_place(self.center, self.size)?;
        if self.sources.len() > MAX_SOURCES {
            return Err(format!("sources: at most {MAX_SOURCES} names"));
        }
        for name in &self.sources {
            if name.is_empty() || name.len() > MAX_SOURCE_NAME || name.contains(['/', '\\']) {
                return Err("sources: expected file names without directories".into());
            }
        }
        if self.heights.is_none() && self.osm.is_none() {
            return Err("geo area: neither heights nor OSM objects".into());
        }
        if let Some(grid) = &self.heights {
            if grid.heights.len() != grid_len(grid.size)? {
                return Err("heights: sample count does not match size".into());
            }
            range("heights.step", grid.step, f64::MIN_POSITIVE, self.size)?;
            let half = self.size * 0.5;
            let slack = self.size * 1e-6;
            for axis in 0..2 {
                let start = grid.origin[axis];
                range("heights.origin", start, -2.0 * self.size, 2.0 * self.size)?;
                let end = start + grid.step * f64::from(grid.size[axis] - 1);
                if start > -half + slack || end < half - slack {
                    return Err("heights: grid does not cover the area".into());
                }
            }
            if grid
                .heights
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1_000_000.0)
            {
                return Err("heights: expected finite values within ±1000000 m".into());
            }
        }
        let mut total = 0;
        for object in self.osm.iter().flatten() {
            let mut check = |points: &[[f32; 2]], min| {
                add_vertices(&mut total, points.len(), min)?;
                if points
                    .iter()
                    .flatten()
                    .any(|v| !v.is_finite() || v.abs() > 10_000_000.0)
                {
                    return Err("osm.points: expected finite values within ±10000000 m".into());
                }
                Ok::<(), Error>(())
            };
            match &object.shape {
                GeoShape::Polygon(rings) => {
                    if rings.is_empty() {
                        return Err("osm: polygon without rings".into());
                    }
                    for ring in rings {
                        check(ring, 3)?;
                    }
                }
                GeoShape::Line { points, width, .. } => {
                    check(points, 2)?;
                    if !(*width > 0.0 && *width <= GEO_MAX_LINE_WIDTH) {
                        return Err(format!(
                            "osm.width: expected a positive value up to {GEO_MAX_LINE_WIDTH} m"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        self.write(bytes).map_err(|e| format!("geo area: {e}"))
    }
    fn write(&self, bytes: Vec<u8>) -> std::io::Result<Vec<u8>> {
        let mut out = zstd::stream::Encoder::new(bytes, 3)?;
        out.include_checksum(true)?;
        for v in [self.center.lat, self.center.lon, self.size] {
            out.write_all(&v.to_le_bytes())?;
        }
        out.write_all(&[self.sources.len() as u8])?;
        for name in &self.sources {
            out.write_all(&(name.len() as u16).to_le_bytes())?;
            out.write_all(name.as_bytes())?;
        }
        out.write_all(&[u8::from(self.heights.is_some())])?;
        if let Some(grid) = &self.heights {
            for v in [grid.origin[0], grid.origin[1], grid.step] {
                out.write_all(&v.to_le_bytes())?;
            }
            for v in grid.size {
                out.write_all(&v.to_le_bytes())?;
            }
            for v in &grid.heights {
                out.write_all(&v.to_le_bytes())?;
            }
        }
        out.write_all(&[u8::from(self.osm.is_some())])?;
        if let Some(objects) = &self.osm {
            out.write_all(&(objects.len() as u32).to_le_bytes())?;
            for object in objects {
                out.write_all(&[object.class as u8])?;
                match &object.shape {
                    GeoShape::Polygon(rings) => {
                        out.write_all(&[0])?;
                        out.write_all(&(rings.len() as u32).to_le_bytes())?;
                        for ring in rings {
                            write_points(&mut out, ring)?;
                        }
                    }
                    GeoShape::Line {
                        points,
                        width,
                        bridge,
                    } => {
                        out.write_all(&[1, u8::from(*bridge)])?;
                        out.write_all(&width.to_le_bytes())?;
                        write_points(&mut out, points)?;
                    }
                }
            }
        }
        out.finish()
    }

    /// Counts are checked before their storage is allocated, and nothing past the expected
    /// content is decompressed.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 6 || &bytes[..4] != MAGIC {
            return Err("geo area: not a .rvegeo file".into());
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != FORMAT_VERSION {
            return Err(format!("geo area: unsupported version {version}"));
        }
        let decoder = zstd::stream::read::Decoder::with_buffer(&bytes[6..])
            .map_err(|e| format!("geo area: {e}"))?
            .single_frame();
        let mut input = Input(BufReader::new(decoder));
        let center = LatLon {
            lat: input.f64()?,
            lon: input.f64()?,
        };
        let size = input.f64()?;
        let count = usize::from(input.u8()?);
        if count > MAX_SOURCES {
            return Err(format!("sources: at most {MAX_SOURCES} names"));
        }
        let mut sources = Vec::with_capacity(count);
        for _ in 0..count {
            let len = usize::from(u16::from_le_bytes(input.array()?));
            if len > MAX_SOURCE_NAME {
                return Err("sources: name is too long".into());
            }
            let mut name = vec![0; len];
            input.fill(&mut name)?;
            sources.push(String::from_utf8(name).map_err(|_| "sources: invalid UTF-8")?);
        }
        let heights = if input.flag()? {
            let origin = [input.f64()?, input.f64()?];
            let step = input.f64()?;
            let size = [input.u32()?, input.u32()?];
            let mut heights = Vec::with_capacity(grid_len(size)?);
            let mut row = vec![0; size[0] as usize * 4];
            for _ in 0..size[1] {
                input.fill(&mut row)?;
                heights.extend(
                    row.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b)),
                );
            }
            Some(HeightGrid {
                origin,
                step,
                size,
                heights,
            })
        } else {
            None
        };
        let osm = if input.flag()? {
            // The vertex limit also bounds the number of objects and rings.
            let count = input.u32()?;
            let mut objects = Vec::new();
            let mut total = 0;
            for _ in 0..count {
                let class = *GeoClass::ALL
                    .get(usize::from(input.u8()?))
                    .ok_or("osm: unknown class")?;
                let shape = if input.flag()? {
                    let bridge = input.flag()?;
                    let width = f32::from_le_bytes(input.array()?);
                    GeoShape::Line {
                        points: input.points(&mut total, 2)?,
                        width,
                        bridge,
                    }
                } else {
                    let count = input.u32()?;
                    if count == 0 {
                        return Err("osm: polygon without rings".into());
                    }
                    let mut rings = Vec::new();
                    for _ in 0..count {
                        rings.push(input.points(&mut total, 3)?);
                    }
                    GeoShape::Polygon(rings)
                };
                objects.push(GeoObject { class, shape });
            }
            Some(objects)
        } else {
            None
        };
        // Reading the end of the frame also verifies its checksum.
        if input
            .0
            .read(&mut [0])
            .map_err(|e| format!("geo area: {e}"))?
            != 0
            || !input.0.into_inner().finish().is_empty()
        {
            return Err("geo area: trailing data".into());
        }
        let area = Self {
            center,
            size,
            sources,
            heights,
            osm,
        };
        area.validate()?;
        Ok(area)
    }
}

/// Checks the center and side of an area before any file is read.
pub fn validate_place(center: LatLon, size: f64) -> Result<(), Error> {
    range("center.lat", center.lat, -80.0, 84.0)?;
    range("center.lon", center.lon, -180.0, 180.0)?;
    range("size", size, 1000.0, 200_000.0)
}
fn grid_len(size: [u32; 2]) -> Result<usize, Error> {
    if size.iter().any(|v| !(2..=GEO_MAX_GRID_SIDE).contains(v)) {
        return Err(format!(
            "heights.size: sides must be 2..={GEO_MAX_GRID_SIDE}"
        ));
    }
    Ok(size[0] as usize * size[1] as usize)
}
fn add_vertices(total: &mut usize, count: usize, min: usize) -> Result<(), Error> {
    if count < min {
        return Err(format!("osm: expected at least {min} points"));
    }
    *total += count;
    if *total > GEO_MAX_VERTICES {
        return Err(format!("osm: more than {GEO_MAX_VERTICES} vertices"));
    }
    Ok(())
}
fn write_points(out: &mut impl Write, points: &[[f32; 2]]) -> std::io::Result<()> {
    out.write_all(&(points.len() as u32).to_le_bytes())?;
    for v in points.iter().flatten() {
        out.write_all(&v.to_le_bytes())?;
    }
    Ok(())
}

struct Input<R>(R);
impl<R: Read> Input<R> {
    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), Error> {
        self.0
            .read_exact(buffer)
            .map_err(|e| format!("geo area: {e}"))
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut buffer = [0; N];
        self.fill(&mut buffer)?;
        Ok(buffer)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn f64(&mut self) -> Result<f64, Error> {
        Ok(f64::from_le_bytes(self.array()?))
    }
    fn flag(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("geo area: invalid flag".into()),
        }
    }
    fn points(&mut self, total: &mut usize, min: usize) -> Result<Vec<[f32; 2]>, Error> {
        let count = self.u32()? as usize;
        add_vertices(total, count, min)?;
        let mut points = Vec::with_capacity(count);
        for _ in 0..count {
            points.push([
                f32::from_le_bytes(self.array()?),
                f32::from_le_bytes(self.array()?),
            ]);
        }
        Ok(points)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(points: Vec<[f32; 2]>, width: f32) -> GeoShape {
        GeoShape::Line {
            points,
            width,
            bridge: false,
        }
    }
    fn sample() -> GeoArea {
        GeoArea {
            center: LatLon {
                lat: 43.35,
                lon: 42.45,
            },
            size: 1000.0,
            sources: vec!["высоты.tif".into(), "map.osm.pbf".into()],
            heights: Some(HeightGrid {
                origin: [-500.0, -500.0],
                step: 500.0,
                size: [3, 3],
                heights: (0..9).map(|v| v as f32 * 1.5 - 4.0).collect(),
            }),
            osm: Some(vec![
                GeoObject {
                    class: GeoClass::Forest,
                    shape: GeoShape::Polygon(vec![
                        vec![[-9e4, -9e4], [9e4, -9e4], [9e4, 9e4], [-9e4, 9e4]],
                        vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.5]],
                    ]),
                },
                GeoObject {
                    class: GeoClass::Railway,
                    shape: GeoShape::Line {
                        points: vec![[1.0, 2.0], [3.0, 4.0]],
                        width: 3.5,
                        bridge: true,
                    },
                },
            ]),
        }
    }
    /// A valid beginning without source names, followed by an arbitrary payload tail.
    fn packed(tail: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut payload = Vec::new();
        for v in [43.0f64, 42.0, 1000.0] {
            payload.extend(v.to_le_bytes());
        }
        payload.push(0);
        tail(&mut payload);
        let mut bytes = b"RVGA\x01\x00".to_vec();
        bytes.extend(zstd::encode_all(&payload[..], 3).unwrap());
        bytes
    }
    #[test]
    fn round_trips() {
        let full = sample();
        let heights = GeoArea {
            osm: None,
            ..full.clone()
        };
        let osm = GeoArea {
            heights: None,
            sources: Vec::new(),
            ..full.clone()
        };
        let empty_osm = GeoArea {
            osm: Some(Vec::new()),
            ..osm.clone()
        };
        let classes = GeoClass::ALL.map(|class| GeoObject {
            class,
            shape: line(vec![[0.0, 0.0], [1.0, 1.0]], GEO_MAX_LINE_WIDTH),
        });
        let classes = GeoArea {
            osm: Some(classes.to_vec()),
            ..osm.clone()
        };
        for area in [full, heights, osm, empty_osm, classes] {
            assert_eq!(GeoArea::decode(&area.encode().unwrap()).unwrap(), area);
        }
    }
    #[test]
    fn damaged_files_are_errors() {
        let bytes = sample().encode().unwrap();
        for len in 0..bytes.len() {
            assert!(GeoArea::decode(&bytes[..len]).is_err(), "length {len}");
        }
        for i in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[i] ^= 0x10;
            // Bits of the frame header may be unused, but content never changes silently.
            if let Ok(area) = GeoArea::decode(&damaged) {
                assert_eq!(area, sample(), "byte {i}");
            }
        }
        for extra in [&b"x"[..], &zstd::encode_all(&b"x"[..], 3).unwrap()] {
            assert!(GeoArea::decode(&[&bytes, extra].concat()).is_err());
        }
        let longer = packed(|p| p.extend([0, 1, 0, 0, 0, 0, 9]));
        assert!(GeoArea::decode(&longer).unwrap_err().contains("trailing"));
        let mut version = bytes;
        version[4] = 2;
        assert!(GeoArea::decode(&version).unwrap_err().contains("version 2"));
    }
    #[test]
    fn oversized_counts_fail_before_data_is_read() {
        for size in [[8193u32, 2], [2, u32::MAX], [1, 2]] {
            let bytes = packed(|p| {
                p.push(1);
                p.extend([0; 24]);
                p.extend(size.iter().flat_map(|v| v.to_le_bytes()));
            });
            let e = GeoArea::decode(&bytes).unwrap_err();
            assert!(e.contains("heights.size"), "{e}");
        }
        for count in [16_000_001u32, u32::MAX] {
            let bytes = packed(|p| {
                p.extend([0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
                p.extend(count.to_le_bytes());
            });
            let e = GeoArea::decode(&bytes).unwrap_err();
            assert!(e.contains("vertices"), "{e}");
        }
        // The limit covers the whole file, not one ring.
        let ring = vec![[0.0f32; 2]; GEO_MAX_VERTICES / 2 + 1];
        let area = GeoArea {
            osm: Some(vec![GeoObject {
                class: GeoClass::Water,
                shape: GeoShape::Polygon(vec![ring.clone(), ring]),
            }]),
            ..sample()
        };
        assert!(area.encode().unwrap_err().contains("vertices"));
    }
    #[test]
    fn invalid_values_are_rejected() {
        type Change = fn(&mut GeoArea);
        fn grid(a: &mut GeoArea) -> &mut HeightGrid {
            a.heights.as_mut().unwrap()
        }
        fn shape(a: &mut GeoArea) -> &mut GeoShape {
            &mut a.osm.as_mut().unwrap()[1].shape
        }
        let changes: [(&str, Change); 21] = [
            ("center.lat", |a| a.center.lat = 84.1),
            ("center.lon", |a| a.center.lon = f64::NAN),
            ("size", |a| a.size = 200_001.0),
            ("size", |a| a.size = 999.0),
            ("sources", |a| a.sources[0] = "dir/a.tif".into()),
            ("sources", |a| a.sources[0] = "C:\\a.tif".into()),
            ("sources", |a| a.sources = vec!["a".into(); 18]),
            ("neither", |a| (a.heights, a.osm) = (None, None)),
            ("heights.step", |a| grid(a).step = f64::INFINITY),
            ("cover", |a| grid(a).step = 400.0),
            ("cover", |a| grid(a).origin[1] = -400.0),
            ("count", |a| grid(a).heights.truncate(8)),
            ("heights", |a| grid(a).heights[4] = f32::NAN),
            ("heights", |a| grid(a).heights[4] = f32::MIN),
            ("at least 2", |a| *shape(a) = line(vec![[0.0; 2]], 1.0)),
            ("osm.width", |a| *shape(a) = line(vec![[0.0; 2]; 2], 0.0)),
            ("osm.width", |a| {
                *shape(a) = line(vec![[0.0; 2]; 2], f32::NAN)
            }),
            ("osm.width", |a| *shape(a) = line(vec![[0.0; 2]; 2], 60.1)),
            ("osm.width", |a| {
                *shape(a) = line(vec![[0.0; 2]; 2], f32::MAX)
            }),
            ("without rings", |a| *shape(a) = GeoShape::Polygon(vec![])),
            ("osm.points", |a| {
                *shape(a) = GeoShape::Polygon(vec![vec![[f32::INFINITY; 2]; 3]])
            }),
        ];
        for (text, change) in changes {
            let mut area = sample();
            change(&mut area);
            let e = area.encode().unwrap_err();
            assert!(e.contains(text), "{text}: {e}");
        }
    }
}
