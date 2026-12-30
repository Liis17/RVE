//! Запекание плиток по одной и стыковка соседних граней.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::io::{Seek, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use glam::{DVec2, DVec3, Vec2};

use super::format::NavWriter;
use super::search::{Side, polyline_length};
use super::{
    ARRIVED, COST_SCALE, ComponentInfo, ENTRY_CELLS, Edge, EntryInfo, Link, NavIndex, NavTile,
    Poly, Portal, SIDE, TILE_CELLS, TileComponent, TileInfo, in_world, triangle_len,
};
use crate::heightfield::{CompactSpanRecord, Heightfield, Rasterizer, SlopedTriangle};
use crate::{BakeError, MAX_DETAIL_TRIANGLES, MAX_NAV_POLYGONS, NavConfig, Triangle};

/// Наибольшее число плиток файла; память индекса ограничена отдельно.
const MAX_TILES: usize = 1 << 19;
/// Наибольшая память индекса.
pub(super) const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
/// Наибольшее число записей «полигон — вход» в плитке.
pub(super) const MAX_TILE_HOPS: usize = 8 * 1024 * 1024;
/// Поверхности, разделённые по высоте сильнее, получают собственное основание.
const LAYER_GAP: f64 = 1000.0;
/// Наибольшая высота одной группы: дальше `f32` теряет миллиметры.
const MAX_LAYER_HEIGHT: f64 = 16_384.0;
/// Расстояние за краем плитки, на котором большие треугольники обрезаются в `f64`.
const CLIP_DISTANCE: f64 = 1024.0;
/// Запас сравнения высот: равные ступени не должны зависеть от основания плитки.
const HEIGHT_EPSILON: f64 = 1.0e-4;
const EMPTY: u32 = u32::MAX;

/// Геометрия рядом с одной плиткой в мировых координатах.
#[derive(Clone, Debug, Default)]
pub struct TileGeometry {
    /// Поверхности без объёма: треугольные сетки и рельеф.
    pub surfaces: Vec<[DVec3; 3]>,
    /// Выпуклые тела, каждое — своя замкнутая поверхность.
    pub solids: Vec<Vec<[DVec3; 3]>>,
}

/// Геометрия мира, из которой плитки берут только своё окружение.
pub trait TileSource: Sync {
    /// Номера `[x, z]` плиток, которых касается геометрия.
    fn tiles(&self) -> Vec<[i64; 2]>;

    /// Добавляет геометрию, касающуюся прямоугольника `min..max` плоскости XZ. Лишние
    /// треугольники не мешают.
    fn collect(&self, min: DVec2, max: DVec2, output: &mut TileGeometry);
}

/// Итог запекания.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavBakeSummary {
    pub tiles: usize,
    pub polygons: usize,
    pub file_len: u64,
}

#[cfg_attr(test, derive(Clone))]
struct BorderCell {
    cell: u16,
    entry: u32,
    floor: f64,
    ceiling: f64,
}

#[cfg_attr(test, derive(Clone))]
struct BakedTile {
    base_y: f64,
    tile: NavTile,
    detail: Vec<f32>,
    borders: [Vec<BorderCell>; 4],
    entries: Vec<EntryInfo>,
    costs: Vec<u16>,
    min_y: f32,
    max_y: f32,
}

