//! Навигационная сетка и её CPU-конвейер запекания.

mod heightfield;
mod navmesh;
mod navmesh_format;
mod query;
mod tiles;

use glam::{Vec2, Vec3};

pub use heightfield::{CompactHeightfield, Heightfield, MAX_GRID_CELLS, MAX_SPANS};
pub use navmesh::{MAX_DETAIL_TRIANGLES, MAX_NAV_POLYGONS, NavMesh, NavPolygon, NavPortal};
pub use query::{
    MAX_PATH_POINTS, MAX_SEARCH_NODES, NavGraph, NearestPoint, PathError, PathResult, PathStatus,
    RaycastResult,
};
pub use tiles::{
    NAV_FORMAT_VERSION, NavBakeSummary, NavFile, NavFormatError, NavHeader, NavMap, NavMapOptions,
    NavMapStats, NavPath, NavQueryError, NavRead, NavReadError, NavReader, TILE_CELLS, TileBlock,
    TileGeometry, TileSource, TryTileSource, bake_tiles, check_flat_tile_index, triangle_tiles,
    try_bake_tiles, verify_nav_file, verify_nav_revision,
};

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Параметры запекания для одного профиля агента.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavConfig {
    /// Горизонтальный размер ячейки в мировых единицах.
    pub cell_size: f32,
    /// Вертикальный размер ячейки в мировых единицах.
    pub cell_height: f32,
    /// Радиус агента в мировых единицах.
    pub agent_radius: f32,
    /// Высота агента в мировых единицах.
    pub agent_height: f32,
    /// Максимальная проходимая ступень в мировых единицах.
    pub max_climb: f32,
    /// Максимальный уклон поверхности в градусах.
    pub max_slope: f32,
    /// Минимальная площадь региона в ячейках.
    pub region_min_size: u32,
    /// Минимальная площадь для объединения регионов в ячейках.
    pub region_merge_size: u32,
    /// Максимальная длина ребра контура в мировых единицах.
    pub edge_max_len: f32,
    /// Максимальная ошибка упрощения контура в мировых единицах.
    pub edge_max_error: f32,
    /// Максимальное число вершин выпуклого полигона.
    pub verts_per_poly: u8,
    /// Расстояние между образцами detail mesh в мировых единицах.
    pub detail_sample_distance: f32,
    /// Максимальная ошибка detail mesh в мировых единицах.
    pub detail_sample_max_error: f32,
}

impl Default for NavConfig {
    fn default() -> Self {
        Self {
            cell_size: 0.2,
            cell_height: 0.1,
            agent_radius: 0.4,
            agent_height: 1.8,
            max_climb: 0.3,
            max_slope: 45.0,
            region_min_size: 8,
            region_merge_size: 20,
            edge_max_len: 12.0,
            edge_max_error: 1.3,
            verts_per_poly: 6,
            detail_sample_distance: 6.0,
            detail_sample_max_error: 1.0,
        }
    }
}

impl NavConfig {
    pub(crate) fn validate(self) -> Result<(), BakeError> {
        let positive = [
            self.cell_size,
            self.cell_height,
            self.agent_height,
            self.edge_max_len,
            self.detail_sample_distance,
        ];
        if positive
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
            || !self.agent_radius.is_finite()
            || self.agent_radius < 0.0
            || !self.max_climb.is_finite()
            || self.max_climb < 0.0
            || !self.max_slope.is_finite()
            || !(0.0..90.0).contains(&self.max_slope)
            || !self.edge_max_error.is_finite()
            || self.edge_max_error < 0.0
            || !self.detail_sample_max_error.is_finite()
            || self.detail_sample_max_error < 0.0
            || !(3..=6).contains(&self.verts_per_poly)
        {
            return Err(BakeError::InvalidConfig);
        }
        Ok(())
    }
}

/// Треугольник входной геометрии в мировом пространстве.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Triangle {
    pub a: Vec3,
    pub b: Vec3,
    pub c: Vec3,
}

impl Triangle {
    pub const fn new(a: Vec3, b: Vec3, c: Vec3) -> Self {
        Self { a, b, c }
    }

    fn is_finite(self) -> bool {
        self.a.is_finite() && self.b.is_finite() && self.c.is_finite()
    }

    fn normal(self) -> Vec3 {
        (self.b - self.a).cross(self.c - self.a).normalize_or_zero()
    }
}

