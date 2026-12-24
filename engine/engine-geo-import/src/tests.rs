use super::*;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::AtomicU32;
use tiff::encoder::TiffEncoder;
use tiff::encoder::compression::{CompressionAlgorithm, Deflate, Lzw};
use tiff::tags::Tag;

pub(crate) struct Folder(pub PathBuf);
impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "rve-geo-import-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const INT: u16 = 2;
const FLOAT: u16 = 3;
#[derive(Clone, Copy)]
enum Blocks {
    Strips(u32),
    Tiles(u32, u32),
}
/// A GeoTIFF described independently of the reader; heights are written as `format`/`bits`.
#[derive(Clone)]
struct Geo {
    size: [u32; 2],
    heights: Vec<f64>,
    format: u16,
    bits: u16,
    blocks: Blocks,
    compression: u16,
    predictor: u16,
    epsg: u16,
    point: bool,
    /// Raster column and row, then projected X and Y.
    tie: [f64; 4],
    scale: [f64; 2],
    transform: bool,
    nodata: Option<&'static str>,
    metadata: Option<&'static str>,
    extra_keys: Vec<[u16; 4]>,
    /// Most entries written to the lists of block offsets and byte counts.
    entries: [usize; 2],
}
impl Geo {
    fn new(size: [u32; 2], height: impl Fn(u32, u32) -> f64) -> Self {
        Self {
            size,
            heights: (0..size[1])
                .flat_map(|y| (0..size[0]).map(move |x| (x, y)))
                .map(|(x, y)| height(x, y))
                .collect(),
            format: FLOAT,
            bits: 64,
            blocks: Blocks::Strips(7),
            compression: 1,
            predictor: 1,
            epsg: 32638,
            point: true,
            tie: [0.0; 4],
            scale: [30.0; 2],
            transform: false,
            nodata: None,
            metadata: None,
            extra_keys: Vec::new(),
            entries: [usize::MAX; 2],
        }
    }
    /// UTM raster of 30 m samples around the center used by `request`.
    fn local(height: impl Fn(u32, u32) -> f64) -> Self {
        Self {
            tie: [0.0, 0.0, UTM[0] - 1200.0, UTM[1] + 1200.0],
            ..Self::new([81, 81], height)
        }
    }
    fn typed(mut self, format: u16, bits: u16) -> Self {
        (self.format, self.bits) = (format, bits);
        self
    }
    fn sample_bytes(&self, v: f64) -> Vec<u8> {
        match (self.format, self.bits) {
            (1, 16) => (v as u16).to_le_bytes().to_vec(),
            (1, 32) => (v as u32).to_le_bytes().to_vec(),
            (2, 16) => (v as i16).to_le_bytes().to_vec(),
            (2, 32) => (v as i32).to_le_bytes().to_vec(),
            (3, 32) => (v as f32).to_le_bytes().to_vec(),
            _ => v.to_le_bytes().to_vec(),
        }
    }
    fn block(&self, [bx, by]: [u32; 2], [w, h]: [u32; 2]) -> Vec<u8> {
        let mut out = Vec::new();
        let bytes = usize::from(self.bits / 8);
        for y in by * h..by * h + h {
            if matches!(self.blocks, Blocks::Strips(_)) && y >= self.size[1] {
                break;
            }
            let mut row = Vec::new();
            for x in bx * w..bx * w + w {
                // Tiles are padded beyond the image.
                let v = if x < self.size[0] && y < self.size[1] {
                    self.heights[(y * self.size[0] + x) as usize]
                } else {
                    7777.0
                };
                row.extend(self.sample_bytes(v));
            }
            match self.predictor {
                2 => {
                    for i in (bytes..row.len()).step_by(bytes).rev() {
                        let mut borrow = 0;
                        for b in 0..bytes {
                            let v = i32::from(row[i + b]) - i32::from(row[i + b - bytes]) - borrow;
                            borrow = i32::from(v < 0);
                            row[i + b] = v as u8;
                        }
                    }
                }
                3 => {
                    let count = row.len() / bytes;
                    let mut planes = vec![0; row.len()];
                    for i in 0..count {
                        for b in 0..bytes {
                            planes[(bytes - 1 - b) * count + i] = row[i * bytes + b];
                        }
                    }
                    for i in (1..planes.len()).rev() {
                        planes[i] = planes[i].wrapping_sub(planes[i - 1]);
                    }
                    row = planes;
                }
                _ => {}
            }
            out.extend(row);
        }
        out
    }
    fn encode(&self) -> Vec<u8> {
        self.encode_with(|_, _| {})
    }
    /// `change` may damage compressed blocks by index.
    fn encode_with(&self, change: impl Fn(usize, &mut Vec<u8>)) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut encoder = TiffEncoder::new(&mut out).unwrap();
        let mut dir = encoder.image_directory().unwrap();
        let block = match self.blocks {
            Blocks::Strips(rows) => [self.size[0], rows],
            Blocks::Tiles(w, h) => [w, h],
        };
        let (mut offsets, mut counts) = (Vec::new(), Vec::new());
        for by in 0..self.size[1].div_ceil(block[1]) {
            for bx in 0..self.size[0].div_ceil(block[0]) {
                let raw = self.block([bx, by], block);
                let mut data = Vec::new();
                match self.compression {
                    5 => drop(Lzw.write_to(&mut data, &raw).unwrap()),
                    8 => drop(Deflate::default().write_to(&mut data, &raw).unwrap()),
                    _ => data = raw,
                }
                change(offsets.len(), &mut data);
                offsets.push(dir.write_data(&data[..]).unwrap() as u32);
                counts.push(data.len() as u32);
            }
        }
        dir.write_tag(Tag::ImageWidth, self.size[0]).unwrap();
        dir.write_tag(Tag::ImageLength, self.size[1]).unwrap();
        dir.write_tag(Tag::BitsPerSample, self.bits).unwrap();
        dir.write_tag(Tag::Compression, self.compression).unwrap();
        dir.write_tag(Tag::PhotometricInterpretation, 1u16).unwrap();
        dir.write_tag(Tag::SamplesPerPixel, 1u16).unwrap();
        dir.write_tag(Tag::SampleFormat, self.format).unwrap();
        dir.write_tag(Tag::Predictor, self.predictor).unwrap();
        let (offset_tag, count_tag) = match self.blocks {
            Blocks::Strips(rows) => {
                dir.write_tag(Tag::RowsPerStrip, rows).unwrap();
                (Tag::StripOffsets, Tag::StripByteCounts)
            }
            Blocks::Tiles(w, h) => {
                dir.write_tag(Tag::TileWidth, w).unwrap();
                dir.write_tag(Tag::TileLength, h).unwrap();
                (Tag::TileOffsets, Tag::TileByteCounts)
            }
        };
        offsets.truncate(self.entries[0]);
        counts.truncate(self.entries[1]);
        dir.write_tag(offset_tag, &offsets[..]).unwrap();
        dir.write_tag(count_tag, &counts[..]).unwrap();
        let [i, j, x, y] = self.tie;
        let [sx, sy] = self.scale;
        if self.transform {
            let (x, y) = (x - i * sx, y + j * sy);
            let m = [
                sx, 0.0, 0.0, x, 0.0, -sy, 0.0, y, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ];
            dir.write_tag(Tag::ModelTransformationTag, &m[..]).unwrap();
        } else {
            dir.write_tag(Tag::ModelPixelScaleTag, &[sx, sy, 0.0][..])
                .unwrap();
            dir.write_tag(Tag::ModelTiepointTag, &[i, j, 0.0, x, y, 0.0][..])
                .unwrap();
        }
        let geographic = matches!(self.epsg, 4000..=4999);
        let mut keys = vec![
            [1024, 0, 1, if geographic { 2 } else { 1 }],
            [1025, 0, 1, if self.point { 2 } else { 1 }],
            [if geographic { 2048 } else { 3072 }, 0, 1, self.epsg],
        ];
        keys.extend(&self.extra_keys);
        keys.insert(0, [1, 1, 0, keys.len() as u16]);
        dir.write_tag(Tag::GeoKeyDirectoryTag, keys.as_flattened())
            .unwrap();
        if let Some(text) = self.nodata {
            dir.write_tag(Tag::GdalNodata, text).unwrap();
        }
        if let Some(text) = self.metadata {
            dir.write_tag(Tag::Unknown(42112), text).unwrap();
        }
        dir.finish().unwrap();
        out.into_inner()
    }
}

