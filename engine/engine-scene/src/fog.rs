//! Компонент объёмного тумана и его проверка.

use crate::document::SceneError;
use serde::{Deserialize, Serialize};

/// Наибольший размер объёма тумана по оси, метры.
pub const MAX_FOG_EXTENT: f32 = 10_000.0;
/// Наименьшие полный размер объёма по одной оси и размер клубов в метрах.
pub const MIN_FOG_EXTENT: f32 = 0.01;
/// Наибольший модуль анизотропии рассеяния.
pub const MAX_FOG_ANISOTROPY: f32 = 0.9;

/// Качество объёма: общее для устройства (`FogQuality` в `bootstrap.rves`) или собственное.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FogQualityMode {
    /// Берётся общая настройка устройства.
    #[default]
    Global,
    Low,
    Medium,
    High,
}

impl FogQualityMode {
    /// Разбирает имя из скрипта: `global`, `low`, `medium` или `high`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "global" => Some(Self::Global),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Общее качество объёмного тумана устройства. `Off` выключает все объёмы, остальные уровни
/// действуют на объёмы с [`FogQualityMode::Global`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FogQuality {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

impl FogQuality {
    /// Разбирает имя из скрипта: `off`, `low`, `medium` или `high`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "off" => Some(Self::Off),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Объёмный туман внутри бокса с центром в объекте (`[objects.volumetric_fog]`). Поворот и масштаб
/// объекта действуют на бокс.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VolumetricFogComponent {
    /// Полные размеры бокса по локальным осям, метры.
    pub size: [f32; 3],
    /// Расстояние от граней внутрь, на котором плотность нарастает от нуля, метры.
    pub edge_softness: f32,
    /// Экспоненциальный спад плотности вверх от нижней грани, 1/м; 0 — без спада.
    pub height_falloff: f32,
    /// Линейный цвет тумана, каналы в `[0, 1]`.
    pub color: [f32; 3],
    /// Ослабление света, 1/м.
    pub density: f32,
    /// Наибольшая доля фона, которую закрывает туман, `[0, 1]`.
    pub opacity: f32,
    /// Размер клубов, метры.
    pub noise_scale: f32,
    /// Доля шума в плотности, `[0, 1]`; 0 — однородный туман.
    pub noise_strength: f32,
    /// Скорость движения клубов в мировых осях, м/с.
    pub wind: [f32; 3],
    /// Скорость изменения формы клубов, м/с.
    pub turbulence: f32,
    /// Множитель света от солнца и локальных источников.
    pub scattering: f32,
    /// Направленность рассеяния, `[-0.9, 0.9]`; больше нуля — свечение в сторону источника.
    pub anisotropy: f32,
    /// Принимает ли туман тени солнца и локальных источников.
    pub receive_shadows: bool,
    pub quality: FogQualityMode,
}

impl Default for VolumetricFogComponent {
    fn default() -> Self {
        Self {
            size: [10.0, 4.0, 10.0],
            edge_softness: 1.0,
            height_falloff: 0.0,
            color: [1.0; 3],
            density: 0.15,
            opacity: 1.0,
            noise_scale: 3.0,
            noise_strength: 0.6,
            wind: [0.3, 0.0, 0.1],
            turbulence: 0.1,
            scattering: 0.5,
            anisotropy: 0.3,
            receive_shadows: true,
            quality: FogQualityMode::Global,
        }
    }
}

/// Причина отказа для объёмного тумана или `None`.
pub fn volumetric_fog_problem(fog: &VolumetricFogComponent) -> Option<&'static str> {
    let unit = |value: f32| (0.0..=1.0).contains(&value);
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    if !fog
        .size
        .into_iter()
        .all(|value| (MIN_FOG_EXTENT..=MAX_FOG_EXTENT).contains(&value))
    {
        return Some("volumetric_fog.size должен содержать компоненты в диапазоне [0.01, 10000]");
    }
    if !non_negative(fog.edge_softness) {
        return Some("volumetric_fog.edge_softness должен быть конечным и >= 0");
    }
    if !non_negative(fog.height_falloff) {
        return Some("volumetric_fog.height_falloff должен быть конечным и >= 0");
    }
    if !fog.color.into_iter().all(unit) {
        return Some("volumetric_fog.color должен содержать компоненты в диапазоне [0, 1]");
    }
    if !non_negative(fog.density) {
        return Some("volumetric_fog.density должен быть конечным и >= 0");
    }
    if !unit(fog.opacity) {
        return Some("volumetric_fog.opacity должен быть в диапазоне [0, 1]");
    }
    if !fog.noise_scale.is_finite() || fog.noise_scale < MIN_FOG_EXTENT {
        return Some("volumetric_fog.noise_scale должен быть конечным и >= 0.01");
    }
    if !unit(fog.noise_strength) {
        return Some("volumetric_fog.noise_strength должен быть в диапазоне [0, 1]");
    }
    if !fog.wind.into_iter().all(f32::is_finite) {
        return Some("volumetric_fog.wind должен содержать конечные компоненты");
    }
    if !non_negative(fog.turbulence) {
        return Some("volumetric_fog.turbulence должен быть конечным и >= 0");
    }
    if !non_negative(fog.scattering) {
        return Some("volumetric_fog.scattering должен быть конечным и >= 0");
    }
    if !(-MAX_FOG_ANISOTROPY..=MAX_FOG_ANISOTROPY).contains(&fog.anisotropy) {
        return Some("volumetric_fog.anisotropy должен быть в диапазоне [-0.9, 0.9]");
    }
    None
}

