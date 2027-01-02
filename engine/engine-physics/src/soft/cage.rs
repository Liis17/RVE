//! Построение тетраэдральной сетки по модели и привязка её вершин к узлам.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use glam::{Mat3, Quat, UVec3, Vec3};

use super::SoftBodyError;
use super::surface::{MAX_COORDINATE, Surface, triangle_crosses_box};

pub const MAX_SOFT_INPUT_VERTICES: usize = 262_144;
pub const MAX_SOFT_INPUT_TRIANGLES: usize = 524_288;
pub const MAX_SOFT_REGIONS: usize = 32;
pub const MIN_SOFT_RESOLUTION: u32 = 2;
pub const MAX_SOFT_RESOLUTION: u32 = 48;
pub const MAX_SOFT_NODES: usize = 32_768;
/// Предел работы на одну зону: ячейки в рамках треугольников, а при поиске внутренности —
/// просмотренные узлы дерева и треугольники. Плотной модели у пределов входа хватает половины, а
/// длинные косые треугольники без предела заняли бы часы.
pub const MAX_SOFT_BUILD_WORK: u64 = 300_000_000;

/// Winding number, с которого точка считается внутренней. Знак не важен: он зависит от обхода.
const INSIDE: f64 = 0.5;
/// Ближе к [`INSIDE`] решение ненадёжно.
const AMBIGUITY: f64 = 0.2;
/// Меньшая доля заполнения сделала бы узлы поверхности слишком лёгкими для контактов.
const MIN_FILL: f32 = 0.125;
/// Мельче этого объём тетраэдра и обратная матрица его рёбер теряют точность в `f32`.
const MIN_CELL: f32 = 1.0e-6;
/// Во сколько раз ячейка крупнее шага `f32` у самой дальней координаты сетки. Тогда округление
/// узлов не меняет форму ячейки больше чем на доли процента.
const CELL_PRECISION: f32 = 256.0;
const NO_REGION: u32 = u32::MAX;

/// Пять тетраэдров ячейки; биты номера угла — смещения по x, y и z. Соседние ячейки берут
/// зеркальные разбиения, поэтому диагонали общих граней совпадают.
const CELL_TETRAHEDRA: [[[usize; 4]; 5]; 2] = [
    [
        [0, 3, 5, 6],
        [1, 0, 3, 5],
        [2, 0, 3, 6],
        [4, 0, 5, 6],
        [7, 3, 5, 6],
    ],
    [
        [1, 2, 4, 7],
        [0, 1, 2, 4],
        [3, 1, 2, 7],
        [5, 1, 4, 7],
        [6, 2, 4, 7],
    ],
];

/// Что считать внутренностью зоны.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RegionInterior {
    /// Внутренность модели.
    #[default]
    Mesh,
    /// Весь эллипсоид. Явная замена для моделей, у которых внутренность не определить.
    Ellipsoid,
}

/// Мягкая зона: эллипсоид в координатах модели.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoftRegion {
    pub center: Vec3,
    pub rotation: Quat,
    pub radii: Vec3,
    /// Доля радиуса, на которой мягкость плавно падает от 1 до 0 на границе. В диапазоне (0, 1].
    pub falloff: f32,
    pub interior: RegionInterior,
}

impl SoftRegion {
    /// Мягкость в точке модели: 1 внутри, 0 на границе и дальше.
    pub fn softness(&self, point: Vec3) -> f32 {
        let depth = ((1.0 - self.radius_at(point)) / self.falloff).clamp(0.0, 1.0);
        depth * depth * (3.0 - 2.0 * depth)
    }

    /// Расстояние от центра в долях радиуса.
    fn radius_at(&self, point: Vec3) -> f32 {
        (self.rotation.inverse() * (point - self.center) / self.radii).length()
    }

    fn is_valid(&self) -> bool {
        self.center.is_finite()
            && self.center.abs().max_element() <= MAX_COORDINATE
            && self.rotation.is_finite()
            && self.rotation.is_normalized()
            && self.radii.is_finite()
            && self.radii.min_element() >= 1.0e-4
            && self.radii.max_element() <= 1.0e4
            && self.falloff > 0.0
            && self.falloff <= 1.0
    }
}

/// Привязка вершины модели: её место в сетке — сумма `weights[i] · nodes[i]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoftVertex {
    /// Номер вершины во входной модели.
    pub vertex: u32,
    pub nodes: [u32; 4],
    pub weights: [f32; 4],
    pub softness: f32,
}

