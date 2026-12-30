use crate::{Error, GeoClass};
use engine_files::VirtualPath;
use engine_terrain::TerrainDesc;
use serde::{Deserialize, Serialize};
pub(crate) fn range(field: &str, v: f64, lo: f64, hi: f64) -> Result<(), Error> {
    if !v.is_finite() || v < lo || v > hi {
        Err(format!("{field}: expected finite value in {lo}..={hi}"))
    } else {
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NoiseSettings {
    pub base_height: f64,
    pub amplitude: f64,
    pub feature_size: f64,
    pub octaves: u8,
    pub roughness: f64,
    pub ridges: f64,
    pub plateaus: f64,
    pub warp: f64,
}
impl Default for NoiseSettings {
    fn default() -> Self {
        Self {
            base_height: 0.0,
            amplitude: 120.0,
            feature_size: 800.0,
            octaves: 7,
            roughness: 0.5,
            ridges: 0.0,
            plateaus: 0.0,
            warp: 0.2,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ErosionSettings {
    pub enabled: bool,
    pub strength: f64,
    pub duration: f64,
    pub rain: f64,
    pub talus_angle: f64,
    pub thermal: f64,
}
impl Default for ErosionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 0.5,
            duration: 0.5,
            rain: 0.5,
            talus_angle: 38.0,
            thermal: 0.3,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayerRule {
    pub layer: u8,
    pub height: [f64; 2],
    pub slope: [f64; 2],
    pub height_falloff: f64,
    pub slope_falloff: f64,
    pub noise: f64,
    pub strength: f64,
    /// Classes of the geo area where the rule works; empty means everywhere.
    pub areas: Vec<GeoClass>,
    pub exclude_areas: Vec<GeoClass>,
    /// Metres outside the class boundaries over which `areas` fade out and `exclude_areas` end.
    pub area_falloff: f64,
}
impl Default for LayerRule {
    fn default() -> Self {
        Self {
            layer: 0,
            height: [-1000000.0, 1000000.0],
            slope: [0.0, 90.0],
            height_falloff: 0.0,
            slope_falloff: 0.0,
            noise: 0.0,
            strength: 1.0,
            areas: Vec::new(),
            exclude_areas: Vec::new(),
            area_falloff: 0.0,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FoliageRule {
    pub r#type: u8,
    pub density: u8,
    pub height: [f64; 2],
    pub slope: [f64; 2],
    pub coverage: f64,
    pub patch_size: f64,
    /// Classes of the geo area where the rule works; empty means everywhere.
    pub areas: Vec<GeoClass>,
    pub exclude_areas: Vec<GeoClass>,
}
impl Default for FoliageRule {
    fn default() -> Self {
        Self {
            r#type: 0,
            density: 1,
            height: [-1000000.0, 1000000.0],
            slope: [0.0, 90.0],
            coverage: 1.0,
            patch_size: 1.0,
            areas: Vec::new(),
            exclude_areas: Vec::new(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub origin: [i32; 2],
    pub size: [u32; 2],
}
impl Grid {
    pub fn validate(&self) -> Result<(), Error> {
        for axis in 0..2 {
            if self.size[axis] == 0 {
                return Err("grid.size: each side must be positive".into());
            }
            if i64::from(self.origin[axis]) + i64::from(self.size[axis]) - 1 > i64::from(i32::MAX) {
                return Err("grid.origin: coordinate overflow".into());
            }
        }
        // Check in a wider type before using any axis, grid product or field stride as usize.
        let [x, z] = self.size.map(u128::from);
        if (64 * x + 1) * (64 * z + 1) * 16 > isize::MAX as u128 {
            return Err("grid.size: drainage field exceeds addressable storage".into());
        }
        Ok(())
    }

    pub fn chunk_count(self) -> Result<usize, Error> {
        self.validate()?;
        Ok(self.size[0] as usize * self.size[1] as usize)
    }

    pub fn contains(self, coord: engine_terrain::ChunkCoord) -> bool {
        [coord.x, coord.z].into_iter().enumerate().all(|(axis, v)| {
            v >= self.origin[axis] && v.abs_diff(self.origin[axis]) < self.size[axis]
        })
    }

    pub fn coordinates(self) -> Result<impl Iterator<Item = engine_terrain::ChunkCoord>, Error> {
        self.validate()?;
        Ok((0..self.size[1]).flat_map(move |z| {
            (0..self.size[0]).map(move |x| {
                engine_terrain::ChunkCoord::new(
                    self.origin[0].wrapping_add_unsigned(x),
                    self.origin[1].wrapping_add_unsigned(z),
                )
            })
        }))
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RawEndian {
    #[default]
    Little,
    Big,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeightmapSettings {
    #[serde(with = "virtual_path")]
    pub path: VirtualPath,
    pub min_height: f64,
    pub max_height: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub detail: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_size: Option<[u32; 2]>,
    #[serde(default, skip_serializing_if = "is_little")]
    pub raw_endian: RawEndian,
}
/// Heights of the `[geo]` area.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeoBase {
    /// Amplitude of added noise in metres.
    #[serde(skip_serializing_if = "is_zero")]
    pub detail: f64,
}
/// Grading of the terrain under roads of the area, in terrain metres.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoadSettings {
    pub enabled: bool,
    /// Multiplies the width of roads, tracks, paths and railways, also in the masks of rules.
    pub width_scale: f64,
    /// Distance along a road over which its height is averaged.
    pub smoothing: f64,
    /// Steepest side slope in degrees.
    pub slope: f64,
    /// Farthest changed point from the carriageway.
    pub reach: f64,
}
impl Default for RoadSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            width_scale: 1.0,
            smoothing: 40.0,
            slope: 34.0,
            reach: 48.0,
        }
    }
}
/// Placement of a `.rvegeo` area; its center lies at the terrain origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeoSettings {
    #[serde(with = "virtual_path")]
    pub path: VirtualPath,
    /// Terrain metres per real metre.
    #[serde(default = "one")]
    pub scale: f64,
    /// Equals `scale` when absent.
    #[serde(default)]
    pub height_scale: Option<f64>,
    /// Real height placed at Y = 0.
    #[serde(default)]
    pub base_height: f64,
    /// Local real metres X and Z of the area placed at the terrain origin.
    #[serde(default)]
    pub offset: [f64; 2],
    #[serde(default)]
    pub roads: RoadSettings,
}
impl GeoSettings {
    pub fn new(path: VirtualPath) -> Self {
        Self {
            path,
            scale: 1.0,
            height_scale: None,
            base_height: 0.0,
            offset: [0.0; 2],
            roads: RoadSettings::default(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum BaseSettings {
    Noise(NoiseSettings),
    Heightmap(HeightmapSettings),
    Geo(GeoBase),
}
impl Default for BaseSettings {
    fn default() -> Self {
        Self::Noise(NoiseSettings::default())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneratorSettings {
    pub version: u32,
    pub seed: u32,
    pub grid: Option<Grid>,
    pub geo: Option<Box<GeoSettings>>,
    pub base: BaseSettings,
    pub erosion: ErosionSettings,
    pub layers: Vec<LayerRule>,
    pub foliage: Vec<FoliageRule>,
}
impl Default for GeneratorSettings {
    fn default() -> Self {
        Self {
            version: 1,
            seed: 0,
            grid: None,
            geo: None,
            base: BaseSettings::default(),
            erosion: ErosionSettings::default(),
            layers: Vec::new(),
            foliage: Vec::new(),
        }
    }
}
impl GeneratorSettings {
    pub fn from_toml(text: &str) -> Result<Self, Error> {
        let s: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        s.validate()?;
        Ok(s)
    }
    pub fn to_toml(&self) -> Result<String, Error> {
        self.validate()?;
        let mut value = toml::Value::try_from(self).map_err(|e| e.to_string())?;
        let defaults = toml::Value::try_from(Self::default()).map_err(|e| e.to_string())?;
        omit_defaults(&mut value, &defaults);
        for (key, default) in [
            (
                "layers",
                toml::Value::try_from(LayerRule::default()).map_err(|e| e.to_string())?,
            ),
            (
                "foliage",
                toml::Value::try_from(FoliageRule::default()).map_err(|e| e.to_string())?,
            ),
        ] {
            if let Some(array) = value.get_mut(key).and_then(toml::Value::as_array_mut) {
                for item in array {
                    omit_defaults(item, &default);
                }
            }
        }
        if let (Some(geo), Some(item)) = (&self.geo, value.get_mut("geo")) {
            let mut defaults = toml::Value::try_from(GeoSettings::new(geo.path.clone()))
                .map_err(|e| e.to_string())?;
            defaults.as_table_mut().unwrap().remove("path");
            omit_defaults(item, &defaults);
        }
        toml::to_string_pretty(&value).map_err(|e| e.to_string())
    }
    /// The part that affects heights before roads: without rules and roads, and without `geo`
    /// unless it is the base.
    pub fn height_inputs(&self) -> Self {
        let mut geo = self.geo.clone();
        if let Some(geo) = &mut geo {
            geo.roads = RoadSettings::default();
        }
        Self {
            layers: Vec::new(),
            foliage: Vec::new(),
            geo: match self.base {
                BaseSettings::Geo(_) => geo,
                _ => None,
            },
            ..self.clone()
        }
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != 1 {
            return Err("version: only version 1 supported".into());
        }
        if let Some(g) = self.grid {
            g.validate()?;
        }
        match &self.base {
            BaseSettings::Noise(n) => {
                range("base.base_height", n.base_height, -f64::MAX, f64::MAX)?;
                range("base.amplitude", n.amplitude, 0.0, 4000.0)?;
                range("base.feature_size", n.feature_size, 10.0, 20000.0)?;
                range("base.octaves", f64::from(n.octaves), 1.0, 12.0)?;
                for (k, v) in [
                    ("roughness", n.roughness),
                    ("ridges", n.ridges),
                    ("plateaus", n.plateaus),
                    ("warp", n.warp),
                ] {
                    range(&format!("base.{k}"), v, 0.0, 1.0)?;
                }
            }
            BaseSettings::Heightmap(h) => {
                range("base.min_height", h.min_height, -f64::MAX, f64::MAX)?;
                range("base.max_height", h.max_height, -f64::MAX, f64::MAX)?;
                if h.min_height >= h.max_height {
                    return Err("base.max_height: must exceed min_height".into());
                }
                range("base.detail", h.detail, 0.0, 100.0)?;
                let path = h.path.to_string().to_ascii_lowercase();
                if path.ends_with(".raw") || path.ends_with(".r16") {
                    image_size(h.raw_size.ok_or("base.raw_size: required for RAW")?)?;
                } else if !path.ends_with(".png") {
                    return Err("base.path: expected PNG, RAW or R16".into());
                }
            }
            BaseSettings::Geo(b) => {
                range("base.detail", b.detail, 0.0, 100.0)?;
                if self.geo.is_none() {
                    return Err("base.kind: \"geo\" requires the geo section".into());
                }
            }
        }
        if let Some(geo) = &self.geo {
            if !geo.path.as_str().to_ascii_lowercase().ends_with(".rvegeo") {
                return Err("geo.path: expected RVEGEO".into());
            }
            range("geo.scale", geo.scale, 0.01, 10.0)?;
            if let Some(v) = geo.height_scale {
                range("geo.height_scale", v, 0.01, 10.0)?;
            }
            range("geo.base_height", geo.base_height, -1e6, 1e6)?;
            for v in geo.offset {
                range("geo.offset", v, -100_000.0, 100_000.0)?;
            }
            for (k, v, lo, hi) in [
                ("width_scale", geo.roads.width_scale, 0.25, 4.0),
                ("smoothing", geo.roads.smoothing, 0.0, 500.0),
                ("slope", geo.roads.slope, 10.0, 60.0),
                ("reach", geo.roads.reach, 0.0, 128.0),
            ] {
                range(&format!("geo.roads.{k}"), v, lo, hi)?;
            }
        } else if let Some(rule) = self.area_rule() {
            return Err(format!("{rule}.areas: require the geo section"));
        }
        for (k, v, lo, hi) in [
            ("strength", self.erosion.strength, 0.0, 1.0),
            ("duration", self.erosion.duration, 0.0, 1.0),
            ("rain", self.erosion.rain, 0.0, 1.0),
            ("thermal", self.erosion.thermal, 0.0, 1.0),
            ("talus_angle", self.erosion.talus_angle, 5.0, 85.0),
        ] {
            range(&format!("erosion.{k}"), v, lo, hi)?;
        }
        if self.layers.len() > 8 {
            return Err("layers: at most 8 rules".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for (i, r) in self.layers.iter().enumerate() {
            let k = format!("layers[{i}]");
            if r.layer == 255 || !ids.insert(r.layer) {
                return Err(format!("{k}.layer: invalid or duplicate id"));
            }
            bands(&k, r.height, r.slope)?;
            range(
                &format!("{k}.height_falloff"),
                r.height_falloff,
                0.0,
                f64::MAX,
            )?;
            range(&format!("{k}.slope_falloff"), r.slope_falloff, 0.0, 90.0)?;
            range(&format!("{k}.noise"), r.noise, 0.0, 1.0)?;
            range(&format!("{k}.strength"), r.strength, 0.0, 1.0)?;
            range(&format!("{k}.area_falloff"), r.area_falloff, 0.0, 64.0)?;
        }
        if self.foliage.len() > 255 {
            return Err("foliage: at most 255 rules".into());
        }
        for (i, r) in self.foliage.iter().enumerate() {
            let k = format!("foliage[{i}]");
            if r.r#type == 255 {
                return Err(format!("{k}.type: reserved id"));
            }
            if r.density == 0 {
                return Err(format!("{k}.density: expected 1..=255"));
            }
            bands(&k, r.height, r.slope)?;
            range(&format!("{k}.coverage"), r.coverage, 0.0, 1.0)?;
            if !r.patch_size.is_finite() || r.patch_size <= 0.0 {
                return Err(format!("{k}.patch_size: expected positive finite value"));
            }
        }
        Ok(())
    }
    /// First rule that uses classes of the geo area.
    pub(crate) fn area_rule(&self) -> Option<String> {
        let layer = self
            .layers
            .iter()
            .position(|r| !r.areas.is_empty() || !r.exclude_areas.is_empty());
        let foliage = self
            .foliage
            .iter()
            .position(|r| !r.areas.is_empty() || !r.exclude_areas.is_empty());
        layer
            .map(|i| format!("layers[{i}]"))
            .or_else(|| foliage.map(|i| format!("foliage[{i}]")))
    }
    pub fn validate_rules(&self, desc: &TerrainDesc) -> Result<(), Error> {
        for (i, r) in self.layers.iter().enumerate() {
            if !desc.layers.iter().any(|v| v.id == r.layer) {
                return Err(format!("layers[{i}].layer: missing id {}", r.layer));
            }
        }
        for (i, r) in self.foliage.iter().enumerate() {
            if !desc.foliage_types.iter().any(|v| v.id == r.r#type) {
                return Err(format!("foliage[{i}].type: missing id {}", r.r#type));
            }
        }
        Ok(())
    }
}
fn bands(k: &str, h: [f64; 2], s: [f64; 2]) -> Result<(), Error> {
    for v in h {
        range(&format!("{k}.height"), v, -f64::MAX, f64::MAX)?;
    }
    for v in s {
        range(&format!("{k}.slope"), v, 0.0, 90.0)?;
    }
    if h[0] > h[1] {
        return Err(format!("{k}.height: reversed range"));
    }
    if s[0] > s[1] {
        return Err(format!("{k}.slope: reversed range"));
    }
    Ok(())
}
fn omit_defaults(value: &mut toml::Value, defaults: &toml::Value) {
    if let (Some(v), Some(d)) = (value.as_table_mut(), defaults.as_table()) {
        v.retain(|k, x| {
            if let Some(y) = d.get(k) {
                if x == y && k != "kind" {
                    return false;
                }
                omit_defaults(x, y);
            }
            true
        });
    }
}
pub(crate) fn image_size(size: [u32; 2]) -> Result<usize, Error> {
    if size.iter().any(|v| !(2..=16384).contains(v)) {
        return Err("base.raw_size: sides must be 2..=16384".into());
    }
    Ok(size[0] as usize * size[1] as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_roundtrip() {
        let s = GeneratorSettings::default();
        assert_eq!(s.to_toml().unwrap().trim(), "");
        assert_eq!(GeneratorSettings::from_toml("").unwrap(), s);
        let text = "seed = 123\n[grid]\norigin = [-2, 3]\nsize = [4, 5]\n[base]\nkind = \"noise\"\namplitude = 200.0\n";
        let s = GeneratorSettings::from_toml(text).unwrap();
        assert_eq!(
            GeneratorSettings::from_toml(&s.to_toml().unwrap()).unwrap(),
            s
        );
    }
    #[test]
    fn large_grid_roundtrip_uses_coordinate_and_storage_bounds() {
        for size in [
            [65, 1],
            [64, 64],
            [128, 128],
            [1025, 1],
            [1, 65],
            [1072, 1072],
        ] {
            let settings = GeneratorSettings {
                grid: Some(Grid {
                    origin: [-32, -20],
                    size,
                }),
                ..Default::default()
            };
            assert_eq!(
                GeneratorSettings::from_toml(&settings.to_toml().unwrap()).unwrap(),
                settings
            );
        }
    }

    #[test]
    fn invalid_settings() {
        for text in [
            "version=2",
            "unknown=1",
            "[base]\nkind='noise'\namplitude=nan",
            "[base]\nkind='noise'\namplitude=inf",
            "[grid]\norigin=[-2147483648,-2147483648]\nsize=[4294967295,4294967295]",
            "[grid]\norigin=[2147483647,0]\nsize=[2,1]",
            "[grid]\norigin=[0,0]\nsize=[0,1]",
        ] {
            assert!(GeneratorSettings::from_toml(text).is_err(), "{text}");
        }
        for (field, lo, hi) in [
            ("amplitude", 0.0, 4000.0),
            ("feature_size", 10.0, 20000.0),
            ("octaves", 1.0, 12.0),
            ("roughness", 0.0, 1.0),
            ("ridges", 0.0, 1.0),
            ("plateaus", 0.0, 1.0),
            ("warp", 0.0, 1.0),
        ] {
            for v in [lo - 1.0, hi + 1.0] {
                let v = if field == "octaves" {
                    format!("{}", v as i32)
                } else {
                    format!("{v:.1}")
                };
                let text = format!("[base]\nkind='noise'\n{field}={v}");
                let e = GeneratorSettings::from_toml(&text).unwrap_err();
                assert!(e.contains(field), "{e}");
            }
        }
        for (field, lo, hi) in [
            ("strength", 0.0, 1.0),
            ("duration", 0.0, 1.0),
            ("rain", 0.0, 1.0),
            ("thermal", 0.0, 1.0),
            ("talus_angle", 5.0, 85.0),
        ] {
            for v in [lo - 1.0, hi + 1.0, f64::NAN, f64::INFINITY] {
                let mut s = GeneratorSettings::default();
                match field {
                    "strength" => s.erosion.strength = v,
                    "duration" => s.erosion.duration = v,
                    "rain" => s.erosion.rain = v,
                    "thermal" => s.erosion.thermal = v,
                    _ => s.erosion.talus_angle = v,
                }
                assert!(s.validate().unwrap_err().contains(field));
            }
        }
    }
}

#[cfg(test)]
mod rule_tests {
    use super::*;
    #[test]
    fn rules_are_validated_separately_from_manifest() {
        let text = "[[layers]]\nlayer=23\n[[foliage]]\ntype=24";
        let s = GeneratorSettings::from_toml(text).unwrap();
        assert!(
            s.validate_rules(&TerrainDesc::new(Vec::new()))
                .unwrap_err()
                .contains("layers[0].layer")
        );
        assert_eq!(
            GeneratorSettings::from_toml(&s.to_toml().unwrap()).unwrap(),
            s
        );
    }
    #[test]
    fn rule_limits_and_nonfinite_values() {
        for v in [f64::NAN, f64::INFINITY, -1.0] {
            for field in 0..4 {
                let mut s = GeneratorSettings::default();
                let mut r = LayerRule::default();
                match field {
                    0 => r.height_falloff = v,
                    1 => r.slope_falloff = v,
                    2 => r.noise = v,
                    _ => r.strength = v,
                }
                s.layers.push(r);
                assert!(s.validate().is_err());
            }
            let mut s = GeneratorSettings::default();
            let r = FoliageRule {
                coverage: v,
                ..Default::default()
            };
            s.foliage.push(r);
            assert!(s.validate().is_err());
        }
        let mut s = GeneratorSettings {
            layers: vec![LayerRule::default(); 9],
            ..Default::default()
        };
        assert!(s.validate().is_err());
        s.layers.clear();
        s.foliage = vec![FoliageRule::default(); 256];
        assert!(s.validate().is_err());
        s.foliage = vec![FoliageRule::default()];
        s.foliage[0].density = 0;
        assert!(s.validate().is_err());
        s.foliage[0].density = 1;
        s.foliage[0].patch_size = 0.0;
        assert!(s.validate().is_err());
        s.foliage.clear();
        s.layers = vec![LayerRule::default(); 2];
        assert!(s.validate().is_err());
        s.layers.truncate(1);
        s.layers[0].height = [1.0, 0.0];
        assert!(s.validate().is_err());
        s.layers[0].height = [0.0, 1.0];
        s.layers[0].slope = [0.0, 91.0];
        assert!(s.validate().is_err());
    }
}

mod virtual_path {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        path: &VirtualPath,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(path.as_str())
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<VirtualPath, D::Error> {
        let text = String::deserialize(deserializer)?;
        VirtualPath::parse(&text).map_err(serde::de::Error::custom)
    }
}

fn one() -> f64 {
    1.0
}
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}
fn is_little(v: &RawEndian) -> bool {
    *v == RawEndian::Little
}

#[cfg(test)]
mod heightmap_settings_tests {
    use super::*;
    #[test]
    fn settings_heightmap_ranges() {
        for (field, value) in [
            ("detail", "-1.0"),
            ("detail", "101.0"),
            ("detail", "nan"),
            ("min_height", "nan"),
            ("max_height", "inf"),
            ("max_height", "0.0"),
        ] {
            let mut text = String::from(
                "[base]\nkind='heightmap'\npath='Assets/map.png'\nmin_height=0.0\nmax_height=100.0\n",
            );
            if field == "min_height" || field == "max_height" {
                text = text
                    .lines()
                    .filter(|l| !l.starts_with(field))
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n";
            }
            text += &format!("{field}={value}");
            assert!(
                GeneratorSettings::from_toml(&text)
                    .unwrap_err()
                    .contains(field)
            );
        }
        for extra in [
            "",
            "raw_size=[1,2]",
            "raw_size=[16385,2]",
            "raw_size=[2,2]\nraw_endian='invalid'",
        ] {
            let text = format!(
                "[base]\nkind='heightmap'\npath='Assets/map.raw'\nmin_height=0.0\nmax_height=100.0\n{extra}"
            );
            assert!(GeneratorSettings::from_toml(&text).is_err());
        }
        let text =
            "[base]\nkind='heightmap'\npath='Assets/map.png'\nmin_height=0.0\nmax_height=100.0";
        let s = GeneratorSettings::from_toml(text).unwrap();
        let out = s.to_toml().unwrap();
        assert!(!out.contains("detail"));
        assert!(!out.contains("raw_endian"));
        assert_eq!(GeneratorSettings::from_toml(&out).unwrap(), s);
    }
}

#[cfg(test)]
mod field_boundary_tests {
    use super::*;
    #[test]
    fn scalar_and_rule_boundaries() {
        for text in [
            "seed=-1",
            "seed=4294967296",
            "version=-1",
            "[grid]\norigin=[0,0]\nsize=[4294967296,1]",
            "[grid]\norigin=[-2147483649,0]\nsize=[1,1]",
        ] {
            assert!(GeneratorSettings::from_toml(text).is_err(), "{text}");
        }
        for (section, field, values) in [
            ("layers", "layer", vec!["-1", "255", "256"]),
            (
                "layers",
                "height",
                vec!["[nan,1.0]", "[0.0,inf]", "[1.0,0.0]"],
            ),
            (
                "layers",
                "slope",
                vec!["[-1.0,1.0]", "[0.0,91.0]", "[1.0,0.0]"],
            ),
            ("layers", "height_falloff", vec!["-1.0", "nan", "inf"]),
            (
                "layers",
                "slope_falloff",
                vec!["-1.0", "91.0", "nan", "inf"],
            ),
            ("layers", "noise", vec!["-0.1", "1.1", "nan", "inf"]),
            ("layers", "strength", vec!["-0.1", "1.1", "nan", "inf"]),
            ("foliage", "type", vec!["-1", "255", "256"]),
            ("foliage", "density", vec!["0", "256"]),
            (
                "foliage",
                "height",
                vec!["[nan,1.0]", "[0.0,inf]", "[1.0,0.0]"],
            ),
            (
                "foliage",
                "slope",
                vec!["[-1.0,1.0]", "[0.0,91.0]", "[1.0,0.0]"],
            ),
            ("foliage", "coverage", vec!["-0.1", "1.1", "nan", "inf"]),
            ("foliage", "patch_size", vec!["0.0", "-1.0", "nan", "inf"]),
        ] {
            for value in values {
                let text = format!("[[{section}]]\n{field}={value}");
                assert!(
                    GeneratorSettings::from_toml(&text)
                        .unwrap_err()
                        .contains(field),
                    "{text}"
                );
            }
        }
        for text in [
            "[erosion]\nunknown=1",
            "[base]\nkind='noise'\nunknown=1",
            "[[layers]]\nunknown=1",
            "[[foliage]]\nunknown=1",
            "[base]\nkind='noise'\nbase_height=nan",
            "[base]\nkind='noise'\nbase_height=inf",
        ] {
            assert!(GeneratorSettings::from_toml(text).is_err(), "{text}");
        }
    }
}