pub(crate) const CENTER: LatLon = LatLon {
    lat: 43.35,
    lon: 42.45,
};
/// `CENTER` in EPSG:32638 by PROJ 9.8.1.
const UTM: [f64; 2] = [293333.2859, 4802840.9330];

fn request(files: &[PathBuf]) -> ImportRequest {
    ImportRequest {
        heights: files.to_vec(),
        osm: None,
        center: CENTER,
        size: 1000.0,
    }
}
fn run(request: &ImportRequest) -> Result<Import, Error> {
    import(request, 3, |_| {}, &AtomicBool::new(false))
}
fn import_one(geo: &Geo) -> Result<Import, Error> {
    let folder = Folder::new();
    run(&request(&[folder.file("a.tif", &geo.encode())]))
}
pub(crate) fn grid(import: &Import) -> &HeightGrid {
    import.area.heights.as_ref().unwrap()
}
/// Northwest, northeast, southwest and southeast corners.
fn corners(import: &Import) -> [f64; 4] {
    let grid = grid(import);
    let side = grid.size[0] as usize;
    [0, side - 1, side * (side - 1), side * side - 1].map(|i| f64::from(grid.heights[i]))
}
fn close(a: f64, b: f64, tolerance: f64) -> bool {
    (a - b).abs() <= tolerance
}

