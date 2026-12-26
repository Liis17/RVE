//! Компоненты лент: полоса вдоль сплайна и след. Геометрию строит `engine-scene-render`.

use crate::document::{
    SceneError, SceneObject, option_virtual_path_serde, require_asset_path, require_extension,
};
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Допустимый шаг сечений ленты сплайна и минимальный шаг точек следа, метры.
const SEGMENT_LENGTH_RANGE: std::ops::RangeInclusive<f32> = 0.02..=10.0;
const MIN_DISTANCE_RANGE: std::ops::RangeInclusive<f32> = 0.001..=10.0;
/// Наибольшее число точек одного следа.
pub const MAX_TRAIL_POINTS: u32 = 1024;

/// Плоская лента вдоль `spline` того же объекта (`[objects.spline_mesh]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SplineMeshComponent {
    /// `.rvemat`; без него лента рисуется белым Lit.
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub material: Option<VirtualPath>,
    pub visible: bool,
    /// Ширина в мировых метрах; масштаб объекта на неё не действует.
    pub width: f32,
    /// Шаг сечений вдоль кривой, метры.
    pub segment_length: f32,
    /// Метров на один повтор U; 0 растягивает текстуру на всю ленту.
    pub tile_length: f32,
    /// Множитель albedo, emissive и альфы.
    pub color: [f32; 4],
}

impl Default for SplineMeshComponent {
    fn default() -> Self {
        Self {
            material: None,
            visible: true,
            width: 1.0,
            segment_length: 0.25,
            tile_length: 1.0,
            color: [1.0; 4],
        }
    }
}

/// Откуда след берёт точки.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrailSource {
    /// Точки контакта передаёт скрипт.
    #[default]
    Points,
    /// Лента между двумя локальными точками объекта.
    Blade,
}

/// След объекта (`[objects.trail_renderer]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrailRendererComponent {
    pub source: TrailSource,
    /// Концы клинка в локальных координатах; действуют только для `blade`.
    pub blade_start: [f32; 3],
    pub blade_end: [f32; 3],
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub material: Option<VirtualPath>,
    pub emitting: bool,
    /// Ширина в мировых метрах; действует только для `points`.
    pub width: f32,
    /// Подъём вдоль нормали поверхности; действует только для `points`.
    pub surface_offset: f32,
    /// Точка фиксируется, когда след сдвинулся не меньше этого расстояния.
    pub min_distance: f32,
    /// Скачок дальше этого расстояния начинает новый участок.
    pub break_distance: f32,
    /// Срок жизни точки, секунды.
    pub lifetime: f32,
    /// Затухание в конце срока, секунды.
    pub fade_time: f32,
    pub max_points: u32,
    /// Метров на один повтор U; 0 растягивает текстуру на участок.
    pub tile_length: f32,
    pub color: [f32; 4],
}

impl Default for TrailRendererComponent {
    fn default() -> Self {
        Self {
            source: TrailSource::Points,
            blade_start: [0.0; 3],
            blade_end: [0.0, 1.0, 0.0],
            material: None,
            emitting: true,
            width: 0.05,
            surface_offset: 0.005,
            min_distance: 0.05,
            break_distance: 2.0,
            lifetime: 8.0,
            fade_time: 2.0,
            max_points: 256,
            tile_length: 0.5,
            color: [1.0; 4],
        }
    }
}

fn positive(value: f32) -> bool {
    value.is_finite() && value > 0.0
}

fn non_negative(value: f32) -> bool {
    value.is_finite() && value >= 0.0
}

fn valid_color([red, green, blue, alpha]: [f32; 4]) -> bool {
    [red, green, blue].into_iter().all(non_negative) && (0.0..=1.0).contains(&alpha)
}

const COLOR_PROBLEM: &str = "color: компоненты цвета >= 0, альфа в 0..=1";

