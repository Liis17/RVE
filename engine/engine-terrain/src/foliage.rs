use crate::TerrainError;
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainFoliageKind {
    Card,
    Mesh,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(try_from = "FoliageFields", into = "FoliageFields")]
pub struct TerrainFoliageType {
    pub id: u8,
    pub name: String,
    pub kind: Option<TerrainFoliageKind>,
    pub density: f32,
    pub scale: [f32; 2],
    pub random_yaw: bool,
    pub align_to_normal: f32,
    pub max_distance: f32,
    pub fade_distance: f32,
    pub casts_shadow: bool,
    pub wind_bend: f32,
    pub alpha_cutoff: f32,
    pub width: f32,
    pub height: f32,
    pub texture: Option<String>,
    pub model: Option<String>,
    pub materials: Vec<String>,
    /// Distance in metres beyond which a mesh is drawn as a billboard; 0 disables billboards.
    pub billboard_distance: f32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FoliageFields {
    id: u8,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<TerrainFoliageKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    density: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    random_yaw: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    align_to_normal: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_distance: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fade_distance: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    casts_shadow: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wind_bend: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alpha_cutoff: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    texture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    materials: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    billboard_distance: Option<f32>,
}

/// Generated trees are far too detailed to draw as meshes up to the horizon.
pub fn default_billboard_distance(model: Option<&str>) -> f32 {
    let tree = model.is_some_and(|path| path.to_ascii_lowercase().ends_with(".rvetree"));
    if tree { 60.0 } else { 0.0 }
}

impl TerrainFoliageType {
    pub fn new(id: u8, name: impl Into<String>) -> Self {
        Self::with_kind(id, name, None)
    }

    pub fn with_kind(id: u8, name: impl Into<String>, kind: Option<TerrainFoliageKind>) -> Self {
        let mesh = kind == Some(TerrainFoliageKind::Mesh);
        let max_distance = if mesh { 300.0 } else { 80.0 };
        Self {
            id,
            name: name.into(),
            kind,
            density: 1.0,
            scale: [1.0, 1.0],
            random_yaw: true,
            align_to_normal: 0.0,
            max_distance: if mesh { 300.0 } else { 80.0 },
            fade_distance: max_distance * 0.1,
            casts_shadow: mesh,
            wind_bend: if mesh { 0.3 } else { 1.0 },
            alpha_cutoff: 0.5,
            width: 1.0,
            height: 1.0,
            texture: None,
            model: None,
            materials: Vec::new(),
            billboard_distance: 0.0,
        }
    }

    /// Whether distant instances are billboards: a distance at or past `max_distance` leaves none.
    pub fn has_billboards(&self) -> bool {
        self.kind == Some(TerrainFoliageKind::Mesh)
            && self.billboard_distance > 0.0
            && self.billboard_distance < self.max_distance
    }

    fn error(&self, field: &str, message: &str) -> TerrainError {
        TerrainError::InvalidManifest(format!(
            "foliage type '{}' ({}): {field} {message}",
            self.name, self.id
        ))
    }

