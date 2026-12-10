use crate::{ChunkCoord, TerrainError};
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const DEFAULT_CELL_SIZE: f64 = 1.0;
pub const DEFAULT_HEIGHT_STEP: f64 = 1.0 / 64.0;
pub const MAX_TERRAIN_LAYERS: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct TerrainLayer {
    pub id: u8,
    pub name: String,
    pub albedo: String,
    pub normal: Option<String>,
    pub tiling: [f64; 2],
}

impl TerrainLayer {
    pub fn new(id: u8, name: impl Into<String>, albedo: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            albedo: albedo.into(),
            normal: None,
            tiling: [1.0, 1.0],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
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

#[derive(Clone, Debug, PartialEq)]
pub struct TerrainDesc {
    pub version: u16,
    pub cell_size: f64,
    pub height_step: f64,
    pub layers: Vec<TerrainLayer>,
    pub foliage_types: Vec<TerrainFoliageType>,
    pub chunks: Vec<ChunkCoord>,
}

impl TerrainDesc {
    pub fn new(layers: Vec<TerrainLayer>) -> Self {
        Self {
            version: 1,
            cell_size: DEFAULT_CELL_SIZE,
            height_step: DEFAULT_HEIGHT_STEP,
            layers,
            foliage_types: Vec::new(),
            chunks: Vec::new(),
        }
    }

    pub fn from_toml(source: &str) -> Result<Self, TerrainError> {
        let raw: TerrainDescToml = toml::from_str(source)
            .map_err(|error| TerrainError::InvalidManifest(error.to_string()))?;
        if raw.version != 1 {
            return Err(TerrainError::UnsupportedVersion(raw.version));
        }
        let desc = Self {
            version: raw.version,
            cell_size: raw.cell_size,
            height_step: raw.height_step,
            layers: raw.layers,
            foliage_types: raw.foliage_types,
            chunks: raw
                .chunks
                .into_iter()
                .map(|[x, z]| ChunkCoord { x, z })
                .collect(),
        };
        desc.validate()?;
        Ok(desc)
    }

    pub fn to_toml(&self) -> Result<String, TerrainError> {
        self.validate()?;
        let raw = TerrainDescToml {
            version: self.version,
            cell_size: self.cell_size,
            height_step: self.height_step,
            layers: self.layers.clone(),
            foliage_types: self.foliage_types.clone(),
            chunks: self.chunks.iter().map(|coord| [coord.x, coord.z]).collect(),
        };
        toml::to_string(&raw).map_err(|error| TerrainError::InvalidManifest(error.to_string()))
    }

    pub fn validate(&self) -> Result<(), TerrainError> {
        if self.version != 1 {
            return Err(TerrainError::UnsupportedVersion(self.version));
        }
        if !self.cell_size.is_finite() || !(0.25..=4.0).contains(&self.cell_size) {
            return Err(TerrainError::InvalidManifest(
                "cell_size must be finite and between 0.25 and 4 meters".into(),
            ));
        }
        if !self.height_step.is_finite() || self.height_step <= 0.0 {
            return Err(TerrainError::InvalidManifest(
                "height_step must be finite and greater than zero".into(),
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
            if layer
                .tiling
                .iter()
                .any(|value| !value.is_finite() || *value <= 0.0)
            {
                return Err(TerrainError::InvalidManifest(format!(
                    "terrain layer {} tiling must be finite and greater than zero",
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
        let Some(stem) = manifest_path.as_str().strip_suffix(".rveterrain") else {
            return Err(TerrainError::InvalidManifestPath(
                manifest_path.as_str().to_owned(),
            ));
        };
        VirtualPath::parse(&format!(
            "{stem}.chunks/c_{}_{}.rvetchunk",
            coord.x, coord.z
        ))
        .map_err(|error| TerrainError::InvalidManifestPath(error.to_string()))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TerrainDescToml {
    version: u16,
    #[serde(default = "default_cell_size")]
    cell_size: f64,
    #[serde(default = "default_height_step")]
    height_step: f64,
    layers: Vec<TerrainLayer>,
    #[serde(default)]
    foliage_types: Vec<TerrainFoliageType>,
    #[serde(default)]
    chunks: Vec<[i32; 2]>,
}

fn default_cell_size() -> f64 {
    DEFAULT_CELL_SIZE
}

fn default_height_step() -> f64 {
    DEFAULT_HEIGHT_STEP
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct TerrainLayerToml {
    id: u8,
    name: String,
    albedo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    normal: Option<String>,
    tiling: [f64; 2],
}

impl<'de> Deserialize<'de> for TerrainLayer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = TerrainLayerToml::deserialize(deserializer)?;
        Ok(Self {
            id: raw.id,
            name: raw.name,
            albedo: raw.albedo,
            normal: raw.normal,
            tiling: raw.tiling,
        })
    }
}

impl Serialize for TerrainLayer {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        TerrainLayerToml {
            id: self.id,
            name: self.name.clone(),
            albedo: self.albedo.clone(),
            normal: self.normal.clone(),
            tiling: self.tiling,
        }
        .serialize(serializer)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainFoliageTypeToml {
    id: u8,
    name: String,
}

impl<'de> Deserialize<'de> for TerrainFoliageType {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = TerrainFoliageTypeToml::deserialize(deserializer)?;
        Ok(Self {
            id: raw.id,
            name: raw.name,
        })
    }
}

impl Serialize for TerrainFoliageType {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        TerrainFoliageTypeToml {
            id: self.id,
            name: self.name.clone(),
        }
        .serialize(serializer)
    }
}