/// Rasters whose height is their own projected X or Y in metres, so an imported height tells
/// which projected point it was read from. The expected points were computed by PROJ 9.8.1
/// (pyproj), a separate implementation: local offsets of ±10 km go through
/// `+proj=tmerc +lat_0 +lon_0 +k=1 +ellps=WGS84` inverted, then into the EPSG system
/// (the WGS84 zone of the same number for ETRS89 and NAD83).
#[test]
fn control_points_of_every_projection() {
    type Case = (u16, f64, f64, [[f64; 2]; 4]);
    let cases: [Case; 6] = [
        (
            4326,
            43.35,
            42.45,
            [
                [42.326477334, 43.439941935],
                [42.573522666, 43.439941935],
                [42.326841859, 43.259923634],
                [42.573158141, 43.259923634],
            ],
        ),
        (
            3857,
            43.35,
            42.45,
            [
                [4711761.9039, 5379177.0484],
                [4739262.8644, 5379177.0484],
                [4711802.4827, 5351618.9308],
                [4739222.2857, 5351618.9308],
            ],
        ),
        (
            32638,
            43.35,
            42.45,
            [
                [283642.3443, 4813143.6349],
                [303635.4495, 4812531.3987],
                [283031.06, 4793149.4521],
                [303024.2899, 4792539.2464],
            ],
        ),
        (
            25833,
            69.6,
            18.9,
            [
                [641012.695, 7735446.8741],
                [660969.5266, 7736722.8068],
                [642287.7993, 7715490.6841],
                [662244.82, 7716765.145],
            ],
        ),
        (
            32734,
            -33.9,
            18.4,
            [
                [249330.002, 6255635.2869],
                [269329.9005, 6256140.6423],
                [249836.6031, 6235634.264],
                [269836.381, 6236141.9886],
            ],
        ),
        (
            26919,
            44.27,
            -71.3,
            [
                [306720.5723, 4914711.3142],
                [326712.954, 4914149.8995],
                [306160.0076, 4894717.98],
                [326152.4909, 4894158.3687],
            ],
        ),
    ];
    let folder = Folder::new();
    for (epsg, lat, lon, expected) in cases {
        // A degree is up to 111.4 km, so this scale never hides an error.
        let (step, metres) = if epsg == 4326 {
            (0.002, 111_400.0)
        } else {
            (200.0, 1.0)
        };
        let limit = |axis: usize, f: fn(f64, f64) -> f64| {
            expected.iter().map(|p| p[axis]).reduce(f).unwrap()
        };
        let origin = [
            limit(0, f64::min) - 3.3 * step,
            limit(1, f64::max) + 2.6 * step,
        ];
        let size = [
            ((limit(0, f64::max) - origin[0]) / step) as u32 + 4,
            ((origin[1] - limit(1, f64::min)) / step) as u32 + 4,
        ];
        for axis in 0..2 {
            let geo = Geo {
                epsg,
                tie: [0.0, 0.0, origin[0], origin[1]],
                scale: [step; 2],
                ..Geo::new(size, |x, y| f64::from([x, y][axis]) * step * metres)
            };
            let result = run(&ImportRequest {
                heights: vec![folder.file("ramp.tif", &geo.encode())],
                osm: None,
                center: LatLon { lat, lon },
                size: 20_000.0,
            })
            .unwrap();
            assert_eq!(result.report.filled_percent, 0.0);
            for (height, point) in corners(&result).into_iter().zip(expected) {
                let distance = (point[axis] - origin[axis]).abs() * metres;
                assert!(
                    close(height, distance, 0.1),
                    "EPSG:{epsg} axis {axis}: {height} instead of {distance}"
                );
            }
        }
    }
}