    pub(crate) fn validate(&self) -> Result<(), TerrainError> {
        if !self.density.is_finite() || !(0.0..=64.0).contains(&self.density) {
            return Err(self.error("density", "must be finite and in [0.0, 64.0]"));
        }
        if !self.align_to_normal.is_finite() || !(0.0..=1.0).contains(&self.align_to_normal) {
            return Err(self.error("align_to_normal", "must be finite and in [0.0, 1.0]"));
        }
        if !self.max_distance.is_finite() || !(1.0..=2000.0).contains(&self.max_distance) {
            return Err(self.error("max_distance", "must be finite and in [1.0, 2000.0]"));
        }
        if !self.fade_distance.is_finite()
            || !(0.0..=self.max_distance).contains(&self.fade_distance)
        {
            return Err(self.error(
                "fade_distance",
                "must be finite and in [0.0, self.max_distance]",
            ));
        }
        if !self.billboard_distance.is_finite()
            || !(0.0..=2000.0).contains(&self.billboard_distance)
        {
            return Err(self.error("billboard_distance", "must be finite and in [0.0, 2000.0]"));
        }
        if self.billboard_distance != 0.0 && self.kind != Some(TerrainFoliageKind::Mesh) {
            return Err(self.error("billboard_distance", "is only allowed for mesh"));
        }
        if !self.wind_bend.is_finite() || !(0.0..=4.0).contains(&self.wind_bend) {
            return Err(self.error("wind_bend", "must be finite and in [0.0, 4.0]"));
        }
        if !self.alpha_cutoff.is_finite() || !(0.0..=1.0).contains(&self.alpha_cutoff) {
            return Err(self.error("alpha_cutoff", "must be finite and in [0.0, 1.0]"));
        }
        if !self.width.is_finite() || !(0.01..=20.0).contains(&self.width) {
            return Err(self.error("width", "must be finite and in [0.01, 20.0]"));
        }
        if !self.height.is_finite() || !(0.01..=20.0).contains(&self.height) {
            return Err(self.error("height", "must be finite and in [0.01, 20.0]"));
        }
        if self
            .scale
            .iter()
            .any(|v| !v.is_finite() || !(0.01..=100.0).contains(v))
            || self.scale[0] > self.scale[1]
        {
            return Err(self.error("scale", "must have finite 0.01 <= min <= max <= 100"));
        }
        for (field, path) in [
            ("texture", self.texture.as_ref()),
            ("model", self.model.as_ref()),
        ] {
            if let Some(path) = path {
                VirtualPath::parse(path).map_err(|e| self.error(field, &e.to_string()))?;
            }
        }
        for path in &self.materials {
            VirtualPath::parse(path).map_err(|e| self.error("materials", &e.to_string()))?;
        }
        match self.kind {
            Some(TerrainFoliageKind::Card) => {
                if self.texture.is_none() {
                    return Err(self.error("texture", "is required for card"));
                }
                if self.model.is_some() {
                    return Err(self.error("model", "is only allowed for mesh"));
                }
                if !self.materials.is_empty() {
                    return Err(self.error("materials", "is only allowed for mesh"));
                }
            }
            Some(TerrainFoliageKind::Mesh) => {
                if self.model.is_none() {
                    return Err(self.error("model", "is required for mesh"));
                }
                if self.texture.is_some() {
                    return Err(self.error("texture", "is only allowed for card"));
                }
                if self.alpha_cutoff != 0.5 || self.width != 1.0 || self.height != 1.0 {
                    return Err(
                        self.error("alpha_cutoff/width/height", "are only allowed for card")
                    );
                }
            }
            None => {
                if self.texture.is_some()
                    || self.model.is_some()
                    || !self.materials.is_empty()
                    || self.alpha_cutoff != 0.5
                    || self.width != 1.0
                    || self.height != 1.0
                {
                    return Err(self.error("kind", "is required for card or mesh fields"));
                }
            }
        }
        Ok(())
    }
}

impl TryFrom<FoliageFields> for TerrainFoliageType {
    type Error = TerrainError;
    fn try_from(raw: FoliageFields) -> Result<Self, Self::Error> {
        let mut value = Self::with_kind(raw.id, raw.name, raw.kind);
        if raw.kind != Some(TerrainFoliageKind::Mesh) {
            for (field, present) in [
                ("materials", raw.materials.is_some()),
                ("billboard_distance", raw.billboard_distance.is_some()),
            ] {
                if present {
                    return Err(value.error(field, "is only allowed for mesh"));
                }
            }
        }
        if raw.kind != Some(TerrainFoliageKind::Card) {
            for (field, present) in [
                ("alpha_cutoff", raw.alpha_cutoff.is_some()),
                ("width", raw.width.is_some()),
                ("height", raw.height.is_some()),
            ] {
                if present {
                    return Err(value.error(field, "is only allowed for card"));
                }
            }
        }
        if let Some(v) = raw.density {
            value.density = v;
        }
        if let Some(v) = raw.scale {
            value.scale = v;
        }
        if let Some(v) = raw.random_yaw {
            value.random_yaw = v;
        }
        if let Some(v) = raw.align_to_normal {
            value.align_to_normal = v;
        }
        if let Some(v) = raw.max_distance {
            value.max_distance = v;
        }
        value.fade_distance = raw.fade_distance.unwrap_or(value.max_distance * 0.1);
        if let Some(v) = raw.casts_shadow {
            value.casts_shadow = v;
        }
        if let Some(v) = raw.wind_bend {
            value.wind_bend = v;
        }
        if let Some(v) = raw.alpha_cutoff {
            value.alpha_cutoff = v;
        }
        if let Some(v) = raw.width {
            value.width = v;
        }
        if let Some(v) = raw.height {
            value.height = v;
        }
        value.texture = raw.texture;
        value.billboard_distance = raw
            .billboard_distance
            .unwrap_or_else(|| default_billboard_distance(raw.model.as_deref()));
        value.model = raw.model;
        value.materials = raw.materials.unwrap_or_default();
        value.validate()?;
        Ok(value)
    }
}

impl From<TerrainFoliageType> for FoliageFields {
    fn from(value: TerrainFoliageType) -> Self {
        let mut defaults = TerrainFoliageType::with_kind(value.id, "", value.kind);
        defaults.fade_distance = value.max_distance * 0.1;
        Self {
            id: value.id,
            name: value.name,
            kind: value.kind,
            density: (value.density != defaults.density).then_some(value.density),
            scale: (value.scale != defaults.scale).then_some(value.scale),
            random_yaw: (value.random_yaw != defaults.random_yaw).then_some(value.random_yaw),
            align_to_normal: (value.align_to_normal != defaults.align_to_normal)
                .then_some(value.align_to_normal),
            max_distance: (value.max_distance != defaults.max_distance)
                .then_some(value.max_distance),
            fade_distance: (value.fade_distance != defaults.fade_distance)
                .then_some(value.fade_distance),
            casts_shadow: (value.casts_shadow != defaults.casts_shadow)
                .then_some(value.casts_shadow),
            wind_bend: (value.wind_bend != defaults.wind_bend).then_some(value.wind_bend),
            alpha_cutoff: (value.alpha_cutoff != defaults.alpha_cutoff)
                .then_some(value.alpha_cutoff),
            width: (value.width != defaults.width).then_some(value.width),
            height: (value.height != defaults.height).then_some(value.height),
            billboard_distance: (value.billboard_distance
                != default_billboard_distance(value.model.as_deref()))
            .then_some(value.billboard_distance),
            texture: value.texture,
            model: value.model,
            materials: (!value.materials.is_empty()).then_some(value.materials),
        }
    }
}