/// Выпуклый вертикальный объём, который исключает поверхность из навигации.
#[derive(Clone, Debug, PartialEq)]
pub struct ConvexVolume {
    /// Вершины основания в мировых координатах XZ, по или против часовой стрелки.
    pub vertices: Vec<Vec2>,
    /// Нижняя граница объёма по Y.
    pub min_y: f32,
    /// Верхняя граница объёма по Y.
    pub max_y: f32,
    /// Дополнительное горизонтальное расширение сверх радиуса агента.
    pub padding: f32,
}

impl ConvexVolume {
    pub fn new(vertices: Vec<Vec2>, min_y: f32, max_y: f32, padding: f32) -> Self {
        Self {
            vertices,
            min_y,
            max_y,
            padding,
        }
    }

    fn validate(&self) -> Result<(), BakeError> {
        if self.vertices.len() < 3
            || !self.min_y.is_finite()
            || !self.max_y.is_finite()
            || self.min_y > self.max_y
            || !self.padding.is_finite()
            || self.padding < 0.0
            || self.vertices.iter().any(|vertex| !vertex.is_finite())
        {
            return Err(BakeError::InvalidVolume);
        }
        Ok(())
    }
}

/// Ошибка параметров или превышение бюджета запекания.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BakeError {
    InvalidConfig,
    InvalidGeometry,
    InvalidVolume,
    EmptyGeometry,
    GridTooLarge,
    SpanBudgetExceeded,
    PolygonBudgetExceeded,
    DetailTriangleBudgetExceeded,
    /// Плитка не помещается в пределы одной части файла.
    TileTooComplex,
    /// Индекс плиток больше допустимого.
    IndexTooLarge,
    /// Файл сетки не записан.
    Write(std::io::ErrorKind),
    /// Вызывающий код отменил запекание.
    Cancelled,
}

impl std::fmt::Display for BakeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig => formatter.write_str("navigation parameters are out of range"),
            Self::InvalidGeometry => formatter
                .write_str("navigation geometry contains non-finite or too distant coordinates"),
            Self::InvalidVolume => formatter.write_str("navigation exclusion volume is invalid"),
            Self::EmptyGeometry => {
                formatter.write_str("there is no static surface the agent can walk on")
            }
            Self::GridTooLarge => formatter.write_str(
                "geometry needs more than 4096 cells along one axis; increase cell_size",
            ),
            Self::SpanBudgetExceeded => write!(
                formatter,
                "geometry covers more than {MAX_SPANS} cell surfaces; increase cell_size"
            ),
            Self::PolygonBudgetExceeded => write!(
                formatter,
                "navigation mesh needs more than {MAX_NAV_POLYGONS} polygons; increase cell_size"
            ),
            Self::DetailTriangleBudgetExceeded => write!(
                formatter,
                "navigation mesh needs more than {MAX_DETAIL_TRIANGLES} detail triangles; \
                 increase cell_size"
            ),
            Self::TileTooComplex => formatter
                .write_str("one navigation tile is too tall or too fragmented; increase cell_size"),
            Self::IndexTooLarge => formatter.write_str(
                "the scene needs too many navigation tiles; increase cell_size or limit layers",
            ),
            Self::Write(kind) => write!(formatter, "cannot write the navigation mesh: {kind}"),
            Self::Cancelled => formatter.write_str("navigation bake was cancelled"),
        }
    }
}

impl std::error::Error for BakeError {}

/// Мировая геометрия одного запекания.
#[derive(Clone, Copy, Debug, Default)]
pub struct BakeInput<'a> {
    /// Поверхности без объёма: треугольные сетки и рельеф.
    pub triangles: &'a [Triangle],
    /// Выпуклые тела, каждое — своя замкнутая поверхность. Внутри тела проходимых мест нет.
    pub solids: &'a [Vec<Triangle>],
    /// Объёмы, из которых проходимая поверхность вырезается.
    pub exclusions: &'a [ConvexVolume],
}

/// Растеризует треугольники, фильтрует непроходимые области, применяет статику и эрозию.
pub fn bake_compact_heightfield(
    triangles: &[Triangle],
    exclusions: &[ConvexVolume],
    config: NavConfig,
) -> Result<CompactHeightfield, BakeError> {
    let input = BakeInput {
        triangles,
        exclusions,
        ..BakeInput::default()
    };
    bake_field(input, config, &|| false)
}

fn bake_field(
    input: BakeInput<'_>,
    config: NavConfig,
    cancelled: &dyn Fn() -> bool,
) -> Result<CompactHeightfield, BakeError> {
    config.validate()?;
    for volume in input.exclusions {
        volume.validate()?;
    }
    let field = Heightfield::rasterize_input(input, config, cancelled)?;
    if cancelled() {
        return Err(BakeError::Cancelled);
    }
    field.compact(input.exclusions, config)
}

