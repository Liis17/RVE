//! Imports real terrain from local files into `.rvegeo` areas.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub type Error = String;

mod geotiff;
mod osm;
mod osm_source;
mod osm_tags;
#[cfg(test)]
mod osm_tests;
mod projection;
#[cfg(test)]
mod tests;

use engine_terrain_gen::{
    GEO_MAX_GRID_SIDE, GeoArea, GeoClass, HeightGrid, LatLon, validate_place,
};
use geotiff::{Raster, sample};
use projection::{Crs, Local};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_FILES: usize = 16;
/// Memory of the OSM references and nodes in use.
const MAX_OSM_MEMORY: usize = 2_000_000_000;
/// Grid rows sampled together; only blocks under them stay decoded.
const BAND_ROWS: usize = 64;
const MAX_BAND_MEMORY: usize = 2 * 1024 * 1024 * 1024;
/// Averaged points along a side of a grid cell: 0.25 m sources for the largest area.
const MAX_POINTS: f64 = 100.0;
const TOO_DETAILED: &str = "the files are too detailed for this area; reduce it or their detail";

#[derive(Clone, Debug, PartialEq)]
pub struct ImportRequest {
    /// GeoTIFF files in one coordinate system; the first with data at a point wins.
    /// May be empty when there is an OSM file.
    pub heights: Vec<PathBuf>,
    /// An `.osm` or `.osm.pbf` file.
    pub osm: Option<PathBuf>,
    pub center: LatLon,
    /// Side of the area in metres.
    pub size: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    pub area: GeoArea,
    pub report: Report,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// Share of height samples filled from their neighbours, 0..=100.
    pub filled_percent: f64,
    /// OSM objects at the area lost as a whole or in part: broken rings, missing ways or nodes.
    pub skipped: usize,
    /// Imported OSM objects by the order of `GeoClass::ALL`.
    pub objects: [usize; GeoClass::ALL.len()],
}

/// Bounds of height files in WGS84 degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub center: LatLon,
    pub min: LatLon,
    /// The longitude exceeds 180 when the files cross the antimeridian.
    pub max: LatLon,
}

/// Center and bounds of the files; reads only their headers.
pub fn inspect(files: &[PathBuf]) -> Result<Extent, Error> {
    let rasters = open(files)?;
    let mut bounds: Option<(LatLon, LatLon)> = None;
    for r in &rasters {
        // Edges are curved in degrees, so points along them are included.
        let along = |i: u32, n: u32| f64::from(n) * f64::from(i) / 8.0 - 0.5;
        for i in 0..=8 {
            for j in 0..=8 {
                let mut p = r.crs.unproject([
                    r.origin[0] + r.step[0] * along(i, r.size[0]),
                    r.origin[1] + r.step[1] * along(j, r.size[1]),
                ]);
                let (min, max) = bounds.get_or_insert((p, p));
                let middle = (min.lon + max.lon) * 0.5;
                p.lon += 360.0 * ((middle - p.lon) / 360.0).round();
                min.lat = min.lat.min(p.lat);
                min.lon = min.lon.min(p.lon);
                max.lat = max.lat.max(p.lat);
                max.lon = max.lon.max(p.lon);
            }
        }
    }
    let (mut min, mut max) = bounds.ok_or("no height files")?;
    let middle = (min.lon + max.lon) * 0.5;
    let shift = 360.0 * ((min.lon + 180.0) / 360.0).floor();
    min.lon -= shift;
    max.lon -= shift;
    Ok(Extent {
        center: LatLon {
            lat: (min.lat + max.lat) * 0.5,
            lon: middle - 360.0 * (middle / 360.0).round(),
        },
        min,
        max,
    })
}

