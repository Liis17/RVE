//! Параметры навигационной сетки сцены: профиль агента, размер клетки и слои коллайдеров.

use serde::{Deserialize, Serialize};

use crate::SceneError;

/// Секция `[navigation]` сцены. Её наличие включает запекание навигационной сетки по статическим
/// коллайдерам; длины заданы в метрах, уклон — в градусах.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SceneNavigation {
    #[serde(skip_serializing_if = "is_default_agent_radius")]
    pub agent_radius: f32,
    #[serde(skip_serializing_if = "is_default_agent_height")]
    pub agent_height: f32,
    /// Наибольшая высота ступени, на которую поднимается агент.
    #[serde(skip_serializing_if = "is_default_max_climb")]
    pub max_climb: f32,
    #[serde(skip_serializing_if = "is_default_max_slope")]
    pub max_slope: f32,
    /// Размер клетки по горизонтали.
    #[serde(skip_serializing_if = "is_default_cell_size")]
    pub cell_size: f32,
    /// Размер клетки по высоте.
    #[serde(skip_serializing_if = "is_default_cell_height")]
    pub cell_height: f32,
    /// Битовая маска слоёв, коллайдеры которых входят в сетку.
    #[serde(skip_serializing_if = "is_default_layer_mask")]
    pub layer_mask: u32,
}

impl SceneNavigation {
    pub const DEFAULT: Self = Self {
        agent_radius: 0.4,
        agent_height: 1.8,
        max_climb: 0.3,
        max_slope: 45.0,
        cell_size: 0.2,
        cell_height: 0.1,
        layer_mask: u32::MAX,
    };

    /// Проверяет диапазоны всех полей.
    pub fn validate(&self, source: &str) -> Result<(), SceneError> {
        for (field, value, minimum, maximum) in [
            ("agent_radius", self.agent_radius, 0.0, 10.0),
            ("agent_height", self.agent_height, 0.1, 20.0),
            ("max_climb", self.max_climb, 0.0, 5.0),
            ("max_slope", self.max_slope, 0.0, 89.0),
            ("cell_size", self.cell_size, 0.05, 10.0),
            ("cell_height", self.cell_height, 0.01, 5.0),
        ] {
            if !(minimum..=maximum).contains(&value) {
                return Err(SceneError::new(
                    source,
                    None,
                    format!("navigation.{field} must be in {minimum}..={maximum}"),
                ));
            }
        }
        if self.max_climb >= self.agent_height {
            return Err(SceneError::new(
                source,
                None,
                "navigation.max_climb must be less than agent_height",
            ));
        }
        if self.layer_mask == 0 {
            return Err(SceneError::new(
                source,
                None,
                "navigation.layer_mask must include at least one layer",
            ));
        }
        Ok(())
    }
}

impl Default for SceneNavigation {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn is_default_agent_radius(value: &f32) -> bool {
    *value == SceneNavigation::DEFAULT.agent_radius
}

fn is_default_agent_height(value: &f32) -> bool {
    *value == SceneNavigation::DEFAULT.agent_height
}

fn is_default_max_climb(value: &f32) -> bool {
    *value == SceneNavigation::DEFAULT.max_climb
}

fn is_default_max_slope(value: &f32) -> bool {
    *value == SceneNavigation::DEFAULT.max_slope
}

fn is_default_cell_size(value: &f32) -> bool {
    *value == SceneNavigation::DEFAULT.cell_size
}

fn is_default_cell_height(value: &f32) -> bool {
    *value == SceneNavigation::DEFAULT.cell_height
}

fn is_default_layer_mask(value: &u32) -> bool {
    *value == SceneNavigation::DEFAULT.layer_mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SceneDocument, World, prefab};

    const CAMERA: &str = "[[objects]]\nid = 'camera'\n[objects.camera]\n";

    fn scene(navigation: &str) -> SceneDocument {
        SceneDocument::parse("nav.rvescene", &format!("{navigation}\n{CAMERA}")).unwrap()
    }

    #[test]
    fn section_is_optional_and_defaults_are_not_saved() {
        let absent = scene("");
        assert_eq!(absent.navigation, None);
        assert!(!absent.to_toml().unwrap().contains("navigation"));

        let defaults = scene("[navigation]");
        assert_eq!(defaults.navigation, Some(SceneNavigation::default()));
        let saved = defaults.to_toml().unwrap();
        assert!(saved.contains("[navigation]"));
        for field in ["agent_radius", "max_slope", "cell_size", "layer_mask"] {
            assert!(!saved.contains(field), "{saved}");
        }

        let custom = scene("[navigation]\nagent_radius = 0.5\ncell_size = 0.25\nlayer_mask = 5");
        let reloaded = SceneDocument::parse("saved", &custom.to_toml().unwrap()).unwrap();
        assert_eq!(reloaded.navigation, custom.navigation);
        assert_eq!(reloaded.navigation.unwrap().layer_mask, 5);
    }

    #[test]
    fn invalid_values_and_prefab_section_are_rejected() {
        for (field, value) in [
            ("agent_radius", "-0.1"),
            ("agent_height", "0"),
            ("max_climb", "nan"),
            ("max_climb", "1.8"),
            ("max_slope", "90"),
            ("cell_size", "0"),
            ("cell_height", "inf"),
            ("layer_mask", "0"),
            ("unknown", "1"),
        ] {
            let error =
                SceneDocument::parse("bad", &format!("[navigation]\n{field} = {value}\n{CAMERA}"))
                    .unwrap_err();
            assert!(error.to_string().contains(field), "{error}");
        }
        let error = SceneDocument::parse_prefab("prefab", "[navigation]\n[[objects]]\nid='root'")
            .unwrap_err();
        assert!(error.message.contains("navigation"));
    }

    #[test]
    fn expansion_keeps_the_section_and_scene_switch_replaces_it() {
        let document = scene("[navigation]\nagent_radius = 0.5");
        let expanded = prefab::expand(&document, &mut |_| panic!("no prefabs")).unwrap();
        assert_eq!(expanded.document.navigation, document.navigation);

        let mut world = World::from_document(&document).unwrap();
        assert_eq!(world.navigation(), document.navigation);
        world
            .replace_nonpersistent(World::from_document(&scene("")).unwrap())
            .unwrap();
        assert_eq!(world.navigation(), None);
    }
}