/// Expected longitudes come from the same PROJ pipeline as the control points.
#[test]
fn antimeridian_tiles_join_without_a_step() {
    let folder = Folder::new();
    let step = 0.001;
    // Longitude from 179.8 in metres; the second tile continues the first one at -180.
    let tile = |first: u32, west: f64| Geo {
        epsg: 4326,
        tie: [0.0, 0.0, west, -16.7],
        scale: [step; 2],
        ..Geo::new([200, 201], |x, _| f64::from(first + x) * step * 111_400.0)
    };
    let files = [
        folder.file("e.tif", &tile(0, 179.8).encode()),
        folder.file("w.tif", &tile(200, -180.0).encode()),
    ];
    for lon in [179.98, -179.98] {
        let result = run(&ImportRequest {
            heights: files.to_vec(),
            osm: None,
            center: LatLon { lat: -16.8, lon },
            size: 20_000.0,
        })
        .unwrap();
        let grid = grid(&result);
        let side = grid.size[0] as usize;
        for row in grid.heights.chunks(side) {
            let mean = (row[side - 1] - row[0]) / (side - 1) as f32;
            for pair in row.windows(2) {
                assert!((pair[1] - pair[0] - mean).abs() < 0.5, "{pair:?} {mean}");
            }
        }
        if lon > 0.0 {
            let expected = [179.886234027, 180.073765973, 179.886145239, 180.073854761];
            for (height, lon) in corners(&result).into_iter().zip(expected) {
                assert!(close(height, (lon - 179.8) * 111_400.0, 0.1), "{height}");
            }
        }
    }
    let extent = inspect(&files).unwrap();
    assert!(close(extent.min.lon, 179.7995, 1e-9));
    assert!(close(extent.max.lon, 180.1995, 1e-9));
    assert!(close(extent.center.lon, 179.9995, 1e-9));
    assert!(close(extent.center.lat, -16.8, 1e-9));
}

#[test]
fn raster_placement() {
    let point = Geo::local(|x, y| f64::from(x) * 10.0 + f64::from(y) * 1000.0);
    let base = corners(&import_one(&point).unwrap());
    // Pixel (0, 0) of an area raster is centered half a pixel right of and below the tiepoint,
    // so every height is taken half a sample earlier.
    let area = Geo {
        point: false,
        ..point.clone()
    };
    for (a, b) in corners(&import_one(&area).unwrap()).into_iter().zip(base) {
        assert!(close(a, b - 505.0, 0.01), "{a} {b}");
    }
    let moved = Geo {
        tie: [
            12.0,
            5.0,
            point.tie[2] + 12.0 * 30.0,
            point.tie[3] - 5.0 * 30.0,
        ],
        ..point.clone()
    };
    let transform = Geo {
        transform: true,
        ..moved.clone()
    };
    for geo in [moved, transform] {
        for (a, b) in corners(&import_one(&geo).unwrap()).into_iter().zip(base) {
            assert!(close(a, b, 0.01), "{a} {b}");
        }
    }
}

#[test]
fn encodings_give_equal_heights() {
    let height = |x: u32, y: u32| f64::from((x * 37 + y * y * 11) % 3000);
    let plain = import_one(&Geo::local(height)).unwrap();
    for blocks in [
        Blocks::Strips(1),
        Blocks::Strips(81),
        Blocks::Tiles(16, 32),
        Blocks::Tiles(128, 128),
    ] {
        for compression in [1, 5, 8] {
            for (format, bits) in [(1, 16), (2, 16), (1, 32), (2, 32), (3, 32), (3, 64)] {
                for predictor in [1, 2, 3] {
                    if predictor == 3 && format != FLOAT {
                        continue;
                    }
                    let geo = Geo {
                        blocks,
                        compression,
                        predictor,
                        ..Geo::local(height).typed(format, bits)
                    };
                    assert_eq!(
                        import_one(&geo).unwrap(),
                        plain,
                        "compression {compression}, predictor {predictor}, {format}/{bits}"
                    );
                }
            }
        }
    }
}

#[test]
fn mosaic_of_different_resolution() {
    let folder = Folder::new();
    // The height is a plane over projected coordinates, so any correct mix reproduces it.
    let plane = |x: f64, y: f64| x * 0.5 + y * 0.25;
    let raster = |west: f64, step: f64, side: u32, offset: f64| Geo {
        tie: [0.0, 0.0, UTM[0] + west, UTM[1] + 900.0],
        scale: [step; 2],
        ..Geo::new([side; 2], |x, y| {
            offset + plane(west + f64::from(x) * step, 900.0 - f64::from(y) * step)
        })
    };
    let coarse = folder.file("coarse.tif", &raster(-900.0, 60.0, 31, 0.0).encode());
    let fine = folder.file("fine.tif", &raster(0.0, 10.0, 181, 0.0).encode());
    let flat = run(&request(std::slice::from_ref(&coarse))).unwrap();
    assert!(close(grid(&flat).step, 1000.0 / 17.0, 1e-9));
    for files in [[&coarse, &fine], [&fine, &coarse]] {
        let result = run(&request(&files.map(Clone::clone))).unwrap();
        assert!(close(grid(&result).step, 10.0, 0.15));
        assert_eq!(result.report.filled_percent, 0.0);
        for (a, b) in corners(&result).into_iter().zip(corners(&flat)) {
            assert!(close(a, b, 0.01));
        }
        let side = grid(&result).size[0] as usize;
        for row in grid(&result).heights.chunks(side) {
            for v in row.windows(3) {
                assert!((v[0] - 2.0 * v[1] + v[2]).abs() < 0.01, "{v:?}");
            }
        }
    }
    // The order of files decides where both have data.
    let high = folder.file("high.tif", &raster(0.0, 10.0, 181, 500.0).encode());
    let first = corners(&run(&request(&[high.clone(), coarse.clone()])).unwrap());
    let last = corners(&run(&request(&[coarse, high])).unwrap());
    assert!(close(first[1], last[1] + 500.0, 0.01));
    assert!(close(first[0], last[0], 0.01));
}

