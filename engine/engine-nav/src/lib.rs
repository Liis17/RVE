//! Навигационная сетка и её CPU-конвейер запекания.

mod heightfield;
mod navmesh;
mod navmesh_format;
mod query;

use glam::{Vec2, Vec3};

pub use heightfield::{CompactHeightfield, Heightfield, MAX_GRID_CELLS, MAX_SPANS};
pub use navmesh::{MAX_DETAIL_TRIANGLES, MAX_NAV_POLYGONS, NavMesh, NavPolygon, NavPortal};
pub use navmesh_format::{NAV_FORMAT_VERSION, NavFormatError};
pub use query::{
    MAX_PATH_POINTS, MAX_SEARCH_NODES, NavGraph, NearestPoint, PathResult, PathStatus,
    RaycastResult,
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
}

/// Растеризует треугольники, фильтрует непроходимые области, применяет статику и эрозию.
pub fn bake_compact_heightfield(
    triangles: &[Triangle],
    exclusions: &[ConvexVolume],
    config: NavConfig,
) -> Result<CompactHeightfield, BakeError> {
    config.validate()?;
    for volume in exclusions {
        volume.validate()?;
    }
    Heightfield::rasterize(triangles, config)?.compact(exclusions, config)
}

/// Запекает компактное поле в полигоны с detail mesh.
pub fn bake_navmesh(
    triangles: &[Triangle],
    exclusions: &[ConvexVolume],
    config: NavConfig,
) -> Result<NavMesh, BakeError> {
    let compact = bake_compact_heightfield(triangles, exclusions, config)?;
    NavMesh::bake(compact, config)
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
}