/// Замечания, не мешающие построить сетку.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CageDiagnostics {
    /// Ячейки, внутренность которых определена ненадёжно: рядом отверстие модели.
    pub ambiguous_cells: usize,
    /// Сваренные вершины внутри эллипсоида, которые не связаны с зоной по поверхности.
    pub skipped_vertices: usize,
    /// Число несвязанных частей сетки.
    pub parts: usize,
}

/// Сетка одного мягкого тела в координатах модели.
#[derive(Clone, Debug, PartialEq)]
pub struct SoftCage {
    pub(super) nodes: Vec<Vec3>,
    pub(super) softness: Vec<f32>,
    pub(super) tetrahedra: Vec<[u32; 4]>,
    /// Доля объёма тетраэдра, занятая моделью: масса и упругость считаются по ней.
    pub(super) fill: Vec<f32>,
    vertices: Vec<SoftVertex>,
    cell_size: f32,
    diagnostics: CageDiagnostics,
}

impl SoftCage {
    pub fn nodes(&self) -> &[Vec3] {
        &self.nodes
    }

    /// Мягкость узлов. Узел с нулём закреплён.
    pub fn softness(&self) -> &[f32] {
        &self.softness
    }

    pub fn tetrahedra(&self) -> &[[u32; 4]] {
        &self.tetrahedra
    }

    /// Привязки вершин с ненулевой мягкостью по возрастанию номера вершины.
    pub fn vertices(&self) -> &[SoftVertex] {
        &self.vertices
    }

    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    pub fn diagnostics(&self) -> CageDiagnostics {
        self.diagnostics
    }

    /// Столбцы — рёбра тетраэдра из первого узла.
    pub(super) fn edges(&self, tetrahedron: [u32; 4]) -> Mat3 {
        let [a, b, c, d] = tetrahedron.map(|node| self.nodes[node as usize]);
        Mat3::from_cols(b - a, c - a, d - a)
    }
}

/// Сетка всей модели: закреплённых узлов нет. `resolution` — число ячеек вдоль длинной стороны.
pub fn build_soft_volume(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    resolution: u32,
) -> Result<SoftCage, SoftBodyError> {
    check_resolution(resolution)?;
    let surface = Surface::new(positions, triangles)?;
    let (min, max) = surface.points.iter().fold(
        (Vec3::INFINITY, Vec3::NEG_INFINITY),
        |(min, max), &point| (min.min(point), max.max(point)),
    );
    let owners = vec![0; surface.points.len()];
    Builder {
        surface: &surface,
        owners: &owners,
        index: 0,
        region: None,
        grid: Grid::new(
            min.midpoint(max),
            Quat::IDENTITY,
            (max - min) * 0.5,
            resolution,
        )
        .ok_or(SoftBodyError::UnrepresentableGrid { region: 0 })?,
    }
    .build(0)
}

/// По одной независимой сетке на зону, в порядке списка. Спорную вершину получает зона, ближайшая
/// по поверхности, при равенстве — первая. `resolution` — число ячеек вдоль длинной оси зоны.
pub fn build_soft_regions(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    regions: &[SoftRegion],
    resolution: u32,
) -> Result<Vec<SoftCage>, SoftBodyError> {
    check_resolution(resolution)?;
    if regions.is_empty() {
        return Err(SoftBodyError::NoRegions);
    }
    if regions.len() > MAX_SOFT_REGIONS {
        return Err(SoftBodyError::TooManyRegions);
    }
    if let Some(region) = regions.iter().position(|region| !region.is_valid()) {
        return Err(SoftBodyError::InvalidRegion { region });
    }
    let surface = Surface::new(positions, triangles)?;
    let owners = assign_owners(&surface, regions);
    regions
        .iter()
        .enumerate()
        .map(|(index, region)| {
            let skipped = surface
                .points
                .iter()
                .zip(&owners)
                .filter(|&(&point, &owner)| owner == NO_REGION && region.softness(point) > 0.0)
                .count();
            Builder {
                surface: &surface,
                owners: &owners,
                index: index as u32,
                region: Some(region),
                grid: Grid::new(region.center, region.rotation, region.radii, resolution)
                    .ok_or(SoftBodyError::UnrepresentableGrid { region: index })?,
            }
            .build(skipped)
        })
        .collect()
}

