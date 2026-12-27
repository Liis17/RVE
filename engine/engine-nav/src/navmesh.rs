use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, VecDeque};

use glam::{Vec2, Vec3};

use crate::heightfield::{CompactHeightfield, CompactSpanRecord};
use crate::{BakeError, NavConfig};

pub const MAX_NAV_POLYGONS: usize = 65_535;
pub const MAX_DETAIL_TRIANGLES: usize = 1_000_000;
const MAX_NAV_PORTALS: usize = MAX_NAV_POLYGONS * 8;

/// Выпуклая навигационная поверхность и её detail-треугольники.
///
/// Вершины основного полигона идут против часовой стрелки в плоскости XZ.
#[derive(Clone, Debug, PartialEq)]
pub struct NavPolygon {
    /// Индексы вершин основного выпуклого полигона.
    pub vertices: Vec<u32>,
    /// Идентификатор watershed-региона.
    pub region: u32,
    /// Индексы треугольников detail mesh в общей таблице вершин сетки.
    pub detail_triangles: Vec<[u32; 3]>,
}

/// Переход между соседними полигонами по общему отрезку.
///
/// `left` и `right` заданы относительно направления от полигона `from` к `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavPortal {
    pub from: u32,
    pub to: u32,
    pub left: Vec3,
    pub right: Vec3,
}

/// Запечённая однотайловая навигационная сетка.
#[derive(Clone, Debug, PartialEq)]
pub struct NavMesh {
    pub config: NavConfig,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub input_hash: [u8; 32],
    pub vertices: Vec<Vec3>,
    pub polygons: Vec<NavPolygon>,
    pub portals: Vec<NavPortal>,
}

#[derive(Clone, Debug)]
struct RegionNode {
    cell_x: usize,
    cell_z: usize,
    floor: f32,
    neighbors: Vec<usize>,
    region: u32,
    /// Порядковый номер поверхности региона внутри одной XZ-ячейки.
    layer: usize,
}

/// Прямоугольник ячеек одного региона и слоя, покрытый одним полигоном.
#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: usize,
    z0: usize,
    x1: usize,
    z1: usize,
    region: u32,
}

/// Угол прямоугольника: индекс прямоугольника и координаты угла в сетке ячеек.
type RectCorner = (usize, usize, usize);

/// Высоты клеток, покрытых прямоугольниками: ключ — прямоугольник и координаты клетки.
type RectCellHeights = HashMap<RectCorner, f32>;