/// Converts the files to local metres around the center. The caller encodes and stores the area.
pub fn import(
    request: &ImportRequest,
    threads: usize,
    progress: impl FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Import, Error> {
    import_with(request, threads, MAX_OSM_MEMORY, progress, cancel)
}

fn import_with(
    request: &ImportRequest,
    threads: usize,
    osm_memory: usize,
    mut progress: impl FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Import, Error> {
    check(cancel)?;
    validate_place(request.center, request.size)?;
    if request.heights.is_empty() && request.osm.is_none() {
        return Err("expected height files or an OSM file".into());
    }
    let mut area = GeoArea {
        center: request.center,
        size: request.size,
        sources: Vec::new(),
        heights: None,
        osm: None,
    };
    let mut report = Report {
        filled_percent: 0.0,
        skipped: 0,
        objects: [0; GeoClass::ALL.len()],
    };
    let mut done = 0.0;
    if !request.heights.is_empty() {
        let share = if request.osm.is_some() { 0.5 } else { 1.0 };
        let progress = |v: f32| progress(v * share);
        import_heights(request, threads, progress, cancel, &mut area, &mut report)?;
        done = share;
    }
    if let Some(path) = &request.osm {
        let name = path
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{}: not a file", path.display()))?;
        let progress = |v: f32| progress(done + v * (1.0 - done));
        let (objects, skipped) = osm::read(path, &area, osm_memory, progress, cancel)
            .map_err(|e| format!("{name}: {e}"))?;
        if objects.is_empty() && area.heights.is_none() {
            return Err(format!("{name}: no supported objects in the area"));
        }
        for object in &objects {
            report.objects[object.class as usize] += 1;
        }
        report.skipped = skipped;
        area.sources.push(name);
        area.osm = Some(objects);
    }
    check(cancel)?;
    area.validate()?;
    progress(1.0);
    Ok(Import { area, report })
}

/// Resamples the height files to a grid over the area.
fn import_heights(
    request: &ImportRequest,
    threads: usize,
    mut progress: impl FnMut(f32),
    cancel: &AtomicBool,
    area: &mut GeoArea,
    report: &mut Report,
) -> Result<(), Error> {
    let mut rasters = open(&request.heights)?;
    let map = Mapping {
        local: Local::new(request.center),
        crs: rasters[0].crs,
    };
    let half = request.size * 0.5;
    let source_step = source_step(&rasters, map, half)?;
    let (cells, points) = resolution(request.size, source_step)?;
    let step = request.size / f64::from(cells);
    let side = cells as usize + 1;

    let mut heights = vec![f32::NAN; side * side];
    for (band, rows) in heights.chunks_mut(BAND_ROWS * side).enumerate() {
        let first = band * BAND_ROWS;
        let count = rows.len() / side;
        let z = |row: usize| row as f64 * step - half;
        let under = [z(first) - step, z(first + count - 1) + step];
        load(&mut rasters, map, half + step, under, cancel)?;
        let rasters = &rasters;
        let share = count.div_ceil(threads.max(1));
        std::thread::scope(|scope| {
            for (part, rows) in rows.chunks_mut(share * side).enumerate() {
                scope.spawn(move || {
                    for (i, out) in rows.iter_mut().enumerate() {
                        if i % side == 0 && check(cancel).is_err() {
                            return;
                        }
                        let x = (i % side) as f64 * step - half;
                        let z = z(first + part * share + i / side);
                        if let Some(v) = average(rasters, map, [x, z], step, points) {
                            *out = v as f32;
                        }
                    }
                });
            }
        });
        progress((first + count) as f32 / side as f32 * 0.95);
    }
    check(cancel)?;
    let holes = heights.iter().filter(|v| v.is_nan()).count();
    if holes == heights.len() {
        return Err("the files have no height data in the area".into());
    }
    fill_holes([side; 2], &mut heights);
    area.sources = rasters.into_iter().map(|r| r.name).collect();
    area.heights = Some(HeightGrid {
        origin: [-half; 2],
        step,
        size: [side as u32; 2],
        heights,
    });
    report.filled_percent = holes as f64 / (side * side) as f64 * 100.0;
    Ok(())
}

/// Parsers have arithmetic that overflows on hostile files in builds with overflow checks.
fn guard<T, E: ToString>(read: impl FnOnce() -> Result<T, E>) -> Result<T, Error> {
    match catch_unwind(AssertUnwindSafe(read)) {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err("damaged file structure".into()),
    }
}

fn check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        Err("import cancelled".into())
    } else {
        Ok(())
    }
}

fn open(files: &[PathBuf]) -> Result<Vec<Raster>, Error> {
    if !(1..=MAX_FILES).contains(&files.len()) {
        return Err(format!("expected 1..={MAX_FILES} height files"));
    }
    let mut rasters: Vec<Raster> = Vec::with_capacity(files.len());
    for file in files {
        let raster = Raster::open(file)?;
        if let Some(first) = rasters.first()
            && first.epsg != raster.epsg
        {
            return Err(format!(
                "{} is in EPSG:{}, but {} is in EPSG:{}; all files must share one system",
                raster.name, raster.epsg, first.name, first.epsg
            ));
        }
        rasters.push(raster);
    }
    Ok(rasters)
}

/// Local metres to projected coordinates of the files.
#[derive(Clone, Copy)]
struct Mapping {
    local: Local,
    crs: Crs,
}
impl Mapping {
    fn apply(self, p: [f64; 2]) -> [f64; 2] {
        self.crs.project(self.local.to_geographic(p))
    }
}

/// Block indices of every raster under a local rectangle, with room for interpolation.
fn blocks_under(rasters: &[Raster], map: Mapping, half: f64, z: [f64; 2]) -> Vec<Vec<usize>> {
    // Curved edges deviate by centimetres between these points.
    const COLUMNS: u32 = 256;
    const ROWS: u32 = 8;
    let mut points = Vec::new();
    for i in 0..=COLUMNS {
        for j in 0..=ROWS {
            points.push(map.apply([
                half * (2.0 * f64::from(i) / f64::from(COLUMNS) - 1.0),
                z[0] + (z[1] - z[0]) * f64::from(j) / f64::from(ROWS),
            ]));
        }
    }
    let margin = [0, 1].map(|axis| {
        2.0 * rasters
            .iter()
            .map(|r| r.step[axis].abs())
            .fold(0.0, f64::max)
    });
    rasters
        .iter()
        .map(|r| {
            let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
            for p in &points {
                let p = r.index(*p);
                for axis in 0..2 {
                    lo[axis] = lo[axis].min(p[axis]);
                    hi[axis] = hi[axis].max(p[axis]);
                }
            }
            for axis in 0..2 {
                lo[axis] -= margin[axis] / r.step[axis].abs();
                hi[axis] += margin[axis] / r.step[axis].abs();
            }
            r.blocks_in(lo, hi)
        })
        .collect()
}

