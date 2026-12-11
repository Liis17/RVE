//! TOML acoustic materials (`.rveacoustic`).

use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;

pub const ACOUSTIC_MATERIAL_EXTENSION: &str = "rveacoustic";
pub const MAX_ACOUSTIC_MATERIAL_BYTES: usize = 64 * 1024;

/// Built-in presets documented by Steam Audio.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcousticMaterialPreset {
    Generic,
    Brick,
    Concrete,
    Ceramic,
    Gravel,
    Carpet,
    Glass,
    Plaster,
    Wood,
    Metal,
    Rock,
}

/// Resolved three-band material coefficients used by Steam Audio.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcousticMaterialAsset {
    pub absorption: [f32; 3],
    pub scattering: f32,
    pub transmission: [f32; 3],
}

impl Default for AcousticMaterialAsset {
    fn default() -> Self {
        AcousticMaterialPreset::Generic.properties()
    }
}

impl AcousticMaterialPreset {
    /// Returns the coefficients used by the preset in Steam Audio 4.8.1.
    pub fn properties(self) -> AcousticMaterialAsset {
        // IPLMaterial presets, in absorption[3], scattering, transmission[3] order:
        // https://github.com/ValveSoftware/steam-audio/blob/v4.8.1/wwise/include/phonon/phonon.h#L3214-L3259
        match self {
            Self::Generic => AcousticMaterialAsset {
                absorption: [0.10, 0.20, 0.30],
                scattering: 0.05,
                transmission: [0.100, 0.050, 0.030],
            },
            Self::Brick => AcousticMaterialAsset {
                absorption: [0.03, 0.04, 0.07],
                scattering: 0.05,
                transmission: [0.015, 0.015, 0.015],
            },
            Self::Concrete => AcousticMaterialAsset {
                absorption: [0.05, 0.07, 0.08],
                scattering: 0.05,
                transmission: [0.015, 0.002, 0.001],
            },
            Self::Ceramic => AcousticMaterialAsset {
                absorption: [0.01, 0.02, 0.02],
                scattering: 0.05,
                transmission: [0.060, 0.044, 0.011],
            },
            Self::Gravel => AcousticMaterialAsset {
                absorption: [0.60, 0.70, 0.80],
                scattering: 0.05,
                transmission: [0.031, 0.012, 0.008],
            },
            Self::Carpet => AcousticMaterialAsset {
                absorption: [0.24, 0.69, 0.73],
                scattering: 0.05,
                transmission: [0.020, 0.005, 0.003],
            },
            Self::Glass => AcousticMaterialAsset {
                absorption: [0.06, 0.03, 0.02],
                scattering: 0.05,
                transmission: [0.060, 0.044, 0.011],
            },
            Self::Plaster => AcousticMaterialAsset {
                absorption: [0.12, 0.06, 0.04],
                scattering: 0.05,
                transmission: [0.056, 0.056, 0.004],
            },
            Self::Wood => AcousticMaterialAsset {
                absorption: [0.11, 0.07, 0.06],
                scattering: 0.05,
                transmission: [0.070, 0.014, 0.005],
            },
            Self::Metal => AcousticMaterialAsset {
                absorption: [0.20, 0.07, 0.06],
                scattering: 0.05,
                transmission: [0.200, 0.025, 0.010],
            },
            Self::Rock => AcousticMaterialAsset {
                absorption: [0.13, 0.20, 0.24],
                scattering: 0.05,
                transmission: [0.015, 0.002, 0.001],
            },
        }
    }
}

impl AcousticMaterialAsset {
    /// Parses a preset or explicit coefficients and validates all values.
    pub fn parse(label: impl Into<String>, input: &str) -> Result<Self, AcousticMaterialError> {
        let label = label.into();
        if input.len() > MAX_ACOUSTIC_MATERIAL_BYTES {
            return Err(AcousticMaterialError::new(
                &label,
                format!("acoustic material exceeds {MAX_ACOUSTIC_MATERIAL_BYTES} bytes"),
            ));
        }

        let wire: AcousticMaterialWire = toml::from_str(input)
            .map_err(|error| AcousticMaterialError::new(&label, error.to_string()))?;
        let material = match (
            wire.preset,
            wire.absorption,
            wire.scattering,
            wire.transmission,
        ) {
            (Some(preset), None, None, None) => preset.properties(),
            (None, Some(absorption), Some(scattering), Some(transmission)) => Self {
                absorption,
                scattering,
                transmission,
            },
            (None, None, None, None) => {
                return Err(AcousticMaterialError::new(
                    &label,
                    "specify preset or all of absorption, scattering, and transmission",
                ));
            }
            _ => {
                return Err(AcousticMaterialError::new(
                    &label,
                    "preset is exclusive with explicit coefficients, which must be specified together",
                ));
            }
        };
        material.validate_at(&label)?;
        Ok(material)
    }