fn check_resolution(resolution: u32) -> Result<(), SoftBodyError> {
    if (MIN_SOFT_RESOLUTION..=MAX_SOFT_RESOLUTION).contains(&resolution) {
        Ok(())
    } else {
        Err(SoftBodyError::InvalidResolution)
    }
}

/// Владелец каждой сваренной вершины. Расстояние идёт по рёбрам поверхности внутри эллипсоида,
/// поэтому зона не захватывает соседнюю часть тела, которую задевает только эллипсоид. Отдельные
/// оболочки (например, одежда) не связаны рёбрами, и у каждой своя начальная вершина.
fn assign_owners(surface: &Surface, regions: &[SoftRegion]) -> Vec<u32> {
    let count = surface.points.len();
    let mut neighbors = vec![Vec::new(); count];
    let mut shells = DisjointSets::new(count);
    for &[a, b, c] in &surface.triangles {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            neighbors[from as usize].push(to);
            neighbors[to as usize].push(from);
            shells.union(from as usize, to as usize);
        }
    }

    let mut owners = vec![NO_REGION; count];
    let mut closest = vec![f32::INFINITY; count];
    for (index, region) in regions.iter().enumerate() {
        let inside: Vec<_> = surface
            .points
            .iter()
            .map(|&point| region.softness(point) > 0.0)
            .collect();
        // Начало своей оболочки — у ближайшей точки поверхности, а не у ближайшей вершины: при
        // редких вершинах ближе может оказаться соседняя часть тела за узким зазором.
        let nearest = surface.triangles[surface.nearest_triangle(region.center).0];
        let mut seeds: Vec<Option<((bool, f32), usize)>> = vec![None; count];
        for vertex in (0..count).filter(|&vertex| inside[vertex]) {
            let distance = surface.points[vertex].distance(region.center);
            let key = (!nearest.contains(&(vertex as u32)), distance);
            let seed = &mut seeds[shells.find(vertex)];
            if seed.is_none_or(|(best, _)| key < best) {
                *seed = Some((key, vertex));
            }
        }

        let mut distances = vec![f32::INFINITY; count];
        // Порядок битов неотрицательного `f32` совпадает с порядком чисел.
        let mut queue = BinaryHeap::new();
        for (_, seed) in seeds.into_iter().flatten() {
            distances[seed] = surface.points[seed].distance(region.center);
            queue.push(Reverse((distances[seed].to_bits(), seed)));
        }
        while let Some(Reverse((bits, vertex))) = queue.pop() {
            if bits != distances[vertex].to_bits() {
                continue;
            }
            for &next in &neighbors[vertex] {
                let next = next as usize;
                let distance =
                    distances[vertex] + surface.points[vertex].distance(surface.points[next]);
                if inside[next] && distance < distances[next] {
                    distances[next] = distance;
                    queue.push(Reverse((distance.to_bits(), next)));
                }
            }
        }
        for vertex in 0..count {
            if distances[vertex] < closest[vertex] {
                closest[vertex] = distances[vertex];
                owners[vertex] = index as u32;
            }
        }
    }
    owners
}

/// Кубические ячейки в осях зоны с началом координат в её центре.
struct Grid {
    center: Vec3,
    rotation: Quat,
    cell: f32,
    dims: UVec3,
    origin: Vec3,
}

impl Grid {
    /// `None`, если `f32` не различает узлы такой сетки в координатах модели.
    fn new(center: Vec3, rotation: Quat, half: Vec3, resolution: u32) -> Option<Self> {
        let cell = half.max_element() * 2.0 / resolution as f32;
        let farthest = center.abs().max_element() + half.length();
        if cell < MIN_CELL.max(farthest * f32::EPSILON * CELL_PRECISION) {
            return None;
        }
        let dims = (half * 2.0 / cell - 1.0e-3)
            .ceil()
            .as_uvec3()
            .max(UVec3::ONE);
        Some(Self {
            center,
            rotation,
            cell,
            dims,
            origin: dims.as_vec3() * cell * -0.5,
        })
    }

    fn to_local(&self, point: Vec3) -> Vec3 {
        self.rotation.inverse() * (point - self.center)
    }

    fn to_model(&self, local: Vec3) -> Vec3 {
        self.center + self.rotation * local
    }

    fn len(&self) -> usize {
        self.dims.element_product() as usize
    }

    fn index(&self, cell: UVec3) -> usize {
        ((cell.z * self.dims.y + cell.y) * self.dims.x + cell.x) as usize
    }

