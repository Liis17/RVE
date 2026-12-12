use crate::{ChunkCoord, TerrainError};
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const DEFAULT_CELL_SIZE: f64 = 1.0;
pub const DEFAULT_HEIGHT_STEP: f64 = 1.0 / 64.0;
pub const DEFAULT_TERRAIN_LAYER_TILING: f64 = 1.0;
pub const DEFAULT_TERRAIN_LAYER_ROUGHNESS: f32 = 0.8;
pub const DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH: f32 = 0.2;
pub const DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD: f32 = 0.7;
pub const MAX_TERRAIN_LAYERS: usize = 32;
const TERRAIN_LOD_PATCH_CELLS: f64 = 16.0;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainLayer {
    pub id: u8,
    pub name: String,
    pub albedo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<String>,
    #[serde(
        default = "default_layer_tiling",
        skip_serializing_if = "is_default_layer_tiling"
    )]
    pub tiling: f64,
    #[serde(
        default = "default_layer_roughness",
        skip_serializing_if = "is_default_layer_roughness"
    )]
    pub roughness: f32,
    #[serde(default, skip_serializing_if = "is_default_layer_variation")]
    pub variation: TerrainTileVariation,
}

impl TerrainLayer {
    pub fn new(id: u8, name: impl Into<String>, albedo: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            albedo: albedo.into(),
            normal: None,
            height: None,
            tiling: DEFAULT_TERRAIN_LAYER_TILING,
            roughness: DEFAULT_TERRAIN_LAYER_ROUGHNESS,
            variation: TerrainTileVariation::Free,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainTileVariation {
    Off,
    Offset,
    QuarterTurns,
    #[default]
    Free,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainRenderSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lod_base_distance: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_blend_depth: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triplanar_threshold: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variation_projections: Option<TerrainVariationProjections>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainVariationProjections {
    #[default]
    All,
    TopOnly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedTerrainRenderSettings {
    pub lod_base_distance: f32,
    pub height_blend_depth: f32,
    pub triplanar_threshold: f32,
    pub variation_projections: TerrainVariationProjections,
}

impl TerrainRenderSettings {
    pub fn resolve(&self, cell_size: f64) -> ResolvedTerrainRenderSettings {
        ResolvedTerrainRenderSettings {
            lod_base_distance: self
                .lod_base_distance
                .unwrap_or_else(|| default_lod_base_distance(cell_size) as f32),
            height_blend_depth: self
                .height_blend_depth
                .unwrap_or(DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH),
            triplanar_threshold: self
                .triplanar_threshold
                .unwrap_or(DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD),
            variation_projections: self.variation_projections.unwrap_or_default(),
        }
    }

    fn omit_defaults(&mut self, cell_size: f64) {
        if self
            .lod_base_distance
            .is_some_and(|value| value == default_lod_base_distance(cell_size) as f32)
        {
            self.lod_base_distance = None;
        }
        if self
            .height_blend_depth
            .is_some_and(|value| value == DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH)
        {
            self.height_blend_depth = None;
        }
        if self
            .triplanar_threshold
            .is_some_and(|value| value == DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD)
        {
            self.triplanar_threshold = None;
        }
        if self.variation_projections == Some(TerrainVariationProjections::All) {
            self.variation_projections = None;
        }
    }

    fn is_empty(&self) -> bool {
        self.lod_base_distance.is_none()
            && self.height_blend_depth.is_none()
            && self.triplanar_threshold.is_none()
            && self.variation_projections.is_none()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainFoliageType {
    pub id: u8,
    pub name: String,
}

impl TerrainFoliageType {
    pub fn new(id: u8, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainDesc {
    pub version: u16,
    #[serde(default = "default_cell_size")]
    pub cell_size: f64,
    #[serde(default = "default_height_step")]
    pub height_step: f64,
    pub layers: Vec<TerrainLayer>,
    #[serde(default)]
    pub foliage_types: Vec<TerrainFoliageType>,
    #[serde(default, with = "chunk_coords")]
    pub chunks: Vec<ChunkCoord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<TerrainRenderSettings>,
}

impl TerrainDesc {
    pub fn new(layers: Vec<TerrainLayer>) -> Self {
        Self {
            version: 2,
            cell_size: DEFAULT_CELL_SIZE,
            height_step: DEFAULT_HEIGHT_STEP,
            layers,
            foliage_types: Vec::new(),
            chunks: Vec::new(),
            render: None,
        }
    }

    pub fn from_toml(source: &str) -> Result<Self, TerrainError> {
        let value: toml::Value = toml::from_str(source)
            .map_err(|error| TerrainError::InvalidManifest(error.to_string()))?;
        if let Some(version) = value
            .get("version")
            .and_then(toml::Value::as_integer)
            .and_then(|version| u16::try_from(version).ok())
            && version != 2
        {
            return Err(TerrainError::UnsupportedVersion(version));
        }
        let desc: Self = value
            .try_into()
            .map_err(|error: toml::de::Error| TerrainError::InvalidManifest(error.to_string()))?;
        desc.validate()?;
        Ok(desc)
    }

    pub fn to_toml(&self) -> Result<String, TerrainError> {
        self.validate()?;
        let mut serializable = self.clone();
        if let Some(render) = &mut serializable.render {
            render.omit_defaults(self.cell_size);
            if render.is_empty() {
                serializable.render = None;
            }
        }
        toml::to_string(&serializable)
            .map_err(|error| TerrainError::InvalidManifest(error.to_string()))
    }

    pub fn validate(&self) -> Result<(), TerrainError> {
        if self.version != 2 {
            return Err(TerrainError::UnsupportedVersion(self.version));
        }
        if !self.cell_size.is_finite() || !(0.25..=4.0).contains(&self.cell_size) {
            return Err(TerrainError::InvalidManifest(
                "cell_size must be finite and between 0.25 and 4 meters".into(),
            ));
        }
        let height_step_f32 = self.height_step as f32;
        if !self.height_step.is_finite()
            || self.height_step <= 0.0
            || !height_step_f32.is_finite()
            || height_step_f32 <= 0.0
        {
            return Err(TerrainError::InvalidManifest(
                "height_step must be finite and greater than zero in f32".into(),
            ));
        }
        if self.layers.is_empty() {
            return Err(TerrainError::InvalidManifest(
                "at least one terrain layer is required".into(),
            ));
        }
        if self.layers.len() > MAX_TERRAIN_LAYERS {
            return Err(TerrainError::InvalidManifest(format!(
                "a terrain may define at most {MAX_TERRAIN_LAYERS} layers"
            )));
        }

        if let Some(render) = &self.render {
            let resolved = render.resolve(self.cell_size);
            let minimum_lod = minimum_lod_base_distance(self.cell_size) as f32;
            if !resolved.lod_base_distance.is_finite()
                || resolved.lod_base_distance < minimum_lod
                || !(resolved.lod_base_distance * 16.0).is_finite()
            {
                return Err(TerrainError::InvalidManifest(format!(
                    "render.lod_base_distance must be at least {minimum_lod} and must not overflow"
                )));
            }
            if !resolved.height_blend_depth.is_finite()
                || !(0.0..=1.0).contains(&resolved.height_blend_depth)
                || resolved.height_blend_depth == 0.0
            {
                return Err(TerrainError::InvalidManifest(
                    "render.height_blend_depth must be in (0, 1]".into(),
                ));
            }
            if !resolved.triplanar_threshold.is_finite()
                || !(0.0..=1.0).contains(&resolved.triplanar_threshold)
            {
                return Err(TerrainError::InvalidManifest(
                    "render.triplanar_threshold must be in [0, 1]".into(),
                ));
            }
        }

        let mut layer_ids = BTreeSet::new();
        for layer in &self.layers {
            if layer.id == u8::MAX || !layer_ids.insert(layer.id) {
                return Err(TerrainError::InvalidManifest(format!(
                    "terrain layer id {} is reserved or duplicated",
                    layer.id
                )));
            }
            if layer.name.trim().is_empty() {
                return Err(TerrainError::InvalidManifest(
                    "terrain layer name cannot be empty".into(),
                ));
            }
            VirtualPath::parse(&layer.albedo).map_err(|error| {
                TerrainError::InvalidManifest(format!("invalid albedo path: {error}"))
            })?;
            if let Some(normal) = &layer.normal {
                VirtualPath::parse(normal).map_err(|error| {
                    TerrainError::InvalidManifest(format!("invalid normal path: {error}"))
                })?;
            }
            if let Some(height) = &layer.height {
                VirtualPath::parse(height).map_err(|error| {
                    TerrainError::InvalidManifest(format!("invalid height path: {error}"))
                })?;
            }
            let tiling_f32 = layer.tiling as f32;
            if !layer.tiling.is_finite()
                || layer.tiling <= 0.0
                || !tiling_f32.is_finite()
                || tiling_f32 <= 0.0
            {
                return Err(TerrainError::InvalidManifest(format!(
                    "terrain layer {} tiling must be finite and greater than zero in f32",
                    layer.id
                )));
            }
            if !layer.roughness.is_finite() || !(0.0..=1.0).contains(&layer.roughness) {
                return Err(TerrainError::InvalidManifest(format!(
                    "terrain layer {} roughness must be in [0, 1]",
                    layer.id
                )));
            }
        }

        let mut foliage_ids = BTreeSet::new();
        for foliage in &self.foliage_types {
            if foliage.id == u8::MAX || !foliage_ids.insert(foliage.id) {
                return Err(TerrainError::InvalidManifest(format!(
                    "foliage type id {} is reserved or duplicated",
                    foliage.id
                )));
            }
            if foliage.name.trim().is_empty() {
                return Err(TerrainError::InvalidManifest(
                    "foliage type name cannot be empty".into(),
                ));
            }
        }

        let mut chunks = BTreeSet::new();
        for coord in &self.chunks {
            if !chunks.insert(*coord) {
                return Err(TerrainError::InvalidManifest(format!(
                    "terrain chunk coordinate {coord} is duplicated"
                )));
            }
        }
        Ok(())
    }

    pub fn layer(&self, id: u8) -> Option<&TerrainLayer> {
        self.layers.iter().find(|layer| layer.id == id)
    }

    pub fn foliage_type(&self, id: u8) -> Option<&TerrainFoliageType> {
        self.foliage_types.iter().find(|foliage| foliage.id == id)
    }

    pub fn chunk_path(
        manifest_path: &VirtualPath,
        coord: ChunkCoord,
    ) -> Result<VirtualPath, TerrainError> {
        let stem = Self::manifest_stem(manifest_path)?;
        VirtualPath::parse(&format!(
            "{stem}.chunks/c_{}_{}.rvetchunk",
            coord.x, coord.z
        ))
        .map_err(|error| TerrainError::InvalidManifestPath(error.to_string()))
    }

    pub fn manifest_stem(manifest_path: &VirtualPath) -> Result<&str, TerrainError> {
        let path = manifest_path.as_str();
        let Some((stem, extension)) = path.rsplit_once('.') else {
            return Err(TerrainError::InvalidManifestPath(path.to_owned()));
        };
        if !extension.eq_ignore_ascii_case("rveterrain") {
            return Err(TerrainError::InvalidManifestPath(path.to_owned()));
        }
        Ok(stem)
    }
}

pub fn minimum_lod_base_distance(cell_size: f64) -> f64 {
    (2.5_f32 * std::f32::consts::SQRT_2 * TERRAIN_LOD_PATCH_CELLS as f32 * cell_size as f32) as f64
}

fn default_lod_base_distance(cell_size: f64) -> f64 {
    60.0_f64.max(minimum_lod_base_distance(cell_size))
}

fn default_cell_size() -> f64 {
    DEFAULT_CELL_SIZE
}

fn default_height_step() -> f64 {
    DEFAULT_HEIGHT_STEP
}

fn default_layer_tiling() -> f64 {
    DEFAULT_TERRAIN_LAYER_TILING
}

fn default_layer_roughness() -> f32 {
    DEFAULT_TERRAIN_LAYER_ROUGHNESS
}

fn is_default_layer_tiling(value: &f64) -> bool {
    *value == DEFAULT_TERRAIN_LAYER_TILING
}

fn is_default_layer_roughness(value: &f32) -> bool {
    *value == DEFAULT_TERRAIN_LAYER_ROUGHNESS
}

fn is_default_layer_variation(value: &TerrainTileVariation) -> bool {
    *value == TerrainTileVariation::Free
}

mod chunk_coords {
    use crate::ChunkCoord;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S>(coords: &[ChunkCoord], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        coords
            .iter()
            .map(|coord| [coord.x, coord.z])
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Vec<ChunkCoord>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<[i32; 2]>::deserialize(deserializer).map(|coords| {
            coords
                .into_iter()
                .map(|[x, z]| ChunkCoord::new(x, z))
                .collect()
        })
    }
}
