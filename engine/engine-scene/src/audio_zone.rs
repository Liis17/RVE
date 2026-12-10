//! Scene audio zones and their validation.

use crate::document::{
    SceneError, option_virtual_path_serde, require_asset_path, require_extension,
    virtual_path_serde,
};
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_AUDIO_ZONE_RULES: usize = 32;
pub const MAX_AUDIO_ZONE_EXTENT: f32 = 10_000.0;
pub const MAX_AUDIO_ZONE_MARGIN: f32 = 10_000.0;
pub const MAX_AUDIO_ZONE_RATE_PER_MINUTE: f32 = 600.0;
pub const MAX_AUDIO_ZONE_BURST: u32 = 64;
pub const MAX_AUDIO_ZONE_HEIGHT: f32 = 10_000.0;

/// Local geometry used by an audio zone.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AudioZoneShape {
    Box { half_extents: [f32; 3] },
    Sphere { radius: f32 },
    Line { start: [f32; 3], end: [f32; 3] },
}

impl Default for AudioZoneShape {
    fn default() -> Self {
        Self::Box {
            half_extents: [0.5; 3],
        }
    }
}

/// One Poisson-scattered sound event rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioZoneRule {
    #[serde(with = "virtual_path_serde")]
    pub event: VirtualPath,
    pub per_minute: f32,
    pub burst: u32,
    pub height: f32,
}

/// Local sound zone attached to an object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioZoneComponent {
    pub shape: AudioZoneShape,
    #[serde(skip_serializing_if = "is_zero")]
    pub margin: f32,
    #[serde(
        rename = "loop",
        with = "option_virtual_path_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub loop_clip: Option<VirtualPath>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<AudioZoneRule>,
}

impl Default for AudioZoneComponent {
    fn default() -> Self {
        Self {
            shape: AudioZoneShape::default(),
            margin: 0.0,
            loop_clip: None,
            rules: Vec::new(),
        }
    }
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

pub fn audio_zone_problem(zone: &AudioZoneComponent) -> Option<&'static str> {
    if !zone.margin.is_finite() || !(0.0..=MAX_AUDIO_ZONE_MARGIN).contains(&zone.margin) {
        return Some("audio_zone.margin должен быть конечным и в диапазоне 0..=10000");
    }
    if zone.rules.len() > MAX_AUDIO_ZONE_RULES {
        return Some("audio_zone.rules превышает допустимый лимит");
    }
    let coordinate_ok = |value: f32| value.is_finite() && value.abs() <= MAX_AUDIO_ZONE_EXTENT;
    let shape_ok = match zone.shape {
        AudioZoneShape::Box { half_extents } => half_extents
            .into_iter()
            .all(|value| value.is_finite() && (0.0..=MAX_AUDIO_ZONE_EXTENT).contains(&value)),
        AudioZoneShape::Sphere { radius } => {
            radius.is_finite() && (0.0..=MAX_AUDIO_ZONE_EXTENT).contains(&radius)
        }
        AudioZoneShape::Line { start, end } => start.into_iter().chain(end).all(coordinate_ok),
    };
    if !shape_ok {
        return Some("audio_zone.shape содержит некорректную геометрию");
    }
    for rule in &zone.rules {
        if !rule.per_minute.is_finite()
            || !(0.0..=MAX_AUDIO_ZONE_RATE_PER_MINUTE).contains(&rule.per_minute)
        {
            return Some("audio_zone.rules.per_minute должен быть конечным и в диапазоне 0..=600");
        }
        if rule.burst > MAX_AUDIO_ZONE_BURST {
            return Some("audio_zone.rules.burst превышает допустимый лимит");
        }
        if !rule.height.is_finite() || !(0.0..=MAX_AUDIO_ZONE_HEIGHT).contains(&rule.height) {
            return Some("audio_zone.rules.height должен быть конечным и в диапазоне 0..=10000");
        }
    }
    None
}