    fn coordinates(&self, index: usize) -> UVec3 {
        let index = index as u32;
        let layer = self.dims.x * self.dims.y;
        UVec3::new(
            index % self.dims.x,
            index % layer / self.dims.x,
            index / layer,
        )
    }

    fn cell_center(&self, cell: UVec3) -> Vec3 {
        self.origin + (cell.as_vec3() + 0.5) * self.cell
    }

    /// Ячейка локальной точки; точки за краем относятся к крайней.
    fn cell_at(&self, local: Vec3) -> UVec3 {
        ((local - self.origin) / self.cell)
            .floor()
            .max(Vec3::ZERO)
            .as_uvec3()
            .min(self.dims - 1)
    }

    fn range(&self, min: Vec3, max: Vec3) -> impl Iterator<Item = UVec3> + use<> {
        let (min, max) = (self.cell_at(min), self.cell_at(max));
        (min.z..=max.z).flat_map(move |z| {
            (min.y..=max.y).flat_map(move |y| (min.x..=max.x).map(move |x| UVec3::new(x, y, z)))
        })
    }
}

struct Builder<'a> {
    surface: &'a Surface,
    owners: &'a [u32],
    index: u32,
    /// `None` — вся модель.
    region: Option<&'a SoftRegion>,
    grid: Grid,
}