    /// Serializes the resolved coefficients in explicit form.
    pub fn to_toml(&self) -> Result<String, AcousticMaterialError> {
        self.validate()?;
        toml::to_string_pretty(self)
            .map_err(|error| AcousticMaterialError::new("acoustic material", error.to_string()))
    }

    pub fn validate(&self) -> Result<(), AcousticMaterialError> {
        self.validate_at("acoustic material")
    }

    fn validate_at(&self, label: &str) -> Result<(), AcousticMaterialError> {
        if self
            .absorption
            .into_iter()
            .chain([self.scattering])
            .chain(self.transmission)
            .any(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
        {
            return Err(AcousticMaterialError::new(
                label,
                "absorption, scattering, and transmission must be finite and in [0, 1]",
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AcousticMaterialWire {
    #[serde(default)]
    preset: Option<AcousticMaterialPreset>,
    #[serde(default)]
    absorption: Option<[f32; 3]>,
    #[serde(default)]
    scattering: Option<f32>,
    #[serde(default)]
    transmission: Option<[f32; 3]>,
}

/// Parse or validation failure for a `.rveacoustic` file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcousticMaterialError {
    pub label: String,
    pub message: String,
}

impl AcousticMaterialError {
    fn new(label: &str, message: impl Into<String>) -> Self {
        Self {
            label: label.to_owned(),
            message: message.into(),
        }
    }
}

impl fmt::Display for AcousticMaterialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.label, self.message)
    }
}

impl Error for AcousticMaterialError {}

#[cfg(test)]
mod tests {
    use super::{AcousticMaterialAsset, AcousticMaterialPreset, MAX_ACOUSTIC_MATERIAL_BYTES};

    #[test]
    fn steam_audio_presets_resolve_to_the_documented_coefficients() {
        let presets = [
            ("generic", [0.10, 0.20, 0.30], [0.100, 0.050, 0.030]),
            ("brick", [0.03, 0.04, 0.07], [0.015, 0.015, 0.015]),
            ("concrete", [0.05, 0.07, 0.08], [0.015, 0.002, 0.001]),
            ("ceramic", [0.01, 0.02, 0.02], [0.060, 0.044, 0.011]),
            ("gravel", [0.60, 0.70, 0.80], [0.031, 0.012, 0.008]),
            ("carpet", [0.24, 0.69, 0.73], [0.020, 0.005, 0.003]),
            ("glass", [0.06, 0.03, 0.02], [0.060, 0.044, 0.011]),
            ("plaster", [0.12, 0.06, 0.04], [0.056, 0.056, 0.004]),
            ("wood", [0.11, 0.07, 0.06], [0.070, 0.014, 0.005]),
            ("metal", [0.20, 0.07, 0.06], [0.200, 0.025, 0.010]),
            ("rock", [0.13, 0.20, 0.24], [0.015, 0.002, 0.001]),
        ];
        for (name, absorption, transmission) in presets {
            let material =
                AcousticMaterialAsset::parse("wall.rveacoustic", &format!("preset = \"{name}\"\n"))
                    .unwrap();
            assert_eq!(material.absorption, absorption, "{name}");
            assert_eq!(material.scattering, 0.05, "{name}");
            assert_eq!(material.transmission, transmission, "{name}");
        }
        assert_eq!(
            AcousticMaterialPreset::Generic.properties(),
            AcousticMaterialAsset::default()
        );
    }

    #[test]
    fn explicit_coefficients_parse_and_round_trip() {
        let material = AcousticMaterialAsset::parse(
            "custom.rveacoustic",
            "absorption = [0.1, 0.2, 0.3]\nscattering = 0.4\ntransmission = [0.5, 0.6, 0.7]\n",
        )
        .unwrap();
        assert_eq!(material.absorption, [0.1, 0.2, 0.3]);
        assert_eq!(material.scattering, 0.4);
        assert_eq!(material.transmission, [0.5, 0.6, 0.7]);
        assert_eq!(
            AcousticMaterialAsset::parse("copy.rveacoustic", &material.to_toml().unwrap()).unwrap(),
            material
        );
    }

    #[test]
    fn acoustic_material_rejects_unknown_preset_invalid_values_and_oversize_input() {
        for input in [
            "preset = \"unknown\"",
            "absorption = [1.1, 0.2, 0.3]\nscattering = 0.4\ntransmission = [0.5, 0.6, 0.7]",
            "absorption = [0.1, 0.2, 0.3]\nscattering = -0.1\ntransmission = [0.5, 0.6, 0.7]",
            "absorption = [0.1, 0.2, 0.3]\nscattering = 0.4\ntransmission = [0.5, 1.1, 0.7]",
            "absorption = [0.1, 0.2, 0.3]",
        ] {
            assert!(
                AcousticMaterialAsset::parse("bad.rveacoustic", input).is_err(),
                "{input}"
            );
        }

        let oversized = " ".repeat(MAX_ACOUSTIC_MATERIAL_BYTES + 1);
        assert!(AcousticMaterialAsset::parse("large.rveacoustic", &oversized).is_err());
    }
}