pub(crate) fn validate_volumetric_fog(
    source: &str,
    object_id: &str,
    fog: &VolumetricFogComponent,
) -> Result<(), SceneError> {
    match volumetric_fog_problem(fog) {
        Some(problem) => Err(SceneError::new(source, Some(object_id), problem)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SceneDocument;

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

    fn parse(fields: &str) -> Result<VolumetricFogComponent, SceneError> {
        let source =
            format!("{CAMERA}[[objects]]\nid = \"fog\"\n[objects.volumetric_fog]\n{fields}");
        SceneDocument::parse("fog.rvescene", &source)
            .map(|document| document.objects[1].volumetric_fog.unwrap())
    }

    #[test]
    fn omitted_fields_take_defaults_and_set_fields_round_trip() {
        assert_eq!(parse("").unwrap(), VolumetricFogComponent::default());
        let fog = parse(
            "size = [40.0, 6.0, 30.0]\ndensity = 0.4\nopacity = 0.7\nwind = [-1.0, 0.0, 0.5]\nquality = \"high\"\n",
        )
        .unwrap();
        assert_eq!(fog.size, [40.0, 6.0, 30.0]);
        assert_eq!(fog.quality, FogQualityMode::High);
        let text = toml::to_string(&fog).unwrap();
        assert_eq!(
            toml::from_str::<VolumetricFogComponent>(&text).unwrap(),
            fog
        );
    }

    #[test]
    fn scene_rejects_values_outside_documented_ranges() {
        for fields in [
            "size = [0.009, 1.0, 1.0]",
            "size = [1.0, 10001.0, 1.0]",
            "edge_softness = -1.0",
            "height_falloff = inf",
            "color = [1.0, 1.1, 1.0]",
            "density = nan",
            "opacity = 1.5",
            "noise_scale = 0.009",
            "noise_strength = -0.1",
            "wind = [0.0, inf, 0.0]",
            "turbulence = -0.5",
            "scattering = nan",
            "anisotropy = 0.95",
            "quality = \"ultra\"",
            "unknown = 1",
        ] {
            assert!(parse(fields).is_err(), "{fields}");
        }
    }

    #[test]
    fn quality_names_match_the_scene_format() {
        for mode in [
            FogQualityMode::Global,
            FogQualityMode::Low,
            FogQualityMode::Medium,
            FogQualityMode::High,
        ] {
            assert_eq!(FogQualityMode::parse(mode.as_str()), Some(mode));
            let fog = parse(&format!("quality = \"{}\"", mode.as_str())).unwrap();
            assert_eq!(fog.quality, mode);
        }
        assert_eq!(FogQualityMode::parse("off"), None);
        for quality in [
            FogQuality::Off,
            FogQuality::Low,
            FogQuality::Medium,
            FogQuality::High,
        ] {
            assert_eq!(FogQuality::parse(quality.as_str()), Some(quality));
        }
        assert_eq!(FogQuality::parse("global"), None);
    }
}