impl Builder<'_> {
    fn build(self, skipped_vertices: usize) -> Result<SoftCage, SoftBodyError> {
        let region = self.index as usize;
        let owned: Vec<_> = (0..self.surface.points.len())
            .filter(|&vertex| self.owners[vertex] == self.index)
            .collect();
        if owned.is_empty() {
            return Err(SoftBodyError::RegionMissesSurface { region });
        }
        let (mut fills, ambiguous_cells) = self.fill_cells()?;
        let cells: Vec<_> = owned
            .iter()
            .map(|&vertex| self.vertex_cell(self.surface.points[vertex], &mut fills))
            .collect();

        let mut cage = SoftCage {
            nodes: Vec::new(),
            softness: Vec::new(),
            tetrahedra: Vec::new(),
            fill: Vec::new(),
            vertices: Vec::new(),
            cell_size: self.grid.cell,
            diagnostics: CageDiagnostics {
                ambiguous_cells,
                skipped_vertices,
                parts: 0,
            },
        };
        let first_tetrahedra = self.split_cells(&fills, &mut cage)?;
        if cage.softness.iter().all(|&softness| softness == 0.0) {
            return Err(SoftBodyError::NoFreeNodes { region });
        }
        let mut parts = DisjointSets::new(cage.nodes.len());
        for tetrahedron in &cage.tetrahedra {
            for node in &tetrahedron[1..] {
                parts.union(tetrahedron[0] as usize, *node as usize);
            }
        }
        cage.diagnostics.parts = (0..cage.nodes.len())
            .filter(|&node| parts.find(node) == node)
            .count();

        let mut embedded = vec![None; self.surface.points.len()];
        for (vertex, cell) in owned.into_iter().zip(cells) {
            let point = self.surface.points[vertex];
            let (nodes, weights) = embed(&cage, first_tetrahedra[cell] as usize, point);
            embedded[vertex] = Some(SoftVertex {
                vertex: 0,
                nodes,
                weights,
                softness: self.region.map_or(1.0, |region| region.softness(point)),
            });
        }
        cage.vertices = self
            .surface
            .welded
            .iter()
            .enumerate()
            .filter_map(|(vertex, point)| {
                Some(SoftVertex {
                    vertex: vertex as u32,
                    ..embedded[(*point)? as usize]?
                })
            })
            .collect();
        Ok(cage)
    }

    /// Доля каждой ячейки, занятая этой зоной (0 — ячейки нет), и число спорных ячеек.
    fn fill_cells(&self) -> Result<(Vec<f32>, usize), SoftBodyError> {
        let grid = &self.grid;
        let region = self.index as usize;
        let ellipsoid = self
            .region
            .is_some_and(|region| region.interior == RegionInterior::Ellipsoid);
        if !ellipsoid && self.surface.is_flat() {
            return Err(SoftBodyError::NoInterior { region });
        }
        self.surface.work.set(0);
        let crossed = self.crossed_cells()?;
        let (mut inside_cells, mut ambiguous_cells) = (0, 0);
        let mut fills = vec![0.0; grid.len()];
        for (index, fill) in fills.iter_mut().enumerate() {
            let local = grid.cell_center(grid.coordinates(index));
            if !self.touches_region(local) {
                continue;
            }
            self.check_work()?;
            let center = grid.to_model(local);
            let inside = if ellipsoid {
                true
            } else {
                let winding = self.surface.winding(center).abs();
                if !crossed[index] && (winding - INSIDE).abs() < AMBIGUITY {
                    ambiguous_cells += 1;
                } else if winding > INSIDE + AMBIGUITY
                    && self.surface.nearest_triangle(center).1 > self.surface.tolerance
                {
                    // У листа без толщины winding number около 0,5, а на нём самом случаен.
                    inside_cells += 1;
                }
                winding > INSIDE
            };
            if crossed[index] {
                let samples = (0..8)
                    .filter(|&corner| {
                        let offset = (corner_offset(corner).as_vec3() - 0.5) * grid.cell * 0.5;
                        ellipsoid
                            || self.surface.winding(grid.to_model(local + offset)).abs() > INSIDE
                    })
                    .count();
                *fill = (samples as f32 / 8.0).max(MIN_FILL);
            } else if inside && !self.is_foreign(self.surface.nearest_triangle(center).0) {
                *fill = 1.0;
            }
        }
        if !ellipsoid && ambiguous_cells > inside_cells {
            return Err(SoftBodyError::AmbiguousInterior { region });
        }
        if !ellipsoid && inside_cells == 0 {
            return Err(SoftBodyError::NoInterior { region });
        }
        Ok((fills, ambiguous_cells))
    }

    /// Ячейки, через которые проходит поверхность зоны.
    fn crossed_cells(&self) -> Result<Vec<bool>, SoftBodyError> {
        let grid = &self.grid;
        let mut crossed = vec![false; grid.len()];
        // Грань, лежащая на границе ячеек, не должна добавлять пустой слой снаружи.
        let half = Vec3::splat(grid.cell * (0.5 - 1.0e-4));
        let boxes = || {
            (0..self.surface.triangles.len()).filter_map(|triangle| {
                let corners = self
                    .surface
                    .corners(triangle)
                    .map(|corner| grid.to_local(corner));
                let min = corners[0].min(corners[1]).min(corners[2]);
                let max = corners[0].max(corners[1]).max(corners[2]);
                let outside = min.cmpgt(-grid.origin).any() || max.cmplt(grid.origin).any();
                (!outside && !self.is_foreign(triangle)).then_some((corners, min, max))
            })
        };
        for (_, min, max) in boxes() {
            let size = grid.cell_at(max) - grid.cell_at(min) + 1;
            self.surface.add_work(size.element_product() as usize);
        }
        self.check_work()?;
        for (corners, min, max) in boxes() {
            for cell in grid.range(min, max) {
                let index = grid.index(cell);
                let center = grid.cell_center(cell);
                if !crossed[index]
                    && triangle_crosses_box(corners.map(|corner| corner - center), half)
                {
                    crossed[index] = true;
                }
            }
        }
        Ok(crossed)
    }

    fn check_work(&self) -> Result<(), SoftBodyError> {
        if self.surface.work.get() > MAX_SOFT_BUILD_WORK {
            return Err(SoftBodyError::TooComplex {
                region: self.index as usize,
            });
        }
        Ok(())
    }

    /// Треугольник целиком принадлежит другой зоне или части тела. Другая зона чужая и вне
    /// эллипсоида этой: иначе сетка на его краю заняла бы соседний выступ.
    fn is_foreign(&self, triangle: usize) -> bool {
        let Some(region) = self.region else {
            return false;
        };
        let corners = self.surface.triangles[triangle].map(|corner| corner as usize);
        corners
            .iter()
            .all(|&corner| self.owners[corner] != self.index)
            && corners.iter().any(|&corner| {
                self.owners[corner] != NO_REGION
                    || region.softness(self.surface.points[corner]) > 0.0
            })
    }

    /// Задевает ли ячейка эллипсоид. В долях радиусов это расстояние от нуля до коробки.
    fn touches_region(&self, center: Vec3) -> bool {
        self.region.is_none_or(|region| {
            let outside = (center.abs() - self.grid.cell * 0.5).max(Vec3::ZERO);
            (outside / region.radii).length_squared() < 1.0
        })
    }

    /// Ячейка вершины. Вершина на границе ячеек берёт уже занятую, иначе её ячейка добавляется.
    fn vertex_cell(&self, point: Vec3, fills: &mut [f32]) -> usize {
        let local = self.grid.to_local(point);
        let margin = Vec3::splat(self.grid.cell * 1.0e-4);
        let occupied = self
            .grid
            .range(local - margin, local + margin)
            .map(|cell| self.grid.index(cell))
            .find(|&index| fills[index] > 0.0);
        occupied.unwrap_or_else(|| {
            let index = self.grid.index(self.grid.cell_at(local));
            fills[index] = MIN_FILL;
            index
        })
    }

    /// Создаёт узлы и тетраэдры занятых ячеек; возвращает первый тетраэдр каждой ячейки.
    fn split_cells(&self, fills: &[f32], cage: &mut SoftCage) -> Result<Vec<u32>, SoftBodyError> {
        let grid = &self.grid;
        let corners = grid.dims + 1;
        let mut node_at = vec![u32::MAX; corners.element_product() as usize];
        let mut first_tetrahedra = vec![u32::MAX; fills.len()];
        for (index, &fill) in fills.iter().enumerate().filter(|(_, fill)| **fill > 0.0) {
            let cell = grid.coordinates(index);
            let mut nodes = [0; 8];
            for (corner, node) in nodes.iter_mut().enumerate() {
                let at = cell + corner_offset(corner);
                let slot = &mut node_at[((at.z * corners.y + at.y) * corners.x + at.x) as usize];
                if *slot == u32::MAX {
                    if cage.nodes.len() == MAX_SOFT_NODES {
                        return Err(SoftBodyError::TooManyNodes {
                            region: self.index as usize,
                        });
                    }
                    *slot = cage.nodes.len() as u32;
                    let point = grid.to_model(grid.origin + at.as_vec3() * grid.cell);
                    cage.nodes.push(point);
                    cage.softness
                        .push(self.region.map_or(1.0, |region| region.softness(point)));
                }
                *node = *slot;
            }
            first_tetrahedra[index] = cage.tetrahedra.len() as u32;
            for corners in CELL_TETRAHEDRA[(cell.element_sum() & 1) as usize] {
                let mut tetrahedron = corners.map(|corner| nodes[corner]);
                if cage.edges(tetrahedron).determinant() < 0.0 {
                    tetrahedron.swap(2, 3);
                }
                cage.tetrahedra.push(tetrahedron);
                cage.fill.push(fill);
            }
        }
        Ok(first_tetrahedra)
    }
}