/// Причина, по которой настройки ленты недопустимы; `None` для верных. Путь материала не проверяет.
pub fn spline_mesh_problem(mesh: &SplineMeshComponent) -> Option<String> {
    let problem = if !positive(mesh.width) {
        "width должен быть конечным и больше нуля"
    } else if !SEGMENT_LENGTH_RANGE.contains(&mesh.segment_length) {
        "segment_length должен быть в 0.02..=10"
    } else if !non_negative(mesh.tile_length) {
        "tile_length должен быть конечным и не отрицательным"
    } else if !valid_color(mesh.color) {
        COLOR_PROBLEM
    } else {
        return None;
    };
    Some(format!("spline_mesh.{problem}"))
}

/// Причина, по которой настройки следа недопустимы; `None` для верных. Путь материала не проверяет.
pub fn trail_problem(trail: &TrailRendererComponent) -> Option<String> {
    let blade = [trail.blade_start, trail.blade_end];
    let problem = if !blade.iter().flatten().all(|value| value.is_finite()) {
        "blade_start и blade_end должны содержать конечные числа"
    } else if trail.source == TrailSource::Blade && trail.blade_start == trail.blade_end {
        "blade_start и blade_end не должны совпадать"
    } else if !positive(trail.width) {
        "width должен быть конечным и больше нуля"
    } else if !non_negative(trail.surface_offset) {
        "surface_offset должен быть конечным и не отрицательным"
    } else if !MIN_DISTANCE_RANGE.contains(&trail.min_distance) {
        "min_distance должен быть в 0.001..=10"
    } else if !trail.break_distance.is_finite() || trail.break_distance <= trail.min_distance {
        "break_distance должен быть конечным и больше min_distance"
    } else if !positive(trail.lifetime) {
        "lifetime должен быть конечным и больше нуля"
    } else if !(0.0..=trail.lifetime).contains(&trail.fade_time) {
        "fade_time должен быть в 0..=lifetime"
    } else if !(2..=MAX_TRAIL_POINTS).contains(&trail.max_points) {
        "max_points должен быть в 2..=1024"
    } else if !non_negative(trail.tile_length) {
        "tile_length должен быть конечным и не отрицательным"
    } else if !valid_color(trail.color) {
        COLOR_PROBLEM
    } else {
        return None;
    };
    Some(format!("trail_renderer.{problem}"))
}

fn validate_material(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    material: Option<&VirtualPath>,
    kind: &str,
) -> Result<(), SceneError> {
    let Some(material) = material else {
        return Ok(());
    };
    require_asset_path(source, object_id, assets, material, kind)?;
    require_extension(source, object_id, material, "rvemat", kind)
}

pub(crate) fn validate_spline_mesh(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    mesh: &SplineMeshComponent,
) -> Result<(), SceneError> {
    if let Some(problem) = spline_mesh_problem(mesh) {
        return Err(SceneError::new(source, Some(object_id), problem));
    }
    validate_material(
        source,
        object_id,
        assets,
        mesh.material.as_ref(),
        "материал spline_mesh",
    )
}

pub(crate) fn validate_trail_renderer(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    trail: &TrailRendererComponent,
) -> Result<(), SceneError> {
    if let Some(problem) = trail_problem(trail) {
        return Err(SceneError::new(source, Some(object_id), problem));
    }
    validate_material(
        source,
        object_id,
        assets,
        trail.material.as_ref(),
        "материал trail_renderer",
    )
}

/// Проверяет ленты объекта, включая связь `spline_mesh` со сплайном.
pub(crate) fn validate_object_ribbons(
    source: &str,
    assets: &HashSet<VirtualPath>,
    object: &SceneObject,
) -> Result<(), SceneError> {
    if let Some(mesh) = &object.spline_mesh {
        if object.spline.is_none() {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "spline_mesh требует spline",
            ));
        }
        validate_spline_mesh(source, &object.id, assets, mesh)?;
    }
    if let Some(trail) = &object.trail_renderer {
        validate_trail_renderer(source, &object.id, assets, trail)?;
    }
    Ok(())
}
