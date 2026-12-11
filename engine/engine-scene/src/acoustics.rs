//! Acoustic scene components and their validation.

use crate::acoustic_asset::ACOUSTIC_MATERIAL_EXTENSION;
use crate::document::{
    SceneError, option_virtual_path_serde, require_asset_path, require_extension,
};
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_ACOUSTIC_SHAPE_EXTENT: f32 = 10_000.0;
pub const MAX_ACOUSTIC_PROBE_EXTENT: f32 = 10_000.0;
pub const MAX_ACOUSTIC_PROBE_SPACING: f32 = 10_000.0;
pub const MAX_ACOUSTIC_PROBE_HEIGHT: f32 = 10_000.0;
/// Caps the conservative X/Z grid estimate before a later UNIFORMFLOOR bake allocates probes.
pub const MAX_ACOUSTIC_PROBE_COUNT: usize = 65_536;

/// Shape used by an acoustic geometry component.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcousticShapeKind {
    #[default]
    Box,
    Sphere,
    Capsule,
}

/// Role of a shape inside an acoustic group.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcousticShapeRole {
    #[default]
    Detail,
    Proxy,
}

/// Spatial output mode a script selects for spatial voices (`rve.audio.set_spatializer`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AudioSpatializer {
    /// HRTF binaural output, intended for headphones.
    #[default]
    Hrtf,
    /// Speaker panning.
    Panning,
}

impl AudioSpatializer {
    /// Parses the script name: `hrtf` or `panning`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "hrtf" => Some(Self::Hrtf),
            "panning" => Some(Self::Panning),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hrtf => "hrtf",
            Self::Panning => "panning",
        }
    }
}

/// Which shapes of an acoustic group a script selects (`set_acoustic_group`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AcousticGroupMode {
    /// Detail while the listener is inside the group's bounds, otherwise proxy.
    #[default]
    Auto,
    Detail,
    Proxy,
    /// No shapes of the group are simulated.
    Off,
}

impl AcousticGroupMode {
    /// Parses the script name: `auto`, `detail`, `proxy` or `off`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "auto" => Some(Self::Auto),
            "detail" => Some(Self::Detail),
            "proxy" => Some(Self::Proxy),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Local acoustic geometry attached to an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticShapeComponent {
    pub shape: AcousticShapeKind,
    pub half_extents: [f32; 3],
    pub radius: f32,
    /// Height of the capsule's cylindrical section, in meters.
    pub height: f32,
    pub offset: [f32; 3],
    /// An absent path uses Steam Audio's built-in generic material.
    #[serde(
        default,
        with = "option_virtual_path_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub material: Option<VirtualPath>,
    /// Empty means that the shape is always active.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// When omitted for a grouped shape, the runtime default is `detail`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<AcousticShapeRole>,
}

impl Default for AcousticShapeComponent {
    fn default() -> Self {
        Self {
            shape: AcousticShapeKind::Box,
            half_extents: [0.5; 3],
            radius: 0.5,
            height: 1.0,
            offset: [0.0; 3],
            material: None,
            group: String::new(),
            role: None,
        }
    }
}

/// Box volume that marks where a later probe bake may place probes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcousticProbesComponent {
    pub half_extents: [f32; 3],
    /// Spacing between probes, in meters.
    pub spacing: f32,
    /// Probe height above the floor, in meters.
    pub height: f32,
}

pub fn acoustic_shape_problem(shape: &AcousticShapeComponent) -> Option<&'static str> {
    let extent_ok =
        |value: f32| value.is_finite() && value > 0.0 && value <= MAX_ACOUSTIC_SHAPE_EXTENT;
    let geometry_ok = match shape.shape {
        AcousticShapeKind::Box => shape.half_extents.into_iter().all(extent_ok),
        AcousticShapeKind::Sphere => extent_ok(shape.radius),
        AcousticShapeKind::Capsule => extent_ok(shape.radius) && extent_ok(shape.height),
    };
    if !geometry_ok {
        return Some("acoustic_shape содержит некорректную геометрию");
    }
    if shape
        .offset
        .into_iter()
        .any(|value| !value.is_finite() || value.abs() > MAX_ACOUSTIC_SHAPE_EXTENT)
    {
        return Some("acoustic_shape.offset должен быть конечным и не превышать 10000 по модулю");
    }
    if shape.group.is_empty() && shape.role.is_some() {
        return Some("acoustic_shape.role разрешён только с непустым acoustic_shape.group");
    }
    None
}