impl NavMesh {
    pub(crate) fn bake(field: CompactHeightfield, config: NavConfig) -> Result<Self, BakeError> {
        config.validate()?;
        let records = field.records();
        if records.is_empty() {
            return Err(BakeError::EmptyGeometry);
        }
        let detail_triangle_count = records
            .len()
            .checked_mul(2)
            .ok_or(BakeError::DetailTriangleBudgetExceeded)?;
        if detail_triangle_count > MAX_DETAIL_TRIANGLES {
            return Err(BakeError::DetailTriangleBudgetExceeded);
        }

        let (width, depth) = field.dimensions();
        let mut nodes: Vec<RegionNode> = records
            .iter()
            .map(|record| RegionNode {
                cell_x: record.cell_x,
                cell_z: record.cell_z,
                floor: record.floor,
                neighbors: Vec::with_capacity(4),
                region: 0,
                layer: 0,
            })
            .collect();
        connect_nodes(&mut nodes, &records, width, depth, config.max_climb);
        let region_count = watershed_regions(&mut nodes, config);
        if region_count == 0 {
            return Err(BakeError::EmptyGeometry);
        }
        assign_layers(&mut nodes);

        let (rectangles, node_rect) = cover_regions(&nodes, field.cell_size(), config)?;
        let heights = rect_cell_heights(&nodes, &node_rect);
        let mut vertices = Vec::new();
        let mut vertex_map: HashMap<RectCorner, u32> = HashMap::new();
        let mut polygons = Vec::with_capacity(rectangles.len());
        for (rect_index, rect) in rectangles.iter().enumerate() {
            let mut corner = |x: usize, z: usize| {
                corner_vertex(
                    &field,
                    &heights,
                    (rect_index, x, z),
                    &mut vertices,
                    &mut vertex_map,
                )
            };
            let polygon_vertices = vec![
                corner(rect.x0, rect.z0),
                corner(rect.x1, rect.z0),
                corner(rect.x1, rect.z1),
                corner(rect.x0, rect.z1),
            ];
            let mut detail_triangles =
                Vec::with_capacity((rect.x1 - rect.x0) * (rect.z1 - rect.z0) * 2);
            for z in rect.z0..rect.z1 {
                for x in rect.x0..rect.x1 {
                    let a = corner(x, z);
                    let b = corner(x + 1, z);
                    let c = corner(x + 1, z + 1);
                    let d = corner(x, z + 1);
                    detail_triangles.push([a, b, c]);
                    detail_triangles.push([a, c, d]);
                }
            }
            polygons.push(NavPolygon {
                vertices: polygon_vertices,
                region: rect.region,
                detail_triangles,
            });
        }

        let portals = build_portals(&nodes, &node_rect, &rectangles, &field, config.max_climb);
        if portals.len() > MAX_NAV_PORTALS {
            return Err(BakeError::PolygonBudgetExceeded);
        }
        let (bounds_min, bounds_max) = field.bounds();
        Ok(Self {
            config,
            bounds_min,
            bounds_max,
            input_hash: [0; 32],
            vertices,
            polygons,
            portals,
        })
    }

    /// Кодирует целую сетку. Файл сцены `.rvenav` записывает [`crate::bake_tiles`].
    pub fn to_bytes(&self) -> Result<Vec<u8>, crate::NavFormatError> {
        crate::navmesh_format::encode(self)
    }

    /// Разбирает и проверяет результат [`Self::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, crate::NavFormatError> {
        crate::navmesh_format::decode(bytes)
    }

    pub fn detail_triangle_count(&self) -> usize {
        self.polygons
            .iter()
            .map(|polygon| polygon.detail_triangles.len())
            .sum()
    }
}

fn connect_nodes(
    nodes: &mut [RegionNode],
    records: &[CompactSpanRecord],
    width: usize,
    depth: usize,
    max_climb: f32,
) {
    let mut cells = HashMap::<(usize, usize), Vec<usize>>::new();
    for (index, record) in records.iter().enumerate() {
        cells
            .entry((record.cell_x, record.cell_z))
            .or_default()
            .push(index);
    }
    let mut connections = vec![Vec::with_capacity(4); nodes.len()];
    for (index, record) in records.iter().enumerate() {
        let neighbors = [
            record.cell_x.checked_sub(1).map(|x| (x, record.cell_z)),
            (record.cell_x + 1 < width).then_some((record.cell_x + 1, record.cell_z)),
            record.cell_z.checked_sub(1).map(|z| (record.cell_x, z)),
            (record.cell_z + 1 < depth).then_some((record.cell_x, record.cell_z + 1)),
        ];
        for neighbor in neighbors.into_iter().flatten() {
            if let Some(other_nodes) = cells.get(&neighbor) {
                for &other_index in other_nodes {
                    if (records[other_index].floor - record.floor).abs() <= max_climb {
                        connections[index].push(other_index);
                    }
                }
            }
        }
        connections[index].sort_unstable();
        connections[index].dedup();
    }
    for (node, mut neighbors) in nodes.iter_mut().zip(connections) {
        neighbors.shrink_to_fit();
        node.neighbors = neighbors;
    }
}