/// Запекает треугольники в полигоны с detail mesh.
pub fn bake_navmesh(
    triangles: &[Triangle],
    exclusions: &[ConvexVolume],
    config: NavConfig,
) -> Result<NavMesh, BakeError> {
    let input = BakeInput {
        triangles,
        exclusions,
        ..BakeInput::default()
    };
    bake_navmesh_cancellable(input, config, &|| false)
}

/// Запекает геометрию в полигоны с detail mesh. `cancelled` опрашивается между треугольниками и
/// стадиями; отмена возвращает [`BakeError::Cancelled`].
pub fn bake_navmesh_cancellable(
    input: BakeInput<'_>,
    config: NavConfig,
    cancelled: &dyn Fn() -> bool,
) -> Result<NavMesh, BakeError> {
    let compact = bake_field(input, config, cancelled)?;
    if cancelled() {
        return Err(BakeError::Cancelled);
    }
    let mesh = NavMesh::bake(compact, config)?;
    if cancelled() {
        return Err(BakeError::Cancelled);
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle(x0: f32, x1: f32, z0: f32, z1: f32, y: f32) -> [Triangle; 2] {
        let a = Vec3::new(x0, y, z0);
        let b = Vec3::new(x1, y, z0);
        let c = Vec3::new(x1, y, z1);
        let d = Vec3::new(x0, y, z1);
        [Triangle::new(a, c, b), Triangle::new(a, d, c)]
    }

    fn plane_at_slope(angle_degrees: f32) -> [Triangle; 2] {
        let rise = angle_degrees.to_radians().tan() * 4.0;
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(4.0, rise, 0.0);
        let c = Vec3::new(4.0, rise, 2.0);
        let d = Vec3::new(0.0, 0.0, 2.0);
        [Triangle::new(a, c, b), Triangle::new(a, d, c)]
    }

    fn config() -> NavConfig {
        NavConfig {
            cell_size: 0.2,
            cell_height: 0.05,
            agent_radius: 0.0,
            agent_height: 1.8,
            max_climb: 0.3,
            max_slope: 45.0,
            ..NavConfig::default()
        }
    }

    #[test]
    fn slope_filter_accepts_twenty_degrees_and_rejects_sixty() {
        let walkable = bake_compact_heightfield(&plane_at_slope(20.0), &[], config()).unwrap();
        let steep = bake_compact_heightfield(&plane_at_slope(60.0), &[], config()).unwrap();
        assert!(walkable.walkable_span_count() > 0);
        assert_eq!(steep.walkable_span_count(), 0);
    }

    #[test]
    fn climb_filter_accepts_point_two_and_rejects_point_six_step() {
        let mut small = rectangle(0.0, 1.0, 0.0, 1.0, 0.0).to_vec();
        small.extend(rectangle(1.0, 2.0, 0.0, 1.0, 0.2));
        let mut large = rectangle(0.0, 1.0, 0.0, 1.0, 0.0).to_vec();
        large.extend(rectangle(1.0, 2.0, 0.0, 1.0, 0.6));
        let small = bake_compact_heightfield(&small, &[], config()).unwrap();
        let large = bake_compact_heightfield(&large, &[], config()).unwrap();
        assert!(small.walkable_span_count() > 0);
        assert!(small.has_walkable_height(0.9, 0.5, 0.0, 0.15));
        assert!(large.has_walkable_height(0.5, 0.5, 0.0, 0.15));
        assert!(large.has_walkable_height(1.5, 0.5, 0.6, 0.15));
        assert!(!large.has_walkable_height(0.9, 0.5, 0.0, 0.15));
    }

    #[test]
    fn low_ceiling_filters_floor_surface() {
        let mut geometry = rectangle(0.0, 4.0, 0.0, 2.0, 0.0).to_vec();
        geometry.extend(rectangle(0.0, 4.0, 0.0, 2.0, 1.2));
        let field = bake_compact_heightfield(&geometry, &[], config()).unwrap();
        assert!(field.walkable_span_count() > 0);
        assert!(!field.has_walkable_height(0.5, 0.5, 0.0, 0.15));
    }

    #[test]
    fn erosion_removes_boundary_by_agent_radius() {
        let mut cfg = config();
        cfg.agent_radius = 0.5;
        let field =
            bake_compact_heightfield(&rectangle(0.0, 4.0, 0.0, 4.0, 0.0), &[], cfg).unwrap();
        assert!(!field.has_walkable_height(0.1, 2.0, 0.0, 0.15));
        assert!(field.has_walkable_height(2.0, 2.0, 0.0, 0.15));
    }

    #[test]
    fn static_exclusion_applies_padding_before_agent_erosion() {
        let mut cfg = config();
        cfg.agent_radius = 0.4;
        let volume = ConvexVolume::new(
            vec![
                Vec2::new(2.0, 2.0),
                Vec2::new(4.0, 2.0),
                Vec2::new(4.0, 4.0),
                Vec2::new(2.0, 4.0),
            ],
            -0.1,
            0.2,
            0.2,
        );
        let field =
            bake_compact_heightfield(&rectangle(0.0, 6.0, 0.0, 6.0, 0.0), &[volume], cfg).unwrap();
        assert!(!field.has_walkable_height(3.0, 3.0, 0.0, 0.15));
        assert!(field.has_walkable_height(0.8, 0.8, 0.0, 0.15));
    }

    #[test]
    fn over_budget_grid_is_rejected_before_compact_allocation() {
        let mut cfg = config();
        cfg.cell_size = 0.0001;
        let error =
            bake_compact_heightfield(&rectangle(0.0, 1.0, 0.0, 1.0, 0.0), &[], cfg).unwrap_err();
        assert_eq!(error, BakeError::GridTooLarge);
    }

    #[test]
    fn invalid_config_and_geometry_return_errors() {
        let mut cfg = config();
        cfg.cell_size = f32::NAN;
        assert!(matches!(
            bake_compact_heightfield(&rectangle(0.0, 1.0, 0.0, 1.0, 0.0), &[], cfg),
            Err(BakeError::InvalidConfig)
        ));
        assert!(matches!(
            bake_compact_heightfield(&[], &[], config()),
            Err(BakeError::EmptyGeometry)
        ));
    }

    /// Грани бокса: 12 треугольников.
    fn box_triangles(min: Vec3, max: Vec3) -> Vec<Triangle> {
        let corner = |x: bool, y: bool, z: bool| {
            Vec3::new(
                if x { max.x } else { min.x },
                if y { max.y } else { min.y },
                if z { max.z } else { min.z },
            )
        };
        let quad = |a, b, c, d| [Triangle::new(a, b, c), Triangle::new(a, c, d)];
        let mut triangles = Vec::new();
        for side in [false, true] {
            triangles.extend(quad(
                corner(side, false, false),
                corner(side, true, false),
                corner(side, true, true),
                corner(side, false, true),
            ));
            triangles.extend(quad(
                corner(false, side, false),
                corner(true, side, false),
                corner(true, side, true),
                corner(false, side, true),
            ));
            triangles.extend(quad(
                corner(false, false, side),
                corner(true, false, side),
                corner(true, true, side),
                corner(false, true, side),
            ));
        }
        triangles
    }

    /// Независимая от сетки проверка: пересекает ли отрезок треугольник.
    fn segment_hits(from: Vec3, to: Vec3, triangle: &Triangle) -> bool {
        let direction = to - from;
        let edge1 = triangle.b - triangle.a;
        let edge2 = triangle.c - triangle.a;
        let p = direction.cross(edge2);
        let determinant = edge1.dot(p);
        if determinant.abs() < 1.0e-9 {
            return false;
        }
        let offset = from - triangle.a;
        let u = offset.dot(p) / determinant;
        let q = offset.cross(edge1);
        let v = direction.dot(q) / determinant;
        let t = edge2.dot(q) / determinant;
        u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&t)
    }

    /// Две перегородки с проходами у противоположных краёв.
    fn maze_walls() -> [Vec<Triangle>; 2] {
        [
            box_triangles(Vec3::new(3.0, 0.0, 0.0), Vec3::new(4.0, 3.0, 7.0)),
            box_triangles(Vec3::new(6.0, 0.0, 3.0), Vec3::new(7.0, 3.0, 10.0)),
        ]
    }

    fn bake_input(triangles: &[Triangle], solids: &[Vec<Triangle>], cfg: NavConfig) -> NavMesh {
        let input = BakeInput {
            triangles,
            solids,
            ..BakeInput::default()
        };
        bake_navmesh_cancellable(input, cfg, &|| false).unwrap()
    }

    #[test]
    fn paths_go_around_walls_given_as_solids_and_as_open_triangles() {
        let cfg = NavConfig {
            agent_radius: 0.2,
            ..config()
        };
        let floor = rectangle(0.0, 10.0, 0.0, 10.0, 0.0);
        let walls = maze_walls();
        let wall_triangles = walls.concat();
        let open = [&floor[..], &wall_triangles[..]].concat();
        let from = Vec3::new(1.0, 0.0, 1.0);
        let to = Vec3::new(9.0, 0.0, 9.0);
        for mesh in [bake_input(&floor, &walls, cfg), bake_input(&open, &[], cfg)] {
            let graph = NavGraph::new(mesh);
            let result = graph.find_path(from, to).unwrap();
            assert_eq!(result.status, PathStatus::Found);
            assert!(result.points.len() > 3, "points: {:?}", result.points);
            for pair in result.points.windows(2) {
                assert_eq!(graph.raycast(pair[0], pair[1]), RaycastResult::Clear);
                let raised = [pair[0] + Vec3::Y * 0.5, pair[1] + Vec3::Y * 0.5];
                assert!(
                    !wall_triangles
                        .iter()
                        .any(|wall| segment_hits(raised[0], raised[1], wall)),
                    "segment {pair:?} crosses a wall"
                );
            }
        }
    }

    #[test]
    fn thin_wall_blocks_the_passage_on_a_cell_border_and_inside_a_cell() {
        // x = 2.0 — граница клеток сетки с шагом 0.2; 2.1 — середина клетки.
        for x in [2.0, 2.1] {
            let mut geometry = rectangle(0.0, 4.0, 0.0, 4.0, 0.0).to_vec();
            let a = Vec3::new(x, 0.0, 0.0);
            let b = Vec3::new(x, 3.0, 0.0);
            let c = Vec3::new(x, 3.0, 4.0);
            let d = Vec3::new(x, 0.0, 4.0);
            geometry.extend([Triangle::new(a, b, c), Triangle::new(a, c, d)]);
            let graph = NavGraph::new(bake_navmesh(&geometry, &[], config()).unwrap());
            let result = graph
                .find_path(Vec3::new(1.0, 0.0, 2.0), Vec3::new(3.0, 0.0, 2.0))
                .unwrap();
            assert_eq!(result.status, PathStatus::Partial, "wall at x = {x}");
        }
    }

    #[test]
    fn solid_interior_is_blocked_and_its_top_stays_walkable() {
        let floor = rectangle(0.0, 8.0, 0.0, 8.0, 0.0);
        let solids = [box_triangles(
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(6.0, 3.0, 6.0),
        )];
        let input = BakeInput {
            triangles: &floor,
            solids: &solids,
            ..BakeInput::default()
        };
        let field = bake_field(input, config(), &|| false).unwrap();
        assert!(!field.has_walkable_height(4.0, 4.0, 0.0, 0.15));
        assert!(field.has_walkable_height(4.0, 4.0, 3.0, 0.15));
        assert!(field.has_walkable_height(1.0, 1.0, 0.0, 0.15));
    }

    #[test]
    fn box_step_within_climb_is_crossed_and_a_higher_one_is_not() {
        let floor = rectangle(0.0, 8.0, 0.0, 4.0, 0.0);
        for (height, status) in [(0.2, PathStatus::Found), (0.6, PathStatus::Partial)] {
            let step = box_triangles(Vec3::new(4.0, 0.0, 0.0), Vec3::new(8.0, height, 4.0));
            let open = [&floor[..], &step[..]].concat();
            for mesh in [
                bake_input(&floor, std::slice::from_ref(&step), config()),
                bake_input(&open, &[], config()),
            ] {
                let result = NavGraph::new(mesh)
                    .find_path(Vec3::new(1.0, 0.0, 2.0), Vec3::new(7.0, height, 2.0))
                    .unwrap();
                assert_eq!(result.status, status, "step {height}");
            }
        }
    }

    #[test]
    fn repeated_bakes_are_byte_identical() {
        let floor = rectangle(0.0, 10.0, 0.0, 10.0, 0.0);
        let walls = maze_walls();
        let mesh = || bake_input(&floor, &walls, config());
        assert_eq!(mesh(), mesh());
    }

    #[test]
    fn cancelled_bake_returns_an_error() {
        let floor = rectangle(0.0, 10.0, 0.0, 10.0, 0.0);
        let input = BakeInput {
            triangles: &floor,
            ..BakeInput::default()
        };
        assert_eq!(
            bake_navmesh_cancellable(input, config(), &|| true).unwrap_err(),
            BakeError::Cancelled
        );
    }
}