pub(crate) fn validate_acoustic_shape(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    shape: &AcousticShapeComponent,
) -> Result<(), SceneError> {
    if let Some(problem) = acoustic_shape_problem(shape) {
        return Err(SceneError::new(source, Some(object_id), problem));
    }
    if let Some(path) = &shape.material {
        require_asset_path(source, object_id, assets, path, "акустический материал")?;
        require_extension(
            source,
            object_id,
            path,
            ACOUSTIC_MATERIAL_EXTENSION,
            "акустический материал",
        )?;
    }
    Ok(())
}

pub fn acoustic_probes_problem(probes: &AcousticProbesComponent) -> Option<&'static str> {
    if probes
        .half_extents
        .into_iter()
        .any(|value| !value.is_finite() || value <= 0.0 || value > MAX_ACOUSTIC_PROBE_EXTENT)
    {
        return Some("acoustic_probes.half_extents должны быть конечными и в диапазоне (0, 10000]");
    }
    if !probes.spacing.is_finite()
        || probes.spacing <= 0.0
        || probes.spacing > MAX_ACOUSTIC_PROBE_SPACING
    {
        return Some("acoustic_probes.spacing должен быть конечным и в диапазоне (0, 10000]");
    }
    if !probes.height.is_finite()
        || probes.height < 0.0
        || probes.height > MAX_ACOUSTIC_PROBE_HEIGHT
    {
        return Some("acoustic_probes.height должен быть конечным и в диапазоне [0, 10000]");
    }

    let spacing = f64::from(probes.spacing);
    let grid_x = (2.0 * f64::from(probes.half_extents[0]) / spacing).ceil() + 1.0;
    let grid_z = (2.0 * f64::from(probes.half_extents[2]) / spacing).ceil() + 1.0;
    if grid_x * grid_z > MAX_ACOUSTIC_PROBE_COUNT as f64 {
        return Some(
            "acoustic_probes оценивает больше допустимого лимита зондов; увеличьте spacing или уменьшите объём",
        );
    }
    None
}