/// A block of surface triangles or one complete closed solid.
#[derive(Clone, Copy)]
pub enum TileBlock<'a> {
    Surfaces(&'a [[DVec3; 3]]),
    Solid(&'a [[DVec3; 3]]),
}

/// Repeatable geometry for an immutable snapshot. Emit surfaces in source order,
/// then solids in source order. Return errors immediately, including sink failures.
pub trait TryTileSource: Sync {
    type Error: From<BakeError> + Send;
    fn tiles(&self) -> Result<Vec<[i64; 2]>, Self::Error>;
    fn visit(
        &self,
        min: DVec2,
        max: DVec2,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TileBlock<'_>) -> Result<(), BakeError>,
    ) -> Result<(), Self::Error>;
}

enum Source<'a, E> {
    Resident(&'a dyn TileSource),
    Streamed(&'a dyn TryTileSource<Error = E>),
}

/// Запекает занятые плитки `source` и записывает файл в `output`.
pub fn bake_tiles(
    source: &dyn TileSource,
    config: NavConfig,
    input_hash: [u8; 32],
    output: &mut (impl Write + Seek),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NavBakeSummary, BakeError> {
    bake_source(
        Source::Resident(source),
        config,
        input_hash,
        output,
        cancelled,
    )
}

/// A failed read or cancellation interrupts sibling workers before returning the first
/// failure. The caller owns the output and must discard it on error.
pub fn try_bake_tiles<E: From<BakeError> + Send>(
    source: &dyn TryTileSource<Error = E>,
    config: NavConfig,
    input_hash: [u8; 32],
    output: &mut (impl Write + Seek),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NavBakeSummary, E> {
    bake_source(
        Source::Streamed(source),
        config,
        input_hash,
        output,
        cancelled,
    )
}

fn bake_source<E: From<BakeError> + Send>(
    source: Source<'_, E>,
    config: NavConfig,
    input_hash: [u8; 32],
    output: &mut (impl Write + Seek),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NavBakeSummary, E> {
    config.validate()?;
    if (SIDE as usize + 2 * margin(config) as usize).saturating_pow(2) > crate::MAX_GRID_CELLS {
        return Err(BakeError::GridTooLarge.into());
    }
    if cancelled() {
        return Err(BakeError::Cancelled.into());
    }
    let mut tiles = match source {
        Source::Resident(s) => s.tiles(),
        Source::Streamed(s) => s.tiles()?,
    };
    tiles.sort_unstable_by_key(|&[x, z]| (z, x));
    tiles.dedup();
    if tiles.is_empty() {
        return Err(BakeError::EmptyGeometry.into());
    }
    if !tiles.iter().copied().all(in_world) {
        return Err(BakeError::InvalidGeometry.into());
    }
    if tiles.len() > MAX_TILES {
        return Err(BakeError::IndexTooLarge.into());
    }
    let mut writer = NavWriter::new(output, config, input_hash)?;
    let mut stitcher = Stitcher::new(config);
    // Each worker may own one rasterizer OR a completed layer. Rendezvous in
    // column order so a slow tile cannot accumulate a backlog of large results.
    let threads = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(4)
        .min(tiles.len());
    let error = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let fail = |e| {
        error.lock().unwrap().get_or_insert(e);
        stop.store(true, Ordering::Release);
    };
    let interrupted = || stop.load(Ordering::Acquire) || cancelled();
    std::thread::scope(|scope| {
        let mut readers = Vec::with_capacity(threads);
        let work = |offset, send: std::sync::mpsc::SyncSender<Option<BakedTile>>| {
            for &coord in tiles.iter().skip(offset).step_by(threads) {
                if interrupted() {
                    fail(BakeError::Cancelled.into());
                    break;
                }
                let result = bake_column(&source, coord, config, &interrupted, |baked| {
                    send.send(Some(baked)).map_err(|_| BakeError::Cancelled)
                });
                if let Err(error) = result {
                    fail(error);
                    break;
                }
                if send.send(None).is_err() {
                    break;
                }
            }
        };
        for offset in 0..threads {
            let (send, receive) = std::sync::mpsc::sync_channel(0);
            readers.push(receive);
            scope.spawn(move || work(offset, send));
        }
        'columns: for (i, &[x, z]) in tiles.iter().enumerate() {
            let keep_front = tiles
                .binary_search_by_key(&(z + 1, x), |&[x, z]| (z, x))
                .is_ok();
            let neighbors = stitcher.begin(x, z, keep_front);
            loop {
                let baked = match readers[i % threads].recv() {
                    Ok(Some(tile)) => tile,
                    Ok(None) => break,
                    Err(_) => break 'columns,
                };
                if interrupted() {
                    fail(BakeError::Cancelled.into());
                    break 'columns;
                }
                if let Err(e) = writer
                    .tile(&baked.tile, &baked.detail)
                    .and_then(|sections| stitcher.add(x, z, sections, baked, &neighbors))
                {
                    fail(e.into());
                    break 'columns;
                }
            }
        }
        // Drop every receiver before joining workers blocked in send.
    });
    if let Some(e) = error.into_inner().unwrap() {
        return Err(e);
    }
    if cancelled() {
        return Err(BakeError::Cancelled.into());
    }
    let index = stitcher.finish()?;
    let polygons = index.tiles.iter().map(|tile| tile.polys as usize).sum();
    Ok(NavBakeSummary {
        tiles: index.tiles.len(),
        polygons,
        file_len: writer.finish(&index)?,
    })
}

/// Клетки запаса вокруг ядра: эрозия, отбор уступов и препятствия соседей не должны зависеть от
/// края окна.
fn margin(config: NavConfig) -> i64 {
    (f64::from(config.agent_radius) / f64::from(config.cell_size))
        .ceil()
        .min(crate::MAX_GRID_CELLS as f64) as i64
        + 3
}

/// Reject a single filled, level rectangle only if the fully interior tiles
/// alone exceed the decoded index budget. Excludes every link and every edge
/// tile. Holes, slopes, overlapping geometry and additional surfaces require
/// the regular per-tile checks instead.
pub fn check_flat_tile_index(config: NavConfig, extent_metres: [f64; 2]) -> Result<(), BakeError> {
    config.validate()?;
    let side = |length: f64| {
        let interior = length / f64::from(config.cell_size) - 2. * (margin(config) + 1) as f64;
        // At most two partial ends for any translation of the rectangle.
        ((interior / TILE_CELLS as f64).floor() as usize).saturating_sub(2)
    };
    let [x, z] = extent_metres.map(side);
    if x.saturating_mul(z) > MAX_INDEX_BYTES / flat_tile_index_bytes() {
        return Err(BakeError::IndexTooLarge);
    }
    Ok(())
}

fn flat_tile_index_bytes() -> usize {
    // One component spanning the tile. A border run cannot cross an
    // ENTRY_CELLS boundary. See entries, connect_entries and NavIndex::memory.
    let entries = u32::from(SIDE.div_ceil(ENTRY_CELLS)) * 4;
    size_of::<TileInfo>()
        + size_of::<ComponentInfo>()
        + entries as usize * (size_of::<EntryInfo>() + size_of::<u32>())
        + triangle_len(entries) * size_of::<u16>()
}

/// One column is visited for its height intervals and then once per layer.
/// No triangle soup or per-triangle range table is kept between visits.
fn bake_column<E: From<BakeError> + Send>(
    source: &Source<'_, E>,
    [x, z]: [i64; 2],
    config: NavConfig,
    cancelled: &dyn Fn() -> bool,
    mut submit: impl FnMut(BakedTile) -> Result<(), BakeError>,
) -> Result<(), E> {
    let cell = f64::from(config.cell_size);
    let margin = margin(config);
    let corner = DVec2::new((x * TILE_CELLS) as f64, (z * TILE_CELLS) as f64) * cell;
    let min = corner - DVec2::splat((margin + 1) as f64 * cell);
    let max = corner + DVec2::splat((TILE_CELLS + margin + 1) as f64 * cell);
    let mut geometry = TileGeometry::default();
    if let Source::Resident(source) = source {
        source.collect(min, max, &mut geometry);
    }
    let visit = |emit: &mut dyn FnMut(TileBlock<'_>) -> Result<(), BakeError>| -> Result<(), E> {
        if cancelled() {
            return Err(BakeError::Cancelled.into());
        }
        if let Source::Streamed(source) = source {
            return source.visit(min, max, cancelled, emit);
        }
        for triangles in geometry.surfaces.chunks(2048) {
            emit(TileBlock::Surfaces(triangles))?;
        }
        for solid in &geometry.solids {
            emit(TileBlock::Solid(solid))?;
        }
        Ok(())
    };
    let mut layers = Vec::new();
    let size = TILE_CELLS as f64 * cell;
    visit(&mut |block| {
        if cancelled() {
            return Err(BakeError::Cancelled);
        }
        match block {
            TileBlock::Surfaces(triangles) => {
                for triangle in triangles {
                    // Unclipped triangles charge at least one candidate cell each.
                    let inside = triangle
                        .iter()
                        .all(|v| inside_clip_bounds(v.x - corner.x, v.z - corner.y, size));
                    add_interval(&mut layers, std::slice::from_ref(triangle), inside, config)?;
                }
            }
            TileBlock::Solid(solid) => add_interval(&mut layers, solid, false, config)?,
        }
        Ok(())
    })?;
    let mut local = Vec::new();
    for layer in layers {
        let origin = DVec3::new(corner.x, layer.low.floor(), corner.y);
        let start = Vec2::splat(-(margin as f32) * config.cell_size);
        let mut raster = Rasterizer::window(start, SIDE as usize + 2 * margin as usize, config);
        visit(&mut |block| {
            if cancelled() {
                return Err(BakeError::Cancelled);
            }
            local.clear();
            let triangles = match block {
                TileBlock::Surfaces(triangles) => triangles,
                TileBlock::Solid(triangles) => {
                    if !triangles.first().is_some_and(|t| layer.contains(t[0].y)) {
                        return Ok(());
                    }
                    triangles
                }
            };
            for triangle in triangles {
                if layer.contains(triangle[0].y) {
                    localize(triangle, origin, size, config, &mut local);
                }
            }
            raster.check(&local)?;
            match block {
                TileBlock::Surfaces(_) => raster.surfaces(&local, cancelled),
                TileBlock::Solid(_) => raster.solid(&local, cancelled),
            }
        })?;
        if let Some(tile) = bake_layer(
            raster.finish(),
            origin.y,
            margin as usize,
            config,
            cancelled,
        )? {
            submit(tile)?;
        }
    }
    Ok(())
}

struct Layer {
    low: f64,
    high: f64,
    candidates: usize,
}

impl Layer {
    fn contains(&self, y: f64) -> bool {
        self.low <= y && y <= self.high
    }
}

/// Maintain the same disjoint height intervals as sorting every triangle by
/// its lowest vertex. A closed solid is indivisible, even across a large gap.
fn add_interval(
    layers: &mut Vec<Layer>,
    triangles: &[[DVec3; 3]],
    uncut: bool,
    config: NavConfig,
) -> Result<(), BakeError> {
    if triangles.is_empty() {
        return Ok(());
    }
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for point in triangles.iter().flatten() {
        if !point.is_finite() {
            return Err(BakeError::InvalidGeometry);
        }
        low = low.min(point.y);
        high = high.max(point.y);
    }
    let limit = |y: f64| y + LAYER_GAP + f64::from(config.agent_height);
    let first = layers.partition_point(|layer| limit(layer.high) < low);
    let mut candidates = if uncut { triangles.len() } else { 0 };
    let mut end = first;
    while let Some(layer) = layers.get(end) {
        if layer.low > limit(high) {
            break;
        }
        low = low.min(layer.low);
        high = high.max(layer.high);
        candidates += layer.candidates;
        end += 1;
    }
    if high - low > MAX_LAYER_HEIGHT {
        return Err(BakeError::TileTooComplex);
    }
    if candidates > crate::MAX_SPANS {
        return Err(BakeError::SpanBudgetExceeded);
    }
    let next = Layer {
        low,
        high,
        candidates,
    };
    if end == first {
        if layers.len() == MAX_TILES {
            return Err(BakeError::IndexTooLarge);
        }
        layers.insert(first, next);
    } else {
        layers[first] = next;
        if end > first + 1 {
            layers.drain(first + 1..end);
        }
    }
    Ok(())
}

/// Use the same inclusive bounds for the candidate count and actual clipping.
fn inside_clip_bounds(x: f64, z: f64, size: f64) -> bool {
    let extent = -CLIP_DISTANCE..=size + CLIP_DISTANCE;
    extent.contains(&x) && extent.contains(&z)
}

/// Переводит мировой треугольник в координаты плитки. Уклон определяется до обрезки, поэтому
/// узкие обрезки не меняют проходимость.
fn localize(
    triangle: &[DVec3; 3],
    origin: DVec3,
    size: f64,
    config: NavConfig,
    output: &mut Vec<SlopedTriangle>,
) {
    let local = triangle.map(|point| point - origin);
    let as_triangle = |points: [DVec3; 3]| {
        let [a, b, c] = points.map(|point| point.as_vec3());
        Triangle::new(a, b, c)
    };
    let normal = (local[1] - local[0])
        .cross(local[2] - local[0])
        .normalize_or_zero();
    let walkable = normal.y.abs() as f32 >= config.max_slope.to_radians().cos();
    if local.iter().all(|v| inside_clip_bounds(v.x, v.z, size)) {
        output.push(SlopedTriangle {
            triangle: as_triangle(local),
            walkable,
        });
        return;
    }
    // Запас шире окна растеризации, поэтому линии обрезки не попадают в её клетки.
    let low = -(margin(config) as f64 + 2.0) * f64::from(config.cell_size);
    let points = clip(&local, 0, low, size - low);
    let points = clip(&points, 2, low, size - low);
    for index in 2..points.len() {
        output.push(SlopedTriangle {
            triangle: as_triangle([points[0], points[index - 1], points[index]]),
            walkable,
        });
    }
}

/// Часть выпуклого многоугольника между плоскостями `min` и `max` оси.
pub(crate) fn clip(points: &[DVec3], axis: usize, min: f64, max: f64) -> Vec<DVec3> {
    let mut result = points.to_vec();
    for (sign, limit) in [(1.0, min), (-1.0, -max)] {
        let side = |point: DVec3| point[axis] * sign - limit;
        let source = std::mem::take(&mut result);
        for (index, &current) in source.iter().enumerate() {
            let next = source[(index + 1) % source.len()];
            let (a, b) = (side(current), side(next));
            if a >= 0.0 {
                result.push(current);
            }
            if (a >= 0.0) != (b >= 0.0) {
                result.push(current.lerp(next, a / (a - b)));
            }
        }
    }
    result
}

struct Node {
    cell: [u16; 2],
    floor: f32,
    ceiling: f32,
    /// Соседи по граням `-x`, `+x`, `-z`, `+z`.
    neighbors: [Vec<u32>; 4],
}

fn bake_layer(
    field: Heightfield,
    base_y: f64,
    margin: usize,
    config: NavConfig,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<BakedTile>, BakeError> {
    let compact = field.compact(&[], config)?;
    drop(field);
    if cancelled() {
        return Err(BakeError::Cancelled);
    }
    if compact.walkable_span_count() > MAX_DETAIL_TRIANGLES / 2 {
        return Err(BakeError::DetailTriangleBudgetExceeded);
    }
    let records = compact.records();
    drop(compact);
    let nodes = drop_small_islands(core_nodes(&records, margin, config), config);
    if nodes.is_empty() {
        return Ok(None);
    }
    build_tile(&nodes, base_y, config).map(Some)
}

/// Два соседних пола связаны, если ступень проходима и агент помещается в общий просвет.
fn passable(floors: [f64; 2], ceilings: [f64; 2], config: NavConfig) -> bool {
    let clearance = ceilings[0].min(ceilings[1]) - floors[0].max(floors[1]);
    (floors[0] - floors[1]).abs() <= f64::from(config.max_climb) + HEIGHT_EPSILON
        && clearance + f64::from(config.cell_height) * 0.51 + HEIGHT_EPSILON
            >= f64::from(config.agent_height)
}

fn core_nodes(records: &[CompactSpanRecord], margin: usize, config: NavConfig) -> Vec<Node> {
    let core = margin..margin + SIDE as usize;
    let mut nodes: Vec<Node> = records
        .iter()
        .filter(|record| core.contains(&record.cell_x) && core.contains(&record.cell_z))
        .map(|record| Node {
            cell: [
                (record.cell_x - margin) as u16,
                (record.cell_z - margin) as u16,
            ],
            floor: record.floor,
            ceiling: record.ceiling,
            neighbors: Default::default(),
        })
        .collect();
    let rows = cell_starts(&nodes);
    for index in 0..nodes.len() {
        let [x, z] = nodes[index].cell;
        for (side, next) in [(1, [x + 1, z]), (3, [x, z + 1])] {
            if next[0] == SIDE || next[1] == SIDE {
                continue;
            }
            let key = usize::from(next[1]) * usize::from(SIDE) + usize::from(next[0]);
            for other in rows[key]..rows[key + 1] {
                let (a, b) = (&nodes[index], &nodes[other as usize]);
                if passable(
                    [a.floor.into(), b.floor.into()],
                    [a.ceiling.into(), b.ceiling.into()],
                    config,
                ) {
                    nodes[index].neighbors[side].push(other);
                    nodes[other as usize].neighbors[side - 1].push(index as u32);
                }
            }
        }
    }
    nodes
}

/// Начала клеток в списке узлов, упорядоченном по строкам.
fn cell_starts(nodes: &[Node]) -> Vec<u32> {
    let mut rows = vec![0_u32; usize::from(SIDE) * usize::from(SIDE) + 1];
    for node in nodes {
        rows[usize::from(node.cell[1]) * usize::from(SIDE) + usize::from(node.cell[0]) + 1] += 1;
    }
    for index in 1..rows.len() {
        rows[index] += rows[index - 1];
    }
    rows
}

/// Убирает связные куски меньше `region_min_size`. Кусок у грани плитки может продолжаться у
/// соседа и остаётся.
fn drop_small_islands(nodes: Vec<Node>, config: NavConfig) -> Vec<Node> {
    let mut state = vec![0_u8; nodes.len()];
    let mut queue = VecDeque::new();
    for start in 0..nodes.len() {
        if state[start] != 0 {
            continue;
        }
        state[start] = 1;
        queue.push_back(start as u32);
        let mut island = Vec::new();
        let mut on_border = false;
        while let Some(index) = queue.pop_front() {
            let node = &nodes[index as usize];
            on_border |= node.cell.iter().any(|&cell| cell == 0 || cell + 1 == SIDE);
            island.push(index);
            for &next in node.neighbors.iter().flatten() {
                if state[next as usize] == 0 {
                    state[next as usize] = 1;
                    queue.push_back(next);
                }
            }
        }
        if !on_border && island.len() < config.region_min_size as usize {
            for index in island {
                state[index as usize] = 2;
            }
        }
    }
    let mut remap = vec![EMPTY; nodes.len()];
    let mut count = 0;
    for (index, state) in state.iter().enumerate() {
        if *state == 1 {
            remap[index] = count;
            count += 1;
        }
    }
    nodes
        .into_iter()
        .zip(state)
        .filter(|(_, state)| *state == 1)
        .map(|(mut node, _)| {
            for next in node.neighbors.iter_mut().flatten() {
                *next = remap[*next as usize];
            }
            node
        })
        .collect()
}

/// Покрывает узлы прямоугольниками: сосед справа и сверху берётся только по связям узлов, поэтому
/// прямоугольник не переходит на другой этаж.
fn cover(nodes: &[Node], config: NavConfig) -> Result<(Vec<Vec<u32>>, Vec<u32>), BakeError> {
    let step = 2.0 * config.cell_height + HEIGHT_EPSILON as f32;
    let max_side = (config.edge_max_len / config.cell_size + 1.0e-3)
        .floor()
        .clamp(1.0, f32::from(SIDE)) as usize;
    let mut owner = vec![EMPTY; nodes.len()];
    let mut rectangles: Vec<Vec<u32>> = Vec::new();
    let near = |from: u32, side: usize| {
        let node = &nodes[from as usize];
        node.neighbors[side]
            .iter()
            .copied()
            .map(|next| ((nodes[next as usize].floor - node.floor).abs(), next))
            .filter(|(distance, _)| *distance <= step)
            .min_by(|left, right| left.0.total_cmp(&right.0))
            .map(|(_, next)| next)
    };
    for start in 0..nodes.len() as u32 {
        if owner[start as usize] != EMPTY {
            continue;
        }
        let free = |node: &u32| owner[*node as usize] == EMPTY;
        let floor = nodes[start as usize].floor;
        let mut range = [floor; 2];
        let mut row = vec![start];
        while row.len() < max_side
            && let Some(next) = near(row[row.len() - 1], 1).filter(free)
        {
            row.push(next);
            if !flat(nodes, &row, row.len(), 1, &mut range, config) {
                row.pop();
                break;
            }
        }
        let width = row.len();
        let mut cells = row.clone();
        while cells.len() / width < max_side {
            let above: Option<Vec<u32>> =
                row.iter().map(|&node| near(node, 3).filter(free)).collect();
            let Some(above) = above.filter(|above| {
                above
                    .windows(2)
                    .all(|pair| near(pair[0], 1) == Some(pair[1]))
            }) else {
                break;
            };
            let length = cells.len();
            cells.extend_from_slice(&above);
            if !flat(nodes, &cells, width, width, &mut range, config) {
                cells.truncate(length);
                break;
            }
            row = above;
        }
        for &node in &cells {
            owner[node as usize] = rectangles.len() as u32;
        }
        cells.push(width as u32);
        rectangles.push(cells);
        if rectangles.len() > MAX_NAV_POLYGONS {
            return Err(BakeError::PolygonBudgetExceeded);
        }
    }
    Ok((rectangles, owner))
}

/// Полигон хранит только высоты углов, поэтому прямоугольник растёт, пока его поверхность между
/// угловыми клетками отличается от каждой клетки не больше чем на `cell_height`. `range` — пределы
/// высот без последних `added` клеток.
fn flat(
    nodes: &[Node],
    cells: &[u32],
    width: usize,
    added: usize,
    range: &mut [f32; 2],
    config: NavConfig,
) -> bool {
    let floor = |index: usize| nodes[cells[index] as usize].floor;
    for index in cells.len() - added..cells.len() {
        *range = [range[0].min(floor(index)), range[1].max(floor(index))];
    }
    let limit = config.cell_height + HEIGHT_EPSILON as f32;
    if range[1] - range[0] <= limit {
        return true;
    }
    let surface = Surface::new(width, cells.len() / width, floor);
    (0..cells.len()).all(|index| {
        let height = surface.height((index % width) as f32, (index / width) as f32);
        (height - floor(index)).abs() <= limit
    })
}

/// Билинейная поверхность через середины угловых клеток прямоугольника.
struct Surface {
    corners: [f32; 4],
    size: [f32; 2],
}

impl Surface {
    fn new(width: usize, depth: usize, floor: impl Fn(usize) -> f32) -> Self {
        let last = (depth - 1) * width;
        Self {
            corners: [
                floor(0),
                floor(width - 1),
                floor(last + width - 1),
                floor(last),
            ],
            size: [width, depth].map(|count| (count - 1).max(1) as f32),
        }
    }

    /// Высота в точке; целые координаты — середины клеток.
    fn height(&self, x: f32, z: f32) -> f32 {
        let [a, b, c, d] = self.corners;
        let (u, v) = (x / self.size[0], z / self.size[1]);
        let (near, far) = (a + (b - a) * u, d + (c - d) * u);
        near + (far - near) * v
    }
}

struct Rectangle {
    min: [u16; 2],
    width: usize,
    floors: Vec<f32>,
}

impl Rectangle {
    fn depth(&self) -> usize {
        self.floors.len() / self.width
    }

    /// Высота угла — среднее клеток прямоугольника, касающихся угла.
    fn corner(&self, x: usize, z: usize) -> f32 {
        let mut sum = 0.0;
        let mut count = 0;
        for row in z.saturating_sub(1)..=z.min(self.depth() - 1) {
            for column in x.saturating_sub(1)..=x.min(self.width - 1) {
                sum += self.floors[row * self.width + column];
                count += 1;
            }
        }
        sum / count as f32
    }

    fn poly(&self) -> Poly {
        let (width, depth) = (self.width, self.depth());
        let surface = Surface::new(width, depth, |index| self.floors[index]);
        let corner = |x: usize, z: usize| surface.height(x as f32 - 0.5, z as f32 - 0.5);
        Poly {
            min: self.min,
            max: [self.min[0] + width as u16, self.min[1] + depth as u16],
            y: [
                corner(0, 0),
                corner(width, 0),
                corner(width, depth),
                corner(0, depth),
            ],
        }
    }
}

fn build_tile(nodes: &[Node], base_y: f64, config: NavConfig) -> Result<BakedTile, BakeError> {
    let (rectangles, mut owner) = cover(nodes, config)?;
    // Полигоны одной компоненты идут подряд.
    let component = polygon_components(nodes, &owner, rectangles.len());
    let mut order: Vec<u32> = (0..rectangles.len() as u32).collect();
    order.sort_by_key(|&poly| component[poly as usize]);
    let mut rank = vec![0_u32; order.len()];
    for (index, &poly) in order.iter().enumerate() {
        rank[poly as usize] = index as u32;
    }
    for poly in &mut owner {
        *poly = rank[*poly as usize];
    }
    let mut tile = NavTile::default();
    let mut detail = Vec::new();
    for &index in &order {
        let (width, cells) = rectangles[index as usize]
            .split_last()
            .expect("a rectangle stores its width last");
        let rectangle = Rectangle {
            min: nodes[cells[0] as usize].cell,
            width: *width as usize,
            floors: cells
                .iter()
                .map(|&node| nodes[node as usize].floor)
                .collect(),
        };
        let id = component[index as usize];
        if tile.components.len() == id as usize {
            tile.components.push(TileComponent {
                first_poly: tile.polys.len() as u32,
                polys: 0,
                first_entry: 0,
                entries: 0,
                first_hop: 0,
            });
        }
        tile.components[id as usize].polys += 1;
        tile.polys.push(rectangle.poly());
        for z in 0..=rectangle.depth() {
            for x in 0..=rectangle.width {
                detail.push(rectangle.corner(x, z));
            }
        }
    }
    tile.portals = portals(nodes, &owner);
    if !tile.index_links() {
        return Err(BakeError::PolygonBudgetExceeded);
    }

    let (entries, borders) = entries(nodes, &owner, &mut tile, base_y);
    let mut costs = Vec::new();
    connect_entries(&mut tile, &entries, config, &mut costs)?;
    let heights = tile.polys.iter().flat_map(|poly| poly.y);
    Ok(BakedTile {
        base_y,
        min_y: heights.clone().fold(f32::INFINITY, f32::min),
        max_y: heights.fold(f32::NEG_INFINITY, f32::max),
        tile,
        detail,
        borders,
        entries,
        costs,
    })
}

/// Номера компонент по возрастанию первого полигона.
fn polygon_components(nodes: &[Node], owner: &[u32], count: usize) -> Vec<u32> {
    let mut sets = DisjointSets::new(count);
    for (index, node) in nodes.iter().enumerate() {
        for &next in node.neighbors[1].iter().chain(&node.neighbors[3]) {
            sets.union(owner[index], owner[next as usize]);
        }
    }
    sets.labels()
}

fn portals(nodes: &[Node], owner: &[u32]) -> Vec<Portal> {
    let mut cells = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        for (axis, side) in [(0_usize, 1), (1, 3)] {
            for &next in &node.neighbors[side] {
                let (a, b) = (owner[index], owner[next as usize]);
                if a != b {
                    let start = node.cell[1 - axis];
                    cells.push(Portal {
                        a,
                        b,
                        axis: axis as u8,
                        line: node.cell[axis] + 1,
                        start,
                        end: start + 1,
                    });
                }
            }
        }
    }
    cells.sort_unstable();
    let mut portals: Vec<Portal> = Vec::new();
    for cell in cells {
        match portals.last_mut() {
            Some(last)
                if (last.a, last.b, last.axis, last.line)
                    == (cell.a, cell.b, cell.axis, cell.line)
                    && last.end >= cell.start =>
            {
                last.end = cell.end;
            }
            _ => portals.push(cell),
        }
    }
    portals
}

/// Делит граничные клетки на входы и заполняет их участки в плитке. Соседние клетки одного входа
/// связаны, поэтому вдоль входа можно пройти, не выходя из плитки.
fn entries(
    nodes: &[Node],
    owner: &[u32],
    tile: &mut NavTile,
    base_y: f64,
) -> (Vec<EntryInfo>, [Vec<BorderCell>; 4]) {
    struct Run {
        component: u32,
        side: u8,
        cells: Vec<u32>,
    }
    let mut runs: Vec<Run> = Vec::new();
    for side in 0..4_u8 {
        let axis = usize::from(side / 2);
        let line = if side % 2 == 0 { 0 } else { SIDE - 1 };
        let mut border: Vec<u32> = (0..nodes.len() as u32)
            .filter(|&node| nodes[node as usize].cell[axis] == line)
            .collect();
        border.sort_by_key(|&node| nodes[node as usize].cell[1 - axis]);
        let mut run_of = HashMap::<u32, usize>::new();
        for node in border {
            let cell = nodes[node as usize].cell[1 - axis];
            let previous = nodes[node as usize].neighbors[if axis == 0 { 2 } else { 0 }]
                .iter()
                .find_map(|previous| {
                    let run = *run_of.get(previous)?;
                    (runs[run].cells.last() == Some(previous)).then_some(run)
                })
                .filter(|_| !cell.is_multiple_of(ENTRY_CELLS));
            let run = previous.unwrap_or_else(|| {
                runs.push(Run {
                    component: tile.component_of(owner[node as usize]),
                    side,
                    cells: Vec::new(),
                });
                runs.len() - 1
            });
            runs[run].cells.push(node);
            run_of.insert(node, run);
        }
    }
    runs.sort_by_key(|run| run.component);
    let mut borders: [Vec<BorderCell>; 4] = Default::default();
    let mut entries = Vec::with_capacity(runs.len());
    for (index, run) in runs.iter().enumerate() {
        let along = |node: u32| nodes[node as usize].cell[usize::from(1 - run.side / 2)];
        let start = along(run.cells[0]);
        for &node in &run.cells {
            let cell = along(node);
            let poly = owner[node as usize];
            match tile.edges.last_mut() {
                Some(edge) if edge.entry == index as u32 && edge.poly == poly => {
                    edge.end = cell + 1;
                }
                _ => tile.edges.push(Edge {
                    entry: index as u32,
                    poly,
                    start: cell,
                    end: cell + 1,
                }),
            }
            borders[usize::from(run.side)].push(BorderCell {
                cell,
                entry: index as u32,
                floor: base_y + f64::from(nodes[node as usize].floor),
                ceiling: base_y + f64::from(nodes[node as usize].ceiling),
            });
        }
        entries.push(EntryInfo {
            component: run.component,
            side: run.side,
            start,
            end: start + run.cells.len() as u16,
            y: nodes[run.cells[run.cells.len() / 2] as usize].floor,
        });
        tile.components[run.component as usize].entries += 1;
    }
    let mut first = 0;
    for component in &mut tile.components {
        component.first_entry = first;
        first += component.entries;
    }
    for border in &mut borders {
        border.sort_by_key(|cell| (cell.cell, cell.entry));
    }
    (entries, borders)
}

/// Середина входа на границе плитки, в клетках.
pub(super) fn entry_point(entry: &EntryInfo) -> DVec2 {
    let middle = f64::from(entry.start + entry.end) * 0.5;
    let line = if entry.side.is_multiple_of(2) {
        0.0
    } else {
        f64::from(SIDE)
    };
    if entry.side < 2 {
        DVec2::new(line, middle)
    } else {
        DVec2::new(middle, line)
    }
}

/// Строит деревья переходов ко входам и длины путей между входами компоненты.
fn connect_entries(
    tile: &mut NavTile,
    entries: &[EntryInfo],
    config: NavConfig,
    costs: &mut Vec<u16>,
) -> Result<(), BakeError> {
    let mut hops = 0;
    let mut cost_count = 0;
    for component in &mut tile.components {
        cost_count += triangle_len(component.entries);
        if cost_count > MAX_INDEX_BYTES / size_of::<u16>() {
            return Err(BakeError::IndexTooLarge);
        }
        component.first_hop = hops as u32;
        hops += component.entries as usize * component.polys as usize;
        if hops > MAX_TILE_HOPS {
            return Err(BakeError::TileTooComplex);
        }
    }
    costs.reserve_exact(cost_count);
    tile.hops = vec![ARRIVED; hops];
    let height = 1.0 / f64::from(config.cell_size);
    for component in tile.components.clone() {
        let range = component.first_entry..component.first_entry + component.entries;
        for entry in range.clone() {
            let info = &entries[entry as usize];
            let tree = entry_tree(tile, component, entry, entry_point(info), height);
            let start = component.first_hop as usize
                + (entry - component.first_entry) as usize * component.polys as usize;
            tile.hops[start..start + tree.len()].copy_from_slice(&tree);
        }
        for low in range.clone() {
            for high in low + 1..range.end {
                let length = entry_distance(tile, entries, low, high, height);
                costs.push((length * COST_SCALE).ceil().min(f64::from(u16::MAX)) as u16);
            }
        }
    }
    Ok(())
}

fn center(poly: &Poly, height: f64) -> DVec3 {
    let middle = (poly.low() + poly.high()) * 0.5;
    DVec3::new(middle.x, poly.height(middle) * height, middle.y)
}

/// Кратчайшие переходы от каждого полигона компоненты к входу.
fn entry_tree(
    tile: &NavTile,
    component: TileComponent,
    entry: u32,
    target: DVec2,
    height: f64,
) -> Vec<u16> {
    let mut best = vec![f64::INFINITY; component.polys as usize];
    let mut hop = vec![ARRIVED; component.polys as usize];
    let mut open = BinaryHeap::new();
    for edge in tile.entry_edges(entry) {
        let poly = &tile.polys[edge.poly as usize];
        let point = target.clamp(poly.low(), poly.high());
        let cost = point.distance(target);
        let index = (edge.poly - component.first_poly) as usize;
        if cost < best[index] {
            best[index] = cost;
            open.push(Reverse((cost.to_bits(), edge.poly)));
        }
    }
    while let Some(Reverse((cost, poly))) = open.pop() {
        let cost = f64::from_bits(cost);
        if cost > best[(poly - component.first_poly) as usize] {
            continue;
        }
        for &link in tile.links(poly) {
            let portal = &tile.portals[link as usize];
            let next = if portal.a == poly { portal.b } else { portal.a };
            let next_poly = &tile.polys[next as usize];
            let middle = Side::of(portal, true).middle();
            let gate = DVec3::new(middle.x, next_poly.height(middle) * height, middle.y);
            let candidate = cost
                + center(&tile.polys[poly as usize], height).distance(gate)
                + gate.distance(center(next_poly, height));
            let index = (next - component.first_poly) as usize;
            if candidate < best[index] {
                best[index] = candidate;
                hop[index] =
                    tile.links(next)
                        .iter()
                        .position(|&other| other == link)
                        .expect("a portal is listed for both polygons") as u16;
                open.push(Reverse((candidate.to_bits(), next)));
            }
        }
    }
    hop
}

fn entry_distance(tile: &NavTile, entries: &[EntryInfo], from: u32, to: u32, height: f64) -> f64 {
    let ends = [from, to].map(|entry| entry_point(&entries[entry as usize]));
    let edges = tile.entry_edges(from);
    let middle = (entries[from as usize].start + entries[from as usize].end) / 2;
    let poly = edges[edges.partition_point(|edge| edge.end <= middle)].poly;
    let heights = [from, to].map(|entry| f64::from(entries[entry as usize].y));
    tile_length(tile, poly, to, ends, heights, height)
}

/// Длина пути внутри плитки от точки полигона до середины входа, в клетках.
pub(super) fn tile_length(
    tile: &NavTile,
    mut poly: u32,
    entry: u32,
    ends: [DVec2; 2],
    heights: [f64; 2],
    height: f64,
) -> f64 {
    let mut sides = Vec::new();
    while let Some(portal) = tile.hop(poly, entry) {
        sides.push(Side::of(portal, portal.a == poly));
        poly = if portal.a == poly { portal.b } else { portal.a };
    }
    let rise = (heights[1] - heights[0]) * height;
    polyline_length(ends[0], ends[1], &sides).hypot(rise)
}

struct DisjointSets(Vec<u32>);

impl DisjointSets {
    fn new(count: usize) -> Self {
        Self((0..count as u32).collect())
    }

    fn root(&mut self, mut index: u32) -> u32 {
        while self.0[index as usize] != index {
            self.0[index as usize] = self.0[self.0[index as usize] as usize];
            index = self.0[index as usize];
        }
        index
    }

    /// Корнем остаётся меньший номер.
    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b) as usize] = a.min(b);
    }

    fn labels(&mut self) -> Vec<u32> {
        let mut labels = vec![EMPTY; self.0.len()];
        let mut count = 0;
        for index in 0..self.0.len() as u32 {
            let root = self.root(index);
            if root == index {
                labels[index as usize] = count;
                count += 1;
            } else {
                labels[index as usize] = labels[root as usize];
            }
        }
        labels
    }
}

type Faces = Vec<(u32, Vec<BorderCell>)>;
type Row = BTreeMap<i64, Faces>;

/// Собирает индекс и связывает грани; хранит границы только двух последних рядов.
struct Stitcher {
    config: NavConfig,
    index: NavIndex,
    row: i64,
    column: i64,
    right: Faces,
    keep_front: bool,
    previous: Row,
    current: Row,
}

impl Stitcher {
    fn new(config: NavConfig) -> Self {
        Self {
            config,
            index: NavIndex::default(),
            row: i64::MIN,
            column: i64::MIN,
            right: Faces::new(),
            keep_front: false,
            previous: Row::new(),
            current: Row::new(),
        }
    }

    /// Move the two adjacent faces out of the rolling frontier. Every
    /// vertical layer in this column must see all layers in each neighbor.
    fn begin(&mut self, x: i64, z: i64, keep_front: bool) -> [Faces; 2] {
        self.keep_front = keep_front;
        let mut left = std::mem::take(&mut self.right);
        if z != self.row || self.column.checked_add(1) != Some(x) {
            left.clear();
        }
        self.column = x;
        if z != self.row {
            let finished = std::mem::take(&mut self.current);
            self.previous = if self.row.checked_add(1) == Some(z) {
                finished
            } else {
                Row::new()
            };
            self.row = z;
        }
        while self
            .previous
            .first_key_value()
            .is_some_and(|(&key, _)| key < x)
        {
            self.previous.pop_first();
        }
        [left, self.previous.remove(&x).unwrap_or_default()]
    }

    fn add(
        &mut self,
        x: i64,
        z: i64,
        sections: [super::Section; 2],
        baked: BakedTile,
        neighbors: &[Faces; 2],
    ) -> Result<(), BakeError> {
        let extra = size_of::<TileInfo>()
            + baked.tile.components.len() * size_of::<ComponentInfo>()
            + baked.entries.len() * (size_of::<EntryInfo>() + size_of::<u32>())
            + size_of_val(&baked.costs[..]);
        if self.index.tiles.len() >= MAX_TILES || self.index.memory() + extra > MAX_INDEX_BYTES {
            return Err(BakeError::IndexTooLarge);
        }
        let first_entry = self.index.entries.len() as u32;
        let first_component = self.index.components.len() as u32;
        let tile = self.index.tiles.len() as u32;
        self.index.tiles.push(TileInfo {
            x,
            z,
            base_y: baked.base_y,
            min_y: baked.min_y,
            max_y: baked.max_y,
            nav: sections[0],
            detail: sections[1],
            polys: baked.tile.polys.len() as u32,
            first_component,
            components: baked.tile.components.len() as u32,
            first_entry,
        });
        let mut first_cost = self.index.costs.len();
        for component in &baked.tile.components {
            let polys =
                &baked.tile.polys[component.first_poly as usize..][..component.polys as usize];
            let mut min = [SIDE; 2];
            let mut max = [0; 2];
            for poly in polys {
                for axis in 0..2 {
                    min[axis] = min[axis].min(poly.min[axis]);
                    max[axis] = max[axis].max(poly.max[axis]);
                }
            }
            self.index.components.push(ComponentInfo {
                tile,
                island: 0,
                min,
                max,
                first_entry: first_entry + component.first_entry,
                entries: component.entries,
                first_cost: first_cost as u32,
            });
            first_cost += triangle_len(component.entries);
        }
        self.index.costs.extend_from_slice(&baked.costs);
        self.index
            .entries
            .extend(baked.entries.iter().map(|entry| EntryInfo {
                component: entry.component + first_component,
                ..*entry
            }));
        let [left, right, back, front] = baked.borders;
        for (faces, other) in neighbors.iter().zip([left, back]) {
            for (first, border) in faces {
                stitch(
                    &mut self.index.links,
                    [*first, first_entry],
                    border,
                    &other,
                    self.config,
                );
            }
        }
        if !right.is_empty() {
            self.right.push((first_entry, right));
        }
        if self.keep_front && !front.is_empty() {
            self.current
                .entry(x)
                .or_default()
                .push((first_entry, front));
        }
        if self.index.memory() > MAX_INDEX_BYTES {
            return Err(BakeError::IndexTooLarge);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<NavIndex, BakeError> {
        if self.index.tiles.is_empty() {
            return Err(BakeError::EmptyGeometry);
        }
        let mut sets = DisjointSets::new(self.index.components.len());
        for link in &self.index.links {
            let component = |entry: u32| self.index.entries[entry as usize].component;
            sets.union(component(link.a), component(link.b));
        }
        for (component, island) in self.index.components.iter_mut().zip(sets.labels()) {
            component.island = island;
        }
        Ok(self.index)
    }
}

/// Связывает клетки по обе стороны грани `low | high` и собирает их в отрезки.
fn stitch(
    links: &mut Vec<Link>,
    first: [u32; 2],
    low: &[BorderCell],
    high: &[BorderCell],
    config: NavConfig,
) {
    let mut cells = Vec::new();
    let mut from = 0;
    for a in low {
        while high.get(from).is_some_and(|b| b.cell < a.cell) {
            from += 1;
        }
        for b in high[from..].iter().take_while(|b| b.cell == a.cell) {
            if passable([a.floor, b.floor], [a.ceiling, b.ceiling], config) {
                cells.push(Link {
                    a: first[0] + a.entry,
                    b: first[1] + b.entry,
                    start: a.cell,
                    end: a.cell + 1,
                });
            }
        }
    }
    cells.sort_unstable();
    let begin = links.len();
    for cell in cells {
        match links[begin..].last_mut() {
            Some(last) if (last.a, last.b, last.end) == (cell.a, cell.b, cell.start) => {
                last.end = cell.end;
            }
            _ => links.push(cell),
        }
    }
}

/// Плитки, которых касается проекция треугольника. [`BakeError::IndexTooLarge`], если их больше
/// `limit`, [`BakeError::InvalidGeometry`], если вершины не конечны или слишком далеки.
pub fn triangle_tiles(
    triangle: &[DVec3; 3],
    config: NavConfig,
    limit: usize,
) -> Result<Vec<[i64; 2]>, BakeError> {
    let size = TILE_CELLS as f64 * f64::from(config.cell_size);
    let slack = f64::from(config.cell_size) * 1.0e-3;
    let range = |points: &[DVec3], axis: usize| {
        let values = points.iter().map(|point| point[axis]);
        let low = values.clone().fold(f64::INFINITY, f64::min) - slack;
        let high = values.fold(f64::NEG_INFINITY, f64::max) + slack;
        ((low / size).floor(), (high / size).floor())
    };
    let (first, last) = range(triangle, 2);
    let (left, right) = range(triangle, 0);
    if !triangle.iter().all(|point| point.is_finite())
        || !in_world([left as i64, first as i64])
        || !in_world([right as i64, last as i64])
    {
        return Err(BakeError::InvalidGeometry);
    }
    let mut tiles = Vec::new();
    if last - first >= limit as f64 {
        return Err(BakeError::IndexTooLarge);
    }
    for z in first as i64..=last as i64 {
        let row = clip(
            triangle,
            2,
            z as f64 * size - slack,
            (z + 1) as f64 * size + slack,
        );
        if row.is_empty() {
            continue;
        }
        let (start, end) = range(&row, 0);
        if end - start >= (limit - tiles.len()) as f64 {
            return Err(BakeError::IndexTooLarge);
        }
        tiles.extend((start as i64..=end as i64).map(|x| [x, z]));
    }
    Ok(tiles)
}
#[cfg(test)]
mod tests;
