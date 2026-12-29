//! Scene component and frame instances for terrain resources.

use crate::document::{option_virtual_path_serde, virtual_path_serde};
use crate::{ObjectHandle, PhysicsMaterialSettings};
use engine_core::position::WorldPoint;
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
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub collides: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub physics_material: Option<VirtualPath>,
    /// Distance from the camera, in metres, within which the player loads full chunks. `None`
    /// derives it from the terrain LOD and foliage distances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_distance: Option<f32>,
    #[serde(skip)]
    pub resolved_material: Option<PhysicsMaterialSettings>,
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
    pub layer: u8,
    pub path: VirtualPath,
    /// Origin in the coordinates of the frame.
    pub origin: [f32; 3],
    /// Exact world origin.
    pub position: WorldPoint,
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
            collides: true,
            physics_material: None,
            stream_distance: None,
            resolved_material: None,
        };
        let serialized = toml::to_string(&default).unwrap();
        assert!(!serialized.contains("casts_shadow"));
        assert!(!serialized.contains("collides"));
        assert!(!serialized.contains("physics_material"));
        assert!(!serialized.contains("stream_distance"));
        assert_eq!(
            toml::from_str::<TerrainComponent>(&serialized).unwrap(),
            default
        );

        let no_shadow = TerrainComponent {
            terrain: path,
            casts_shadow: false,
            collides: false,
            physics_material: Some(VirtualPath::parse("physics/ground.rvephysmat").unwrap()),
            stream_distance: Some(750.0),
            resolved_material: None,
        };
        let serialized = toml::to_string(&no_shadow).unwrap();
        assert!(serialized.contains("casts_shadow = false"));
        assert!(serialized.contains("collides = false"));
        assert!(serialized.contains("stream_distance = 750.0"));
        assert_eq!(
            toml::from_str::<TerrainComponent>(&serialized).unwrap(),
            no_shadow
        );
    }
}