#[test]
fn missing_data_values() {
    // One missing sample near the center of an otherwise flat raster.
    let with = |value: f64, format, bits, nodata| {
        let geo = Geo {
            nodata,
            ..Geo::local(|x, y| if (x, y) == (40, 40) { value } else { 100.0 }).typed(format, bits)
        };
        import_one(&geo).unwrap()
    };
    let missing = [
        with(-32768.0, INT, 16, None),
        with(-9999.0, INT, 16, Some("-9999")),
        with(-9999.0, INT, 32, Some(" -9999.0 ")),
        with(65535.0, 1, 16, Some("65535")),
        with(4294967295.0, 1, 32, Some("4294967295")),
        with(f64::NAN, FLOAT, 32, None),
        with(f64::INFINITY, FLOAT, 64, Some("-1")),
        with(f64::NAN, FLOAT, 32, Some("nan")),
        with(
            f64::from(f32::MIN),
            FLOAT,
            32,
            Some("-3.4028234663852886e+38"),
        ),
        with(-9999.9, FLOAT, 64, Some("-9999.9")),
    ];
    for (i, result) in missing.iter().enumerate() {
        assert!(result.report.filled_percent > 0.0, "case {i}");
        assert!(result.report.filled_percent < 0.2, "case {i}");
        assert!(
            grid(result)
                .heights
                .iter()
                .all(|v| (v - 100.0).abs() < 1e-3),
            "case {i}"
        );
    }
    // A tag replaces the built-in value, and other types have none.
    for result in [
        with(-32768.0, INT, 16, Some("-9999")),
        with(-32768.0, INT, 32, None),
        with(-32768.0, FLOAT, 32, None),
    ] {
        assert_eq!(result.report.filled_percent, 0.0);
        assert!(grid(&result).heights.iter().any(|v| *v < -1000.0));
    }
}

#[test]
fn holes_follow_their_neighbours_or_the_next_file() {
    let folder = Folder::new();
    let slope = |x: u32| f64::from(x) * 30.0;
    let hole = Geo::local(|x, y| {
        if x.abs_diff(40) < 6 && y.abs_diff(40) < 6 {
            f64::NAN
        } else {
            slope(x)
        }
    });
    let whole = folder.file("whole.tif", &Geo::local(|x, _| slope(x)).encode());
    let hole = folder.file("hole.tif", &hole.encode());
    let expected = run(&request(std::slice::from_ref(&whole))).unwrap();
    let filled = run(&request(std::slice::from_ref(&hole))).unwrap();
    // 11 x 11 of the 35 x 35 grid samples.
    assert!(close(filled.report.filled_percent, 121.0 / 12.25, 0.5));
    for (a, b) in grid(&filled).heights.iter().zip(&grid(&expected).heights) {
        assert!((a - b).abs() < 60.0, "{a} {b}");
    }
    let both = run(&request(&[hole, whole])).unwrap();
    assert_eq!(both.report.filled_percent, 0.0);
    for (a, b) in grid(&both).heights.iter().zip(&grid(&expected).heights) {
        assert!((a - b).abs() < 0.01, "{a} {b}");
    }

    let e = import_one(&Geo::local(|_, _| f64::NAN)).unwrap_err();
    assert!(e.contains("no height data"), "{e}");
    let mut far = Geo::local(|_, _| 0.0);
    far.tie[2] += 50_000.0;
    let e = import_one(&far).unwrap_err();
    assert!(e.contains("do not cover"), "{e}");
}