fn watershed_regions(nodes: &mut [RegionNode], config: NavConfig) -> u32 {
    if nodes.is_empty() {
        return 0;
    }
    let mut distance = vec![u32::MAX; nodes.len()];
    let mut queue = VecDeque::new();
    for (index, node) in nodes.iter().enumerate() {
        let mut has_neighbor = [false; 4];
        for &neighbor in &node.neighbors {
            let other = &nodes[neighbor];
            let direction = if other.cell_x + 1 == node.cell_x {
                Some(0)
            } else if other.cell_x == node.cell_x + 1 {
                Some(1)
            } else if other.cell_z + 1 == node.cell_z {
                Some(2)
            } else if other.cell_z == node.cell_z + 1 {
                Some(3)
            } else {
                None
            };
            if let Some(direction) = direction {
                has_neighbor[direction] = true;
            }
        }
        if has_neighbor.iter().any(|has| !has) {
            distance[index] = 0;
            queue.push_back(index);
        }
    }
    while let Some(index) = queue.pop_front() {
        let next_distance = distance[index].saturating_add(1);
        for &neighbor in &nodes[index].neighbors {
            if distance[neighbor] == u32::MAX {
                distance[neighbor] = next_distance;
                queue.push_back(neighbor);
            }
        }
    }

    let mut plateau_seen = vec![false; nodes.len()];
    let mut peaks = Vec::new();
    for start in 0..nodes.len() {
        if plateau_seen[start] {
            continue;
        }
        let level = distance[start];
        let mut plateau = Vec::new();
        let mut greater_neighbor = false;
        plateau_seen[start] = true;
        queue.push_back(start);
        while let Some(index) = queue.pop_front() {
            plateau.push(index);
            for &neighbor in &nodes[index].neighbors {
                if distance[neighbor] > level {
                    greater_neighbor = true;
                } else if distance[neighbor] == level && !plateau_seen[neighbor] {
                    plateau_seen[neighbor] = true;
                    queue.push_back(neighbor);
                }
            }
        }
        if !greater_neighbor {
            peaks.push(*plateau.iter().min().expect("plateau is nonempty"));
        }
    }
    peaks.sort_unstable();
    peaks.dedup();
    if peaks.is_empty() {
        peaks.push(0);
    }

    let mut best = vec![(u32::MAX, u32::MAX); nodes.len()];
    let mut heap = BinaryHeap::new();
    for (offset, &peak) in peaks.iter().enumerate() {
        let region = offset as u32 + 1;
        best[peak] = (0, region);
        heap.push(Reverse((0_u32, region, peak)));
    }
    while let Some(Reverse((cost, region, index))) = heap.pop() {
        if best[index] != (cost, region) {
            continue;
        }
        for &neighbor in &nodes[index].neighbors {
            let candidate = (cost.saturating_add(1), region);
            if candidate < best[neighbor] {
                best[neighbor] = candidate;
                heap.push(Reverse((candidate.0, candidate.1, neighbor)));
            }
        }
    }
    for (node, (_, region)) in nodes.iter_mut().zip(best) {
        node.region = region;
    }

    merge_small_regions(
        nodes,
        config.region_min_size as usize,
        config.region_merge_size as usize,
    );
    compact_region_ids(nodes)
}

fn merge_small_regions(nodes: &mut [RegionNode], minimum: usize, merge: usize) {
    let mut sizes = BTreeMap::<u32, usize>::new();
    for node in nodes.iter().filter(|node| node.region != 0) {
        *sizes.entry(node.region).or_default() += 1;
    }
    let small_regions: Vec<u32> = sizes
        .iter()
        .filter_map(|(&region, &size)| (size < merge).then_some(region))
        .collect();
    for region in small_regions {
        let size = sizes.get(&region).copied().unwrap_or(0);
        if size < minimum {
            for node in nodes.iter_mut().filter(|node| node.region == region) {
                node.region = 0;
            }
            continue;
        }
        let mut adjacent = BTreeMap::<u32, usize>::new();
        for node_index in 0..nodes.len() {
            if nodes[node_index].region != region {
                continue;
            }
            for &neighbor in &nodes[node_index].neighbors {
                let other = nodes[neighbor].region;
                if other != 0 && other != region {
                    *adjacent.entry(other).or_default() += 1;
                }
            }
        }
        let target =
            adjacent
                .into_iter()
                .max_by(|(left_id, left_count), (right_id, right_count)| {
                    left_count
                        .cmp(right_count)
                        .then_with(|| sizes.get(left_id).cmp(&sizes.get(right_id)))
                        .then_with(|| right_id.cmp(left_id))
                });
        if let Some((target, _)) = target {
            for node in nodes.iter_mut().filter(|node| node.region == region) {
                node.region = target;
            }
        }
    }
}