fn corner_offset(corner: usize) -> UVec3 {
    let corner = corner as u32;
    UVec3::new(corner & 1, corner >> 1 & 1, corner >> 2)
}

/// Тетраэдр ячейки, в котором лежит точка, и её барицентрические веса.
fn embed(cage: &SoftCage, first: usize, point: Vec3) -> ([u32; 4], [f32; 4]) {
    let lowest = |weights: [f32; 4]| weights.into_iter().fold(f32::INFINITY, f32::min);
    let (nodes, weights) = cage.tetrahedra[first..first + 5]
        .iter()
        .map(|&nodes| {
            let offset = point - cage.nodes[nodes[0] as usize];
            let [b, c, d] = (cage.edges(nodes).inverse() * offset).to_array();
            (nodes, [1.0 - b - c - d, b, c, d])
        })
        .reduce(|best, next| {
            if lowest(next.1) > lowest(best.1) {
                next
            } else {
                best
            }
        })
        .expect("a cell has five tetrahedra");
    // Округление даёт точке на грани малый отрицательный вес.
    let weights = weights.map(|weight| weight.max(0.0));
    let sum: f32 = weights.iter().sum();
    (nodes, weights.map(|weight| weight / sum))
}

pub(super) struct DisjointSets(Vec<usize>);

impl DisjointSets {
    pub(super) fn new(count: usize) -> Self {
        Self((0..count).collect())
    }

    pub(super) fn find(&mut self, mut index: usize) -> usize {
        while self.0[index] != index {
            self.0[index] = self.0[self.0[index]];
            index = self.0[index];
        }
        index
    }

    /// Корнем становится меньший номер.
    pub(super) fn union(&mut self, first: usize, second: usize) {
        let (first, second) = (self.find(first), self.find(second));
        self.0[first.max(second)] = first.min(second);
    }
}