pub(crate) fn validate_audio_zone(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    zone: &AudioZoneComponent,
) -> Result<(), SceneError> {
    if let Some(problem) = audio_zone_problem(zone) {
        return Err(SceneError::new(source, Some(object_id), problem));
    }
    if let Some(path) = &zone.loop_clip {
        require_asset_path(source, object_id, assets, path, "audio_zone.loop")?;
        let extension = std::path::Path::new(path.as_str())
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase);
        if !matches!(extension.as_deref(), Some("wav" | "ogg" | "rvesound")) {
            return Err(SceneError::new(
                source,
                Some(object_id),
                format!(
                    "audio_zone.loop /{} должен иметь расширение .wav, .ogg или .rvesound",
                    path.as_str()
                ),
            ));
        }
    }
    for rule in &zone.rules {
        require_asset_path(
            source,
            object_id,
            assets,
            &rule.event,
            "audio_zone.rules.event",
        )?;
        require_extension(
            source,
            object_id,
            &rule.event,
            "rvesound",
            "audio_zone.rules.event",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SceneDocument;

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

    fn parse(zone: &str, assets: &str) -> Result<SceneDocument, SceneError> {
        SceneDocument::parse(
            "zone.rvescene",
            &format!("{assets}{CAMERA}[[objects]]\nid = \"zone\"\n{zone}"),
        )
    }

    #[test]
    fn zone_round_trips_all_shapes_and_scatter_rules() {
        let assets = "[[assets]]\npath = \"/audio/wind.ogg\"\n[[assets]]\npath = \"/audio/birds.rvesound\"\n";
        for shape in [
            "{ kind = \"box\", half_extents = [1.0, 2.0, 3.0] }",
            "{ kind = \"sphere\", radius = 2.0 }",
            "{ kind = \"line\", start = [0.0, 0.0, 0.0], end = [2.0, 0.0, 0.0] }",
        ] {
            let scene = parse(
                &format!(
                    "[objects.audio_zone]\nshape = {shape}\nmargin = 3.0\nloop = \"/audio/wind.ogg\"\nrules = [{{ event = \"/audio/birds.rvesound\", per_minute = 8.0, burst = 2, height = 1.5 }}]\n"
                ),
                assets,
            )
            .unwrap();
            let serialized = scene.to_toml().unwrap();
            let round_trip = SceneDocument::parse("zone.rvescene", &serialized).unwrap();
            assert_eq!(
                round_trip.objects[1].audio_zone, scene.objects[1].audio_zone,
                "shape {shape}"
            );
        }
    }

    #[test]
    fn zone_paths_must_be_declared_and_rules_must_be_sound_events() {
        let undeclared_loop =
            parse("[objects.audio_zone]\nloop = \"/audio/wind.ogg\"\n", "").unwrap_err();
        assert!(undeclared_loop.message.contains("отсутствует в [[assets]]"));

        let undeclared_rule = parse(
            "[objects.audio_zone]\nrules = [{ event = \"/audio/birds.rvesound\", per_minute = 1.0, burst = 1, height = 0.0 }]\n",
            "",
        )
        .unwrap_err();
        assert!(undeclared_rule.message.contains("отсутствует в [[assets]]"));

        let wrong_extension = parse(
            "[objects.audio_zone]\nrules = [{ event = \"/audio/birds.wav\", per_minute = 1.0, burst = 1, height = 0.0 }]\n",
            "[[assets]]\npath = \"/audio/birds.wav\"\n",
        )
        .unwrap_err();
        assert!(wrong_extension.message.contains(".rvesound"));

        let wrong_loop_extension = parse(
            "[objects.audio_zone]\nloop = \"/audio/wind.mp3\"\n",
            "[[assets]]\npath = \"/audio/wind.mp3\"\n",
        )
        .unwrap_err();
        assert!(
            wrong_loop_extension
                .message
                .contains(".wav, .ogg или .rvesound")
        );
    }

    #[test]
    fn zone_rejects_non_finite_negative_and_over_limit_values() {
        for fields in [
            "margin = -1.0",
            "margin = nan",
            "margin = 10001.0",
            "shape = { kind = \"sphere\", radius = -1.0 }",
            "shape = { kind = \"sphere\", radius = 10001.0 }",
            "shape = { kind = \"box\", half_extents = [1.0, inf, 1.0] }",
            "shape = { kind = \"box\", half_extents = [10001.0, 1.0, 1.0] }",
            "shape = { kind = \"line\", start = [0.0, 0.0, 0.0], end = [10001.0, 0.0, 0.0] }",
            "rules = [{ event = \"/audio/birds.rvesound\", per_minute = -1.0, burst = 1, height = 0.0 }]",
            "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 601.0, burst = 1, height = 0.0 }]",
            "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 1.0, burst = 65, height = 0.0 }]",
            "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 1.0, burst = 1, height = -1.0 }]",
            "rules = [{ event = \"/audio/birds.rvesound\", per_minute = 1.0, burst = 1, height = 10001.0 }]",
        ] {
            let text = if fields.contains("birds.rvesound") {
                parse(
                    &format!("[objects.audio_zone]\n{fields}\n"),
                    "[[assets]]\npath = \"/audio/birds.rvesound\"\n",
                )
            } else {
                parse(&format!("[objects.audio_zone]\n{fields}\n"), "")
            };
            assert!(text.is_err(), "{fields}");
        }
    }

    #[test]
    fn zone_rejects_unknown_component_and_shape_fields() {
        let unknown_component = parse("[objects.audio_zone]\nlooping = true\n", "").unwrap_err();
        assert!(unknown_component.message.contains("unknown field"));

        let unknown_shape = parse(
            "[objects.audio_zone]\nshape = { kind = \"box\", half_extents = [1.0, 1.0, 1.0], radius = 1.0 }\n",
            "",
        )
        .unwrap_err();
        assert!(unknown_shape.message.contains("unknown field"));
    }

    #[test]
    fn zone_accepts_inclusive_limits_and_enforces_the_rule_count_limit() {
        let assets = "[[assets]]\npath = \"/audio/wind.wav\"\n[[assets]]\npath = \"/audio/birds.rvesound\"\n";
        parse(
            "[objects.audio_zone]\nshape = { kind = \"box\", half_extents = [10000.0, 10000.0, 10000.0] }\nmargin = 10000.0\nloop = \"/audio/wind.wav\"\nrules = [{ event = \"/audio/birds.rvesound\", per_minute = 600.0, burst = 64, height = 10000.0 }]\n",
            assets,
        )
        .expect("включительные верхние границы принимаются");

        let rule =
            "{ event = \"/audio/birds.rvesound\", per_minute = 0.0, burst = 0, height = 0.0 }";
        let at_limit = vec![rule; MAX_AUDIO_ZONE_RULES].join(", ");
        parse(
            &format!("[objects.audio_zone]\nrules = [{at_limit}]\n"),
            assets,
        )
        .expect("разрешено максимальное число правил");

        let over_limit = vec![rule; MAX_AUDIO_ZONE_RULES + 1].join(", ");
        let error = parse(
            &format!("[objects.audio_zone]\nrules = [{over_limit}]\n"),
            assets,
        )
        .unwrap_err();
        assert!(error.message.contains("лимит"), "{error}");
    }
}