fn compact_region_ids(nodes: &mut [RegionNode]) -> u32 {
    let mut ids = BTreeMap::new();
    for node in nodes.iter().filter(|node| node.region != 0) {
        ids.entry(node.region).or_insert(0_u32);
    }
    for (index, value) in ids.values_mut().enumerate() {
        *value = index as u32 + 1;
    }
    for node in nodes.iter_mut() {
        if let Some(&region) = ids.get(&node.region) {
            node.region = region;
        } else {
            node.region = 0;
        }
    }
    ids.len() as u32
}

/// Нумерует поверхности одного региона внутри XZ-ячейки по возрастанию высоты.
fn assign_layers(nodes: &mut [RegionNode]) {
    let mut by_cell = BTreeMap::<(u32, usize, usize), Vec<usize>>::new();
    for (index, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.region != 0)
    {
        by_cell
            .entry((node.region, node.cell_x, node.cell_z))
            .or_default()
            .push(index);
    }
    for indices in by_cell.values() {
        for (layer, &index) in indices.iter().enumerate() {
            nodes[index].layer = layer;
        }
    }
}

/// Покрывает регионы непересекающимися прямоугольниками ячеек.
///
/// Прямоугольник растёт по X, затем по Z, пока соседние ячейки того же региона и слоя
/// связаны подъёмом не выше `max_climb`. Сторона ограничена `edge_max_len`.
fn cover_regions(
    nodes: &[RegionNode],
    cell_size: f32,
    config: NavConfig,
) -> Result<(Vec<Rect>, Vec<usize>), BakeError> {
    let mut layers = BTreeMap::<(u32, usize), BTreeMap<(usize, usize), usize>>::new();
    for (index, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.region != 0)
    {
        layers
            .entry((node.region, node.layer))
            .or_default()
            .insert((node.cell_z, node.cell_x), index);
    }
    // Прямоугольник растёт только между клетками почти одной высоты: ступень выше
    // 2·cell_height делит покрытие, поэтому плоскость полигона не смешивает этажи.
    let rect_step = 2.0 * config.cell_height;
    let max_side = ((config.edge_max_len / cell_size) + 1.0e-3)
        .floor()
        .max(1.0) as usize;
    let mut rectangles = Vec::new();
    let mut node_rect = vec![usize::MAX; nodes.len()];
    for ((region, _layer), cells) in layers {
        let mut used = BTreeSet::new();
        for (&(z, x), &start_node) in &cells {
            if used.contains(&(z, x)) {
                continue;
            }
            let mut x1 = x + 1;
            let mut previous = start_node;
            while x1 - x < max_side {
                let Some(&candidate) = cells.get(&(z, x1)) else {
                    break;
                };
                if used.contains(&(z, x1))
                    || !height_neighbors(nodes[previous].floor, nodes[candidate].floor, rect_step)
                {
                    break;
                }
                previous = candidate;
                x1 += 1;
            }
            let mut z1 = z + 1;
            while z1 - z < max_side {
                let row_matches = (x..x1).all(|test_x| {
                    match (cells.get(&(z1 - 1, test_x)), cells.get(&(z1, test_x))) {
                        (Some(&below), Some(&above)) => {
                            !used.contains(&(z1, test_x))
                                && height_neighbors(
                                    nodes[below].floor,
                                    nodes[above].floor,
                                    rect_step,
                                )
                        }
                        _ => false,
                    }
                });
                if !row_matches {
                    break;
                }
                z1 += 1;
            }
            for used_z in z..z1 {
                for used_x in x..x1 {
                    used.insert((used_z, used_x));
                    if let Some(&node) = cells.get(&(used_z, used_x)) {
                        node_rect[node] = rectangles.len();
                    }
                }
            }
            rectangles.push(Rect {
                x0: x,
                z0: z,
                x1,
                z1,
                region,
            });
            if rectangles.len() > MAX_NAV_POLYGONS {
                return Err(BakeError::PolygonBudgetExceeded);
            }
        }
    }
    Ok((rectangles, node_rect))
}