/// Finest sample spacing in metres among the files that touch the area.
fn source_step(rasters: &[Raster], map: Mapping, half: f64) -> Result<f64, Error> {
    let center = map.apply([0.0; 2]);
    let (east, south) = (map.apply([1.0, 0.0]), map.apply([0.0, 1.0]));
    let per_metre =
        [0, 1].map(|axis| (east[axis] - center[axis]).hypot(south[axis] - center[axis]));
    rasters
        .iter()
        .zip(blocks_under(rasters, map, half, [-half, half]))
        .filter(|(_, blocks)| !blocks.is_empty())
        .flat_map(|(r, _)| [0, 1].map(|axis| r.step[axis].abs() / per_metre[axis]))
        .reduce(f64::min)
        .ok_or_else(|| "the files do not cover the area".into())
}

/// Grid cells along a side and averaged points along a side of one cell. The points are no
/// further apart than the source samples.
fn resolution(size: f64, source_step: f64) -> Result<(u32, u32), Error> {
    let cells = (size / source_step)
        .ceil()
        .clamp(1.0, f64::from(GEO_MAX_GRID_SIDE - 1));
    let points = (size / cells / source_step - 1e-9).ceil().max(1.0);
    if points > MAX_POINTS {
        return Err(TOO_DETAILED.into());
    }
    Ok((cells as u32, points as u32))
}

fn load(
    rasters: &mut [Raster],
    map: Mapping,
    half: f64,
    z: [f64; 2],
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let blocks = blocks_under(rasters, map, half, z);
    let memory: usize = rasters
        .iter()
        .zip(&blocks)
        .map(|(r, blocks)| r.block_memory() * blocks.len())
        .sum();
    if memory > MAX_BAND_MEMORY {
        return Err(TOO_DETAILED.into());
    }
    for (raster, blocks) in rasters.iter_mut().zip(&blocks) {
        raster.retain(blocks);
        for &block in blocks {
            check(cancel)?;
            raster.load(block)?;
        }
    }
    check(cancel)
}

/// Mean of `points`² samples over the grid cell centered at `[x, z]`; missing ones are skipped.
fn average(
    rasters: &[Raster],
    map: Mapping,
    [x, z]: [f64; 2],
    step: f64,
    points: u32,
) -> Option<f64> {
    let center = map.apply([x, z]);
    if points == 1 {
        return sample(rasters, center);
    }
    // The projection is linear to a fraction of a millimetre inside one cell.
    let (east, south) = (map.apply([x + step, z]), map.apply([x, z + step]));
    let offset = |i: u32| (f64::from(i) + 0.5) / f64::from(points) - 0.5;
    let (mut sum, mut count) = (0.0, 0);
    for j in 0..points {
        for i in 0..points {
            let p = [0, 1].map(|axis| {
                center[axis]
                    + (east[axis] - center[axis]) * offset(i)
                    + (south[axis] - center[axis]) * offset(j)
            });
            if let Some(v) = sample(rasters, p) {
                sum += v;
                count += 1;
            }
        }
    }
    (count > 0).then(|| sum / f64::from(count))
}

/// Replaces NaN by smooth values from repeatedly halved grids. At least one value must be known.
fn fill_holes(size: [usize; 2], heights: &mut [f32]) {
    if !heights.iter().any(|v| v.is_nan()) {
        return;
    }
    let half = size.map(|v| v.div_ceil(2));
    let mut coarse = Vec::with_capacity(half[0] * half[1]);
    for z in 0..half[1] {
        for x in 0..half[0] {
            let (mut sum, mut count) = (0.0, 0);
            for z in z * 2..(z * 2 + 2).min(size[1]) {
                for x in x * 2..(x * 2 + 2).min(size[0]) {
                    let v = heights[z * size[0] + x];
                    if !v.is_nan() {
                        sum += v;
                        count += 1;
                    }
                }
            }
            coarse.push(if count == 0 {
                f32::NAN
            } else {
                sum / count as f32
            });
        }
    }
    fill_holes(half, &mut coarse);
    for (i, out) in heights.iter_mut().enumerate().filter(|(_, v)| v.is_nan()) {
        // Coarse sample c lies between fine samples 2c and 2c + 1.
        let axis = |p: usize, n: usize| {
            let p = ((p as f32 - 0.5) * 0.5).clamp(0.0, (n - 1) as f32);
            (p as usize, (p as usize + 1).min(n - 1), p.fract())
        };
        let (x0, x1, tx) = axis(i % size[0], half[0]);
        let (z0, z1, tz) = axis(i / size[0], half[1]);
        let row = |z: usize| {
            let (a, b) = (coarse[z * half[0] + x0], coarse[z * half[0] + x1]);
            a + (b - a) * tx
        };
        *out = row(z0) + (row(z1) - row(z0)) * tz;
    }
}