pub(crate) fn validate_acoustic_probes(
    source: &str,
    object_id: &str,
    probes: &AcousticProbesComponent,
) -> Result<(), SceneError> {
    if let Some(problem) = acoustic_probes_problem(probes) {
        return Err(SceneError::new(source, Some(object_id), problem));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComponentKind, SceneDocument, World};

    #[test]
    fn script_mode_names_parse_and_round_trip() {
        for spatializer in [AudioSpatializer::Hrtf, AudioSpatializer::Panning] {
            assert_eq!(
                AudioSpatializer::parse(spatializer.as_str()),
                Some(spatializer)
            );
        }
        assert_eq!(AudioSpatializer::parse("stereo"), None);
        assert_eq!(
            AcousticGroupMode::parse("proxy"),
            Some(AcousticGroupMode::Proxy)
        );
        assert_eq!(
            AcousticGroupMode::parse("off"),
            Some(AcousticGroupMode::Off)
        );
        assert_eq!(AcousticGroupMode::parse("Detail"), None);
    }

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

    fn parse(component: &str, assets: &str) -> Result<SceneDocument, SceneError> {
        SceneDocument::parse(
            "scene.rvescene",
            &format!("{assets}{CAMERA}[[objects]]\nid = \"volume\"\n{component}"),
        )
    }

    #[test]
    fn acoustic_shapes_round_trip_and_omit_empty_optional_fields() {
        let assets = "[[assets]]\npath = \"/materials/wall.rveacoustic\"\n";
        for shape in [
            "shape = \"box\"\nhalf_extents = [1.0, 2.0, 3.0]\noffset = [0.5, 0.0, -0.5]\nmaterial = \"/materials/wall.rveacoustic\"\ngroup = \"building\"\nrole = \"proxy\"\n",
            "shape = \"sphere\"\nradius = 2.0\n",
            "shape = \"capsule\"\nradius = 0.25\nheight = 1.5\n",
        ] {
            let scene = parse(&format!("[objects.acoustic_shape]\n{shape}"), assets).unwrap();
            let saved = scene.to_toml().unwrap();
            let restored = SceneDocument::parse("scene.rvescene", &saved).unwrap();
            assert_eq!(
                restored.objects[1].acoustic_shape,
                scene.objects[1].acoustic_shape
            );
        }

        let saved = toml::to_string(&AcousticShapeComponent::default()).unwrap();
        assert!(!saved.contains("material"));
        assert!(!saved.contains("group"));
        assert!(!saved.contains("role"));
    }

    #[test]
    fn acoustic_shape_rejects_invalid_geometry_and_role_without_group() {
        for component in [
            "[objects.acoustic_shape]\nhalf_extents = [0.0, 1.0, 1.0]\n",
            "[objects.acoustic_shape]\nshape = \"sphere\"\nradius = -1.0\n",
            "[objects.acoustic_shape]\nshape = \"capsule\"\nheight = 0.0\n",
            "[objects.acoustic_shape]\nrole = \"detail\"\n",
        ] {
            assert!(parse(component, "").is_err(), "{component}");
        }
    }

    #[test]
    fn acoustic_shape_extent_limit_is_inclusive() {
        let at_limit = AcousticShapeComponent {
            half_extents: [MAX_ACOUSTIC_SHAPE_EXTENT; 3],
            ..AcousticShapeComponent::default()
        };
        assert_eq!(acoustic_shape_problem(&at_limit), None);

        let over_limit = AcousticShapeComponent {
            half_extents: [MAX_ACOUSTIC_SHAPE_EXTENT + 1.0, 1.0, 1.0],
            ..AcousticShapeComponent::default()
        };
        assert!(acoustic_shape_problem(&over_limit).is_some());
    }

    #[test]
    fn acoustic_shape_material_must_be_declared_with_the_right_extension() {
        let shape = "[objects.acoustic_shape]\nmaterial = \"/materials/wall.rveacoustic\"\n";
        assert!(parse(shape, "").unwrap_err().message.contains("[[assets]]"));
        let wrong_extension = "[[assets]]\npath = \"/materials/wall.toml\"\n";
        let error = parse(
            "[objects.acoustic_shape]\nmaterial = \"/materials/wall.toml\"\n",
            wrong_extension,
        )
        .unwrap_err();
        assert!(error.message.contains("rveacoustic"));
    }

    #[test]
    fn acoustic_probes_validate_ranges_round_trip_and_cap_probe_estimates() {
        let boundary = AcousticProbesComponent {
            half_extents: [127.5, 1.0, 127.5],
            spacing: 1.0,
            height: 1.5,
        };
        assert_eq!(acoustic_probes_problem(&boundary), None);

        let over_limit = AcousticProbesComponent {
            half_extents: [128.0, 1.0, 128.0],
            ..boundary
        };
        assert!(acoustic_probes_problem(&over_limit).is_some());

        let input = "[objects.acoustic_probes]\nhalf_extents = [2.0, 3.0, 4.0]\nspacing = 1.5\nheight = 1.2\n";
        let scene = parse(input, "").unwrap();
        let saved = scene.to_toml().unwrap();
        let restored = SceneDocument::parse("scene.rvescene", &saved).unwrap();
        assert_eq!(
            restored.objects[1].acoustic_probes,
            scene.objects[1].acoustic_probes
        );

        for component in [
            "[objects.acoustic_probes]\nhalf_extents = [0.0, 1.0, 1.0]\nspacing = 1.0\nheight = 1.0\n",
            "[objects.acoustic_probes]\nhalf_extents = [1.0, 1.0, 1.0]\nspacing = 0.0\nheight = 1.0\n",
            "[objects.acoustic_probes]\nhalf_extents = [1.0, 1.0, 1.0]\nspacing = 1.0\nheight = -1.0\n",
            "[objects.acoustic_probes]\nhalf_extents = [128.0, 1.0, 128.0]\nspacing = 1.0\nheight = 1.0\n",
        ] {
            assert!(parse(component, "").is_err(), "{component}");
        }
    }

    #[test]
    fn world_keeps_acoustic_components_and_reports_typed_presence() {
        let scene = parse(
            "[objects.acoustic_shape]\ngroup = \"hall\"\n[objects.acoustic_probes]\nhalf_extents = [2.0, 3.0, 2.0]\nspacing = 1.0\nheight = 1.5\n",
            "",
        )
        .unwrap();
        let world = World::from_document(&scene).unwrap();
        let object = world
            .objects()
            .iter()
            .find(|object| object.id == "volume")
            .unwrap();
        assert_eq!(world.acoustic_shape(object.handle).unwrap().group, "hall");
        assert_eq!(
            world.acoustic_probes(object.handle).unwrap().half_extents,
            [2.0, 3.0, 2.0]
        );
        assert_eq!(
            world.has_component(object.handle, &ComponentKind::AcousticShape),
            Some(true)
        );
        assert_eq!(
            world.has_component(object.handle, &ComponentKind::AcousticProbes),
            Some(true)
        );
    }

    #[test]
    fn legacy_scene_serialization_matches_its_golden_bytes() {
        let scene = SceneDocument::parse("scene.rvescene", CAMERA).unwrap();
        assert_eq!(
            scene.to_toml().unwrap(),
            r#"assets = []

[[objects]]
id = "camera"
lite_scripts = []
heavy_scripts = []

[objects.transform]
position = [
    0.0,
    0.0,
    0.0,
]
rotation = [
    0.0,
    0.0,
    0.0,
]
scale = [
    1.0,
    1.0,
    1.0,
]

[objects.camera]
active = false
"#
        );
    }
}