/// Высоты клеток каждого прямоугольника: только клеток самого прямоугольника.
///
/// Углы прямоугольника не смешивают поверхности соседних прямоугольников, поэтому
/// полигон остаётся плоским между собственными клетками.
fn rect_cell_heights(nodes: &[RegionNode], node_rect: &[usize]) -> RectCellHeights {
    nodes
        .iter()
        .enumerate()
        .filter(|(index, _)| node_rect[*index] != usize::MAX)
        .map(|(index, node)| ((node_rect[index], node.cell_x, node.cell_z), node.floor))
        .collect()
}

/// Высота угла — среднее высот клеток прямоугольника, касающихся угла.
fn corner_height(heights: &RectCellHeights, rect: usize, x: usize, z: usize) -> f32 {
    let mut sum = 0.0_f32;
    let mut count = 0_u32;
    for cell_z in [z.checked_sub(1), Some(z)].into_iter().flatten() {
        for cell_x in [x.checked_sub(1), Some(x)].into_iter().flatten() {
            if let Some(&floor) = heights.get(&(rect, cell_x, cell_z)) {
                sum += floor;
                count += 1;
            }
        }
    }
    if count == 0 { 0.0 } else { sum / count as f32 }
}

fn corner_vertex(
    field: &CompactHeightfield,
    heights: &RectCellHeights,
    key: RectCorner,
    vertices: &mut Vec<Vec3>,
    vertex_map: &mut HashMap<RectCorner, u32>,
) -> u32 {
    if let Some(&index) = vertex_map.get(&key) {
        return index;
    }
    let (rect, x, z) = key;
    let xz = field.world_at_cell_corner(x, z);
    let index = vertices.len() as u32;
    vertices.push(Vec3::new(xz.x, corner_height(heights, rect, x, z), xz.y));
    vertex_map.insert(key, index);
    index
}

/// Порталы между полигонами: одно прямолинейное общее ребро на пару полигонов и линию шва.
///
/// Соседние клетки одного шва сливаются в один портал; иначе funnel ограничивался бы одной
/// клеткой перехода. `left` и `right` заданы относительно направления от `from` к `to`,
/// где `from` — полигон с меньшим индексом.
fn build_portals(
    nodes: &[RegionNode],
    node_rect: &[usize],
    rectangles: &[Rect],
    field: &CompactHeightfield,
    max_climb: f32,
) -> Vec<NavPortal> {
    // (from, to, вдоль X, линия шва) -> (начало, конец вдоль шва, сумма высот, число клеток)
    let mut seams = BTreeMap::<(usize, usize, bool, usize), (usize, usize, f32, u32)>::new();
    for (index, node) in nodes.iter().enumerate() {
        for &neighbor in &node.neighbors {
            let other = &nodes[neighbor];
            let along_x = other.cell_x == node.cell_x + 1 && other.cell_z == node.cell_z;
            let along_z = other.cell_x == node.cell_x && other.cell_z == node.cell_z + 1;
            if !along_x && !along_z {
                continue;
            }
            let from = node_rect[index];
            let to = node_rect[neighbor];
            if from == usize::MAX || to == usize::MAX || from == to {
                continue;
            }
            if !height_neighbors(node.floor, other.floor, max_climb) {
                continue;
            }
            let (line, start) = if along_x {
                (node.cell_x + 1, node.cell_z)
            } else {
                (node.cell_z + 1, node.cell_x)
            };
            let entry = seams
                .entry((from.min(to), from.max(to), along_x, line))
                .or_insert((start, start + 1, 0.0, 0));
            entry.0 = entry.0.min(start);
            entry.1 = entry.1.max(start + 1);
            entry.2 += (node.floor + other.floor) * 0.5;
            entry.3 += 1;
        }
    }
    seams
        .into_iter()
        .map(
            |((from, to, along_x, line), (start, end, floor_sum, count))| {
                let corner = |along: usize| {
                    if along_x {
                        field.world_at_cell_corner(line, along)
                    } else {
                        field.world_at_cell_corner(along, line)
                    }
                };
                let first = corner(start);
                let last = corner(end);
                let direction =
                    rect_center(&rectangles[to], field) - rect_center(&rectangles[from], field);
                let middle = (first + last) * 0.5;
                let (left, right) = if cross2(direction, first - middle) > 0.0 {
                    (first, last)
                } else {
                    (last, first)
                };
                let y = floor_sum / count as f32;
                NavPortal {
                    from: from as u32,
                    to: to as u32,
                    left: Vec3::new(left.x, y, left.y),
                    right: Vec3::new(right.x, y, right.y),
                }
            },
        )
        .collect()
}