#[test]
fn omitted_blocks_are_missing_or_zero() {
    for (nodata, filled) in [(Some("-9999"), true), (None, false)] {
        let geo = Geo {
            blocks: Blocks::Tiles(16, 16),
            compression: 8,
            nodata,
            ..Geo::local(|_, _| 50.0)
        };
        let folder = Folder::new();
        // Tile 14 of 6 x 6 holds the center.
        let bytes = geo.encode_with(|i, data| {
            if i == 14 {
                data.clear();
            }
        });
        let result = run(&request(&[folder.file("a.tif", &bytes)])).unwrap();
        assert_eq!(result.report.filled_percent > 0.0, filled);
        let zero = grid(&result).heights.contains(&0.0);
        assert_eq!(zero, !filled);
    }
}

#[test]
fn only_blocks_under_the_area_are_decoded() {
    let folder = Folder::new();
    let geo = Geo {
        blocks: Blocks::Tiles(16, 16),
        compression: 8,
        ..Geo::local(|x, _| f64::from(x))
    };
    let damage = |block| {
        geo.encode_with(move |i, data| {
            if i == block {
                data.fill(0xff);
            }
        })
    };
    // Tiles 0 and 35 are corners of the raster outside the area, tile 14 is at the center.
    for block in [0, 35] {
        run(&request(&[folder.file("a.tif", &damage(block))])).unwrap();
    }
    let e = run(&request(&[folder.file("a.tif", &damage(14))])).unwrap_err();
    assert!(e.contains("a.tif: block 14"), "{e}");
}

#[test]
fn unsupported_files_are_explained() {
    let local = || Geo::local(|_, _| 1.0);
    let cases = [
        (
            Geo {
                epsg: 2154,
                ..local()
            },
            "EPSG:2154; convert it with: gdalwarp -t_srs EPSG:4326",
        ),
        (
            Geo {
                epsg: 32767,
                ..local()
            },
            "gdalwarp -t_srs EPSG:4326",
        ),
        (
            Geo {
                extra_keys: vec![[3076, 0, 1, 9003]],
                ..local()
            },
            "unsupported units",
        ),
        (
            Geo {
                extra_keys: vec![[4099, 0, 1, 9002]],
                ..local()
            },
            "must be in metres",
        ),
        (
            Geo {
                extra_keys: vec![[4096, 0, 1, 6360]],
                ..local()
            },
            "must be in metres",
        ),
        (
            Geo {
                metadata: Some(
                    "<GDALMetadata><Item name=\"UNITTYPE\" sample=\"0\" role=\"unittype\">ft</Item></GDALMetadata>",
                ),
                ..local()
            },
            "must be in metres, found \"ft\"",
        ),
        (
            Geo {
                metadata: Some("<Item name=\"SCALE\" sample=\"0\" role=\"scale\">0.1</Item>"),
                ..local()
            },
            "band scale",
        ),
        (
            Geo {
                scale: [0.0, 30.0],
                ..local()
            },
            "invalid georeferencing",
        ),
        (
            Geo {
                nodata: Some("none"),
                ..local()
            },
            "GDAL_NODATA",
        ),
        (
            Geo {
                compression: 50000,
                ..local()
            },
            "unsupported compression",
        ),
        (local().typed(3, 16), "expected 16/32 bit integer"),
    ];
    for (geo, text) in cases {
        let e = import_one(&geo).unwrap_err();
        assert!(e.starts_with("a.tif: ") && e.contains(text), "{e}");
    }
    let metres = Geo {
        metadata: Some(
            "<Item role=\"unittype\">m</Item><Item role=\"scale\">1</Item><Item role=\"offset\">0</Item>",
        ),
        extra_keys: vec![[3076, 0, 1, 9001], [4096, 0, 1, 5773], [4099, 0, 1, 9001]],
        ..local()
    };
    import_one(&metres).unwrap();

    let folder = Folder::new();
    let a = folder.file("a.tif", &local().encode());
    let other = Geo {
        epsg: 32637,
        ..local()
    };
    let b = folder.file("b.tif", &other.encode());
    let e = run(&request(&[a.clone(), b])).unwrap_err();
    assert!(e.contains("EPSG:32637") && e.contains("EPSG:32638"), "{e}");
    assert!(run(&request(&[])).is_err());
    assert!(run(&request(&vec![a.clone(); 17])).is_err());
    assert!(run(&request(&[folder.0.join("absent.tif")])).is_err());
    for (lat, size) in [(84.5, 1000.0), (43.0, 500.0), (43.0, 200_001.0)] {
        let bad = ImportRequest {
            center: LatLon { lat, lon: 42.0 },
            size,
            heights: vec![a.clone()],
            osm: None,
        };
        assert!(run(&bad).is_err());
    }
}

