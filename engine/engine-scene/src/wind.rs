//! Scene-wide wind parameters, independent of rendering and networking.
use crate::SceneError;
use serde::{Deserialize, Serialize};

/// Direction is clockwise from +Z in degrees; strength is metres per second.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SceneWind {
    #[serde(skip_serializing_if = "is_zero")]
    pub direction: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub strength: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub gust_strength: f32,
    #[serde(skip_serializing_if = "is_default_frequency")]
    pub gust_frequency: f32,
}
fn is_zero(value: &f32) -> bool {
    *value == 0.0
}
fn is_default_frequency(value: &f32) -> bool {
    *value == 0.5
}
impl Default for SceneWind {
    fn default() -> Self {
        Self {
            direction: 0.0,
            strength: 0.0,
            gust_strength: 0.0,
            gust_frequency: 0.5,
        }
    }
}
impl SceneWind {
    /// Validates all fields and returns a copy with direction in [0, 360).
    pub fn validated(mut self, source: &str) -> Result<Self, SceneError> {
        for (field, value, maximum) in [
            ("direction", self.direction, None),
            ("strength", self.strength, Some(50.0)),
            ("gust_strength", self.gust_strength, Some(1.0)),
            ("gust_frequency", self.gust_frequency, Some(4.0)),
        ] {
            if !value.is_finite() || maximum.is_some_and(|max| !(0.0..=max).contains(&value)) {
                return Err(SceneError::new(
                    source,
                    None,
                    format!(
                        "wind.{field} must be finite{}",
                        maximum
                            .map(|max| format!(" and in 0..={max}"))
                            .unwrap_or_default()
                    ),
                ));
            }
        }
        self.direction = self.direction.rem_euclid(360.0);
        // f32 remainder can round tiny negative inputs to 360.
        if self.direction >= 360.0 {
            self.direction = 0.0;
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SceneDocument, World, prefab};
    const CAMERA: &str = "[[objects]]\nid = 'camera'\n[objects.camera]\n";
    fn scene(wind: &str) -> SceneDocument {
        SceneDocument::parse("wind.rvescene", &format!("{wind}\n{CAMERA}")).unwrap()
    }
    #[test]
    fn defaults_roundtrip_and_absence() {
        let absent = scene("");
        assert_eq!(absent.wind, None);
        assert!(!absent.to_toml().unwrap().contains("wind"));
        let defaults = scene("[wind]");
        assert_eq!(defaults.wind, Some(SceneWind::default()));
        let saved = defaults.to_toml().unwrap();
        for field in ["direction", "strength", "gust_strength", "gust_frequency"] {
            assert!(!saved.contains(field));
        }
        assert_eq!(
            SceneDocument::parse("saved", &saved).unwrap().wind,
            defaults.wind
        );
        let full = scene("[wind]\ndirection=450\nstrength=50\ngust_strength=1\ngust_frequency=4");
        assert_eq!(full.wind.unwrap().direction, 90.0);
        assert_eq!(
            SceneDocument::parse("saved", &full.to_toml().unwrap())
                .unwrap()
                .wind,
            full.wind
        );
    }
    #[test]
    fn invalid_fields_and_unknown_fields() {
        for (field, values) in [
            ("direction", vec!["nan", "inf", "-inf"]),
            ("strength", vec!["nan", "inf", "-inf", "-1", "50.1"]),
            ("gust_strength", vec!["nan", "inf", "-inf", "-0.1", "1.1"]),
            ("gust_frequency", vec!["nan", "inf", "-inf", "-0.1", "4.1"]),
            ("unknown", vec!["1"]),
        ] {
            for value in values {
                let error =
                    SceneDocument::parse("bad", &format!("[wind]\n{field}={value}\n{CAMERA}"))
                        .unwrap_err();
                assert!(error.to_string().contains(field), "{error}");
            }
        }
    }
    #[test]
    fn normalizes_direction() {
        for (input, expected) in [
            (-90.0, 270.0),
            (720.0, 0.0),
            (-360.0, 0.0),
            (-f32::MIN_POSITIVE, 0.0),
        ] {
            assert_eq!(
                SceneWind {
                    direction: input,
                    ..Default::default()
                }
                .validated("test")
                .unwrap()
                .direction,
                expected
            );
        }
    }
    #[test]
    fn prefab_rejected_and_expansion_preserves_root_wind() {
        assert!(
            SceneDocument::parse_prefab("prefab", "[wind]\n[[objects]]\nid='root'")
                .unwrap_err()
                .message
                .contains("wind")
        );
        let document = scene("[wind]\nstrength=3");
        let expanded = prefab::expand(&document, &mut |_| panic!("no prefabs")).unwrap();
        assert_eq!(expanded.document.wind, document.wind);
    }
    #[test]
    fn runtime_validation_is_atomic_and_replacement_resets_wind() {
        let document = scene("[wind]\nstrength=3");
        let mut world = World::from_document(&document).unwrap();
        assert_eq!(world.wind(), document.wind.unwrap());
        world
            .set_wind(SceneWind {
                direction: -90.0,
                strength: 5.0,
                ..Default::default()
            })
            .unwrap();
        let previous = world.wind();
        for invalid in [
            SceneWind {
                direction: f32::NAN,
                ..previous
            },
            SceneWind {
                strength: 51.0,
                ..previous
            },
            SceneWind {
                gust_strength: -1.0,
                ..previous
            },
            SceneWind {
                gust_frequency: 5.0,
                ..previous
            },
        ] {
            assert!(world.set_wind(invalid).is_err());
            assert_eq!(world.wind(), previous);
        }
        assert_eq!(document.wind.unwrap().strength, 3.0);
        world
            .replace_nonpersistent(World::from_document(&scene("")).unwrap())
            .unwrap();
        assert_eq!(world.wind(), SceneWind::default());
        world
            .replace_nonpersistent(World::from_document(&scene("[wind]\nstrength=7")).unwrap())
            .unwrap();
        assert_eq!(world.wind().strength, 7.0);
    }
}
