//! Scene component and frame instances for terrain resources.

use crate::ObjectHandle;
use crate::document::virtual_path_serde;
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};

/// Reference to a terrain resource rendered by a root static scene object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainComponent {
    #[serde(with = "virtual_path_serde")]
    pub terrain: VirtualPath,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub casts_shadow: bool,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// Active terrain object and its world origin for the current scene frame.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainInstance {
    pub object: ObjectHandle,
    pub path: VirtualPath,
    pub origin: [f32; 3],
    pub casts_shadow: bool,
}

#[cfg(test)]
mod tests {
    use super::TerrainComponent;
    use engine_files::VirtualPath;

    #[test]
    fn component_defaults_and_round_trips_shadow_flag() {
        let path = VirtualPath::parse("terrain/island.rveterrain").unwrap();
        let default = TerrainComponent {
            terrain: path.clone(),
            casts_shadow: true,
        };
        let serialized = toml::to_string(&default).unwrap();
        assert!(!serialized.contains("casts_shadow"));
        assert_eq!(
            toml::from_str::<TerrainComponent>(&serialized).unwrap(),
            default
        );

        let no_shadow = TerrainComponent {
            terrain: path,
            casts_shadow: false,
        };
        let serialized = toml::to_string(&no_shadow).unwrap();
        assert!(serialized.contains("casts_shadow = false"));
        assert_eq!(
            toml::from_str::<TerrainComponent>(&serialized).unwrap(),
            no_shadow
        );
    }
}