/// Opens the file and decodes every block like an import would.
fn read_all(path: &Path) -> Result<(), Error> {
    let mut raster = Raster::open(path)?;
    let all = raster.blocks_in([0.0; 2], [1e9; 2]);
    for block in all.into_iter().take(100) {
        raster.load(block)?;
        raster.retain(&[]);
    }
    Ok(())
}

#[test]
fn damaged_files_are_errors_without_panics() {
    let folder = Folder::new();
    let geo = Geo {
        compression: 8,
        predictor: 3,
        blocks: Blocks::Tiles(16, 16),
        nodata: Some("-9999"),
        ..Geo::new([20, 20], |x, y| f64::from(x * y))
    };
    let bytes = geo.encode();
    read_all(&folder.file("whole.tif", &bytes)).unwrap();
    for len in 0..bytes.len() {
        let result = read_all(&folder.file("cut.tif", &bytes[..len]));
        assert!(result.is_err(), "length {len}");
    }
    for i in 0..bytes.len() {
        for bits in [0x01, 0x80, 0xff] {
            let mut damaged = bytes.clone();
            damaged[i] ^= bits;
            let _ = read_all(&folder.file("damaged.tif", &damaged));
        }
    }
}

#[test]
fn hostile_headers_are_errors() {
    fn file(tags: &[(Tag, u32)], doubles: &[(Tag, &[f64])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut encoder = TiffEncoder::new(&mut out).unwrap();
        let mut dir = encoder.image_directory().unwrap();
        for (tag, value) in [
            (Tag::BitsPerSample, 32),
            (Tag::SampleFormat, 3),
            (Tag::PhotometricInterpretation, 1),
            (Tag::Compression, 8),
            (Tag::Predictor, 3),
        ] {
            dir.write_tag(tag, value as u16).unwrap();
        }
        for (tag, value) in tags {
            dir.write_tag(*tag, *value).unwrap();
        }
        for (tag, value) in doubles {
            dir.write_tag(*tag, *value).unwrap();
        }
        let keys = [1u16, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 32638];
        dir.write_tag(Tag::GeoKeyDirectoryTag, &keys[..]).unwrap();
        dir.finish().unwrap();
        out.into_inner()
    }
    let place: &[(Tag, &[f64])] = &[
        (Tag::ModelPixelScaleTag, &[0.01, 0.01, 0.0]),
        (Tag::ModelTiepointTag, &[0.0, 0.0, 0.0, 3e5, 4.8e6, 0.0]),
    ];
    let folder = Folder::new();
    let max = u32::MAX;
    let strip = [(Tag::StripOffsets, 8), (Tag::StripByteCounts, 100)];
    let tile = [(Tag::TileOffsets, 8), (Tag::TileByteCounts, 100)];
    let cases = [
        // One strip of a gigantic image.
        [
            &strip[..],
            &[(Tag::ImageWidth, max), (Tag::ImageLength, max)],
        ]
        .concat(),
        // A tile far larger than its small image.
        [
            &tile[..],
            &[
                (Tag::ImageWidth, 4),
                (Tag::ImageLength, 4),
                (Tag::TileWidth, max),
                (Tag::TileLength, max),
            ],
        ]
        .concat(),
        // The product of strips and planes overflows inside the decoder.
        [
            &strip[..],
            &[
                (Tag::ImageWidth, 4),
                (Tag::ImageLength, max),
                (Tag::RowsPerStrip, 1),
                (Tag::SamplesPerPixel, 65535),
                (Tag::PlanarConfiguration, 2),
            ],
        ]
        .concat(),
        // Compressed length beyond the limit and the file.
        vec![
            (Tag::ImageWidth, 4),
            (Tag::ImageLength, 4),
            (Tag::StripOffsets, 8),
            (Tag::StripByteCounts, max),
        ],
        // Zero size.
        [&strip[..], &[(Tag::ImageWidth, 0), (Tag::ImageLength, 4)]].concat(),
    ];
    for (i, tags) in cases.iter().enumerate() {
        let path = folder.file("a.tif", &file(tags, place));
        assert!(read_all(&path).is_err(), "case {i}");
    }
    let small = [&strip[..], &[(Tag::ImageWidth, 4), (Tag::ImageLength, 4)]].concat();
    let rotated = [
        1.0, 0.5, 0.0, 3e5, 0.5, -1.0, 0.0, 4.8e6, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let nan = [0.0, 0.0, 0.0, f64::NAN, 4.8e6, 0.0];
    type Placement<'a> = (&'a [(Tag, &'a [f64])], &'a str);
    let placements: [Placement; 4] = [
        (&[], "no georeferencing"),
        (&place[..1], "no georeferencing"),
        (&[(Tag::ModelTransformationTag, &rotated)], "rotated"),
        (
            &[place[0], (Tag::ModelTiepointTag, &nan)],
            "invalid georeferencing",
        ),
    ];
    for (doubles, text) in placements {
        let e = inspect(&[folder.file("a.tif", &file(&small, doubles))]).unwrap_err();
        assert!(e.contains(text), "{e}");
    }
}

/// The image has 12 strips or 36 tiles, and the area needs blocks in its middle.
#[test]
fn short_block_lists_are_errors() {
    const ALL: usize = usize::MAX;
    for blocks in [Blocks::Strips(7), Blocks::Tiles(16, 16)] {
        for entries in [[ALL, 1], [ALL, 3], [1, 1], [3, 3], [3, ALL]] {
            let geo = Geo {
                blocks,
                entries,
                ..Geo::local(|_, _| 1.0)
            };
            assert!(import_one(&geo).is_err(), "{entries:?}");
        }
    }
}

#[test]
fn coarse_grids_average_their_sources() {
    assert_eq!(resolution(1000.0, 30.0).unwrap(), (34, 1));
    assert_eq!(resolution(8191.0, 1.0).unwrap(), (8191, 1));
    assert_eq!(resolution(8192.0, 1.0).unwrap(), (8191, 2));
    assert_eq!(resolution(200_000.0, 10.0).unwrap(), (8191, 3));
    assert!(resolution(200_000.0, 0.01).is_err());

    let folder = Folder::new();
    // Alternating columns average to 5 when a cell covers four of them.
    let geo = Geo::local(|x, _| f64::from(x % 2) * 10.0);
    let mut rasters = open(&[folder.file("a.tif", &geo.encode())]).unwrap();
    let map = Mapping {
        local: Local::new(CENTER),
        crs: rasters[0].crs,
    };
    let cancel = AtomicBool::new(false);
    load(&mut rasters, map, 500.0, [-500.0, 500.0], &cancel).unwrap();
    for x in [-200.0, -7.0, 0.0, 11.0, 130.0] {
        let one = average(&rasters, map, [x, 0.0], 120.0, 1).unwrap();
        let mean = average(&rasters, map, [x, 0.0], 120.0, 16).unwrap();
        assert!((0.0..=10.0).contains(&one));
        assert!(close(mean, 5.0, 0.1), "{mean}");
    }
}

#[test]
fn progress_cancellation_and_result() {
    let folder = Folder::new();
    // A finer raster gives the grid several bands.
    let geo = Geo {
        tie: [0.0, 0.0, UTM[0] - 600.0, UTM[1] + 600.0],
        scale: [5.0; 2],
        ..Geo::new([241, 241], |x, y| f64::from(x + y))
    };
    let request = request(&[folder.file("высоты.tif", &geo.encode())]);
    let cancel = AtomicBool::new(false);
    let mut steps = Vec::new();
    let result = import(&request, 1, |p| steps.push(p), &cancel).unwrap();
    assert!(steps.len() > 3);
    assert!(steps.is_sorted());
    assert_eq!(steps.last(), Some(&1.0));
    assert_eq!(
        run(&request).unwrap(),
        result,
        "thread count changes heights"
    );
    assert_eq!(result.area.sources, ["высоты.tif"]);
    assert_eq!(result.area.size, 1000.0);
    assert_eq!(grid(&result).origin, [-500.0; 2]);
    let bytes = result.area.encode().unwrap();
    assert_eq!(GeoArea::decode(&bytes).unwrap(), result.area);

    let e = import(&request, 1, |_| {}, &AtomicBool::new(true)).unwrap_err();
    assert!(e.contains("cancelled"), "{e}");
    let mut calls = 0;
    let e = import(
        &request,
        1,
        |_| {
            calls += 1;
            cancel.store(true, Ordering::Relaxed);
        },
        &cancel,
    )
    .unwrap_err();
    assert!(e.contains("cancelled"), "{e}");
    assert_eq!(calls, 1);
}

#[test]
fn extent_of_projected_files() {
    let folder = Folder::new();
    let a = folder.file("a.tif", &Geo::local(|_, _| 0.0).encode());
    let extent = inspect(std::slice::from_ref(&a)).unwrap();
    // The raster is centered on the UTM position of `CENTER`.
    assert!(close(extent.center.lat, CENTER.lat, 1e-3));
    assert!(close(extent.center.lon, CENTER.lon, 1e-3));
    // 81 samples of 30 m are 2430 m, plus the turn of the zone axes against north.
    let height = (extent.max.lat - extent.min.lat) * 111_100.0;
    assert!((2430.0..2560.0).contains(&height), "{height}");
}

pub(crate) fn flat_raster() -> Vec<u8> {
    Geo::local(|_, _| 100.0).encode()
}
