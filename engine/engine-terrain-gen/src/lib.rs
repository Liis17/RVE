use engine_files::VirtualPath;
use engine_terrain::TerrainDesc;
use serde::{Deserialize, Serialize};
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub type Error = String;
fn range(field: &str, v: f64, lo: f64, hi: f64) -> Result<(), Error> {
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
            if !(1..=64).contains(&self.size[axis]) {
                return Err("grid.size: expected 1..=64".into());
            }
            if i64::from(self.origin[axis]) + i64::from(self.size[axis]) - 1 > i64::from(i32::MAX) {
                return Err("grid.origin: coordinate overflow".into());
            }
        }
        if self.size[0] * self.size[1] > 1024 {
            return Err("grid.size: area exceeds 1024".into());
        }
        Ok(())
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum BaseSettings {
    Noise(NoiseSettings),
    Heightmap(HeightmapSettings),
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
        toml::to_string_pretty(&value).map_err(|e| e.to_string())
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
mod heightmap;
mod noise;
pub use heightmap::Heightmap;
pub use noise::Noise;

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
    fn invalid_settings() {
        for text in [
            "version=2",
            "unknown=1",
            "[base]\nkind='noise'\namplitude=nan",
            "[base]\nkind='noise'\namplitude=inf",
            "[grid]\norigin=[0,0]\nsize=[64,64]",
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
    #[test]
    fn raw_orientation_and_validation() {
        let grid = Grid {
            origin: [-1, -1],
            size: [1, 1],
        };
        let values = [0u16, 65535, 32768, 16384];
        let le: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let be: Vec<_> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        for h in [
            Heightmap::from_raw(&le, [2, 2], RawEndian::Little).unwrap(),
            Heightmap::from_raw(&be, [2, 2], RawEndian::Big).unwrap(),
        ] {
            assert_eq!(h.sample(grid, -256, -256).unwrap(), 0.0);
            assert_eq!(h.sample(grid, 0, -256).unwrap(), 1.0);
            assert_eq!(h.sample(grid, -256, 0).unwrap(), 32768.0 / 65535.0);
            assert_eq!(h.sample(grid, 0, 0).unwrap(), 16384.0 / 65535.0);
        }
        for size in [[1, 2], [16385, 2], [2, 2]] {
            assert!(Heightmap::from_raw(&[], size, RawEndian::Little).is_err());
        }
        assert!(Heightmap::from_png(b"broken").is_err());
    }
    #[test]
    fn png_depths_and_color() {
        for depth in [png::BitDepth::Eight, png::BitDepth::Sixteen] {
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
                encoder.set_color(png::ColorType::Grayscale);
                encoder.set_depth(depth);
                let mut w = encoder.write_header().unwrap();
                let data = if depth == png::BitDepth::Eight {
                    vec![0, 255, 128, 64]
                } else {
                    vec![0, 0, 255, 255, 128, 128, 64, 64]
                };
                w.write_image_data(&data).unwrap();
            }
            let h = Heightmap::from_png(&bytes).unwrap();
            let grid = Grid {
                origin: [0, 0],
                size: [1, 1],
            };
            assert_eq!(h.sample(grid, 256, 0).unwrap(), 1.0);
            assert_eq!(h.sample(grid, 0, 256).unwrap(), 128.0 / 255.0);
        }
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, 2, 2);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            e.write_header()
                .unwrap()
                .write_image_data(&[0; 12])
                .unwrap();
        }
        assert!(Heightmap::from_png(&bytes).is_err());
    }
    #[test]
    fn noise_shared_vertices_and_seed() {
        let n = Noise::new(NoiseSettings::default(), 42, 1.0).unwrap();
        let other = Noise::new(NoiseSettings::default(), 43, 1.0).unwrap();
        assert_ne!(n.height(-15, 70), other.height(-15, 70));
        let mut hash = 0u64;
        for x in -2i64..=2 {
            for z in -2i64..=2 {
                for edge in 0..=256 {
                    assert_eq!(
                        n.height(x * 256 + 256, z * 256 + edge),
                        n.height((x + 1) * 256, z * 256 + edge)
                    );
                    assert_eq!(
                        n.height(x * 256 + edge, z * 256 + 256),
                        n.height(x * 256 + edge, (z + 1) * 256)
                    );
                }
                hash = hash
                    .wrapping_mul(31)
                    .wrapping_add(n.height(x * 137, z * 191).to_bits());
            }
        }
        assert_eq!(hash, 4619585360911015126);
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
mod image_limits_tests {
    use super::*;
    #[test]
    fn png_header_limits_precede_image_allocation() {
        for side in [1, 16385, u32::MAX] {
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, side, 2);
                encoder.set_color(png::ColorType::Grayscale);
                encoder.set_depth(png::BitDepth::Sixteen);
                let _writer = encoder.write_header().unwrap();
            }
            assert!(Heightmap::from_png(&bytes).is_err());
        }
        for len in [7, 9] {
            assert!(Heightmap::from_raw(&vec![0; len], [2, 2], RawEndian::Little).is_err());
        }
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
            "[grid]\norigin=[0,0]\nsize=[65,1]",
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