fn rect_center(rect: &Rect, field: &CompactHeightfield) -> Vec2 {
    (field.world_at_cell_corner(rect.x0, rect.z0) + field.world_at_cell_corner(rect.x1, rect.z1))
        * 0.5
}

fn cross2(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

fn height_neighbors(left: f32, right: f32, max_climb: f32) -> bool {
    (left - right).abs() <= max_climb
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heightfield::Heightfield;
    use crate::{ConvexVolume, NavConfig, Triangle, bake_compact_heightfield};
    use glam::Vec2;

    fn bake_mesh(
        geometry: &[Triangle],
        volumes: &[ConvexVolume],
        cfg: NavConfig,
    ) -> Result<NavMesh, BakeError> {
        let source = Heightfield::rasterize(geometry, cfg)?;
        let field = source.compact(volumes, cfg)?;
        NavMesh::bake(field, cfg)
    }

    fn rectangle(x0: f32, x1: f32, z0: f32, z1: f32, y_at_x: impl Fn(f32) -> f32) -> Vec<Triangle> {
        let a = Vec3::new(x0, y_at_x(x0), z0);
        let b = Vec3::new(x1, y_at_x(x1), z0);
        let c = Vec3::new(x1, y_at_x(x1), z1);
        let d = Vec3::new(x0, y_at_x(x0), z1);
        vec![Triangle::new(a, c, b), Triangle::new(a, d, c)]
    }

    fn config() -> NavConfig {
        NavConfig {
            cell_size: 0.2,
            cell_height: 0.05,
            agent_radius: 0.0,
            region_min_size: 1,
            region_merge_size: 1,
            ..NavConfig::default()
        }
    }

    fn polygon_points(mesh: &NavMesh, polygon: &NavPolygon) -> Vec<Vec3> {
        polygon
            .vertices
            .iter()
            .map(|&index| mesh.vertices[index as usize])
            .collect()
    }

    #[test]
    fn bake_produces_convex_counterclockwise_polygons_and_detail_mesh() {
        let geometry = rectangle(0.0, 6.0, 0.0, 6.0, |_| 0.0);
        let field = bake_compact_heightfield(&geometry, &[], config()).unwrap();
        let expected_triangles = field.walkable_span_count() * 2;
        let expected_area = field.walkable_span_count() as f32 * config().cell_size.powi(2);
        let mesh = bake_mesh(&geometry, &[], config()).unwrap();
        let mut area = 0.0;
        for polygon in &mesh.polygons {
            assert!(polygon.vertices.len() <= 6);
            let points: Vec<Vec2> = polygon_points(&mesh, polygon)
                .iter()
                .map(|point| Vec2::new(point.x, point.z))
                .collect();
            for index in 0..points.len() {
                let a = points[index];
                let b = points[(index + 1) % points.len()];
                let c = points[(index + 2) % points.len()];
                assert!((b - a).perp_dot(c - b) > 0.0);
            }
            for index in 1..points.len() - 1 {
                area += (points[index] - points[0])
                    .perp_dot(points[index + 1] - points[0])
                    .abs()
                    * 0.5;
            }
        }
        assert!((area - expected_area).abs() < 0.1);
        assert_eq!(mesh.polygons.len(), 1);
        assert_eq!(mesh.detail_triangle_count(), expected_triangles);
    }

    #[test]
    fn contour_hole_is_tiled_without_overlapping_the_exclusion() {
        let volume = ConvexVolume::new(
            vec![
                Vec2::new(2.0, 2.0),
                Vec2::new(4.0, 2.0),
                Vec2::new(4.0, 4.0),
                Vec2::new(2.0, 4.0),
            ],
            -0.1,
            0.1,
            0.0,
        );
        let cfg = config();
        let mesh = bake_mesh(&rectangle(0.0, 6.0, 0.0, 6.0, |_| 0.0), &[volume], cfg).unwrap();
        assert!(mesh.polygons.len() > 1);
        let boxes: Vec<[f32; 4]> = mesh
            .polygons
            .iter()
            .map(|polygon| {
                let points = polygon_points(&mesh, polygon);
                assert!(polygon.vertices.len() <= 6);
                let min_x = points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
                let max_x = points.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
                let min_z = points.iter().map(|p| p.z).fold(f32::INFINITY, f32::min);
                let max_z = points.iter().map(|p| p.z).fold(f32::NEG_INFINITY, f32::max);
                [min_x, max_x, min_z, max_z]
            })
            .collect();
        for &[min_x, max_x, min_z, max_z] in &boxes {
            assert!(!(min_x < 4.0 && max_x > 2.0 && min_z < 4.0 && max_z > 2.0));
        }
        for (index, a) in boxes.iter().enumerate() {
            for b in &boxes[index + 1..] {
                let overlap = a[0] < b[1] && b[0] < a[1] && a[2] < b[3] && b[2] < a[3];
                assert!(!overlap, "polygon boxes {a:?} and {b:?} overlap");
            }
        }
    }

    #[test]
    fn stacked_floors_become_separate_polygons_with_their_own_heights() {
        let mut geometry = rectangle(0.0, 2.0, 0.0, 2.0, |_| 0.0).to_vec();
        geometry.extend(rectangle(0.0, 2.0, 0.0, 2.0, |_| 1.0));
        let cfg = NavConfig {
            agent_height: 0.5,
            ..config()
        };
        let mesh = bake_mesh(&geometry, &[], cfg).unwrap();
        assert_eq!(mesh.polygons.len(), 2);
        let mut heights: Vec<f32> = mesh.vertices.iter().map(|vertex| vertex.y).collect();
        heights.sort_by(f32::total_cmp);
        heights.dedup_by(|a, b| (*a - *b).abs() < 1.0e-6);
        assert_eq!(heights, vec![0.0, 1.0]);
    }

    #[test]
    fn detail_vertices_follow_a_ramp_within_cell_height() {
        let slope = 20.0_f32.to_radians().tan();
        let geometry = rectangle(0.0, 4.0, 0.0, 2.0, |x| slope * x);
        let mesh = bake_mesh(&geometry, &[], config()).unwrap();
        for vertex in &mesh.vertices {
            assert!(
                (vertex.y - slope * vertex.x).abs() <= config().cell_height * 1.1,
                "vertex {vertex:?} expected y {}",
                slope * vertex.x
            );
        }
    }

    #[test]
    fn polygon_budget_is_reported_instead_of_allocating_unbounded_output() {
        let cfg = NavConfig {
            edge_max_len: 0.2,
            ..config()
        };
        let geometry = rectangle(0.0, 102.0, 0.0, 102.0, |_| 0.0);
        assert_eq!(
            bake_mesh(&geometry, &[], cfg).unwrap_err(),
            BakeError::PolygonBudgetExceeded
        );
    }
}
