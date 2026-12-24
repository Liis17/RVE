use crate::{Error, guard, osm_source::attributes, projection::Crs};
use quick_xml::Reader;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::Event;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use tiff::TiffResult;
use tiff::decoder::ifd::Value;
use tiff::decoder::{ChunkType, Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

/// Largest decoded or compressed strip or tile.
const MAX_BLOCK_BYTES: usize = 512 * 1024 * 1024;
const GDAL_METADATA: Tag = Tag::Unknown(42112);

/// One georeferenced band; only requested blocks are decoded.
pub(crate) struct Raster {
    pub name: String,
    pub epsg: u32,
    pub crs: Crs,
    /// Projected position of the center of sample (0, 0).
    pub origin: [f64; 2],
    /// Signed distance between sample centers.
    pub step: [f64; 2],
    pub size: [u32; 2],
    block: [u32; 2],
    /// Compressed length of every block.
    block_bytes: Vec<u64>,
    nodata: Option<f64>,
    decoder: Decoder<BufReader<File>>,
    /// Decoded blocks, empty when not loaded; missing samples are NaN.
    blocks: Vec<Vec<f32>>,
}

impl Raster {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let name = path
            .file_name()
            .map(|v| v.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{}: not a file", path.display()))?;
        Self::read(path, name.clone()).map_err(|e| format!("{name}: {e}"))
    }
    fn read(path: &Path, name: String) -> Result<Self, Error> {
        let file = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
        let mut limits = Limits::default();
        limits.decoding_buffer_size = MAX_BLOCK_BYTES;
        limits.intermediate_buffer_size = MAX_BLOCK_BYTES;
        let mut decoder = guard(|| Decoder::new(file))?.with_limits(limits);
        let (width, height) = guard(|| decoder.dimensions())?;
        let mut tags = Tags(&mut decoder);

        if tags.number(Tag::SamplesPerPixel, 1)? != 1 {
            return Err("expected one band".into());
        }
        let bits = tags.number(Tag::BitsPerSample, 1)?;
        let format = tags.number(Tag::SampleFormat, 1)?;
        if !matches!((format, bits), (1 | 2, 16 | 32) | (3, 32 | 64))
            || tags.number(Tag::PhotometricInterpretation, 1)? != 1
        {
            return Err("expected 16/32 bit integer or 32/64 bit float heights".into());
        }
        if !matches!(tags.number(Tag::Compression, 1)?, 1 | 5 | 8 | 32946) {
            return Err("unsupported compression; expected none, Deflate or LZW".into());
        }
        let nodata = match tags.text(Tag::GdalNodata)? {
            Some(text) => Some(
                text.parse()
                    .map_err(|_| format!("invalid GDAL_NODATA value {text:?}"))?,
            ),
            None => (format == 2 && bits == 16).then_some(-32768.0),
        };
        if let Some(xml) = tags.text(GDAL_METADATA)? {
            check_metadata(&xml)?;
        }
        let keys = tags.geo_keys()?;
        let (epsg, crs) = coordinate_system(&keys)?;
        let (mut origin, step) = tags.placement()?;
        // Point rasters are placed by sample centers, area rasters by pixel corners.
        match keys.get(&1025).copied().unwrap_or(1) {
            1 => (0..2).for_each(|i| origin[i] += step[i] * 0.5),
            2 => {}
            _ => return Err("unsupported raster type".into()),
        }
        let end = [
            origin[0] + step[0] * f64::from(width),
            origin[1] + step[1] * f64::from(height),
        ];
        let limit = if crs == Crs::Geographic {
            [720.0, 91.0]
        } else {
            [1e8; 2]
        };
        let valid =
            |i: usize| step[i] != 0.0 && origin[i].abs() <= limit[i] && end[i].abs() <= limit[i];
        if !valid(0) || !valid(1) {
            return Err("invalid georeferencing".into());
        }

        let (block_width, mut block_height) = decoder.chunk_dimensions();
        let strips = decoder.get_chunk_type() == ChunkType::Strip;
        if strips {
            block_height = block_height.min(height);
        }
        if u128::from(block_width) * u128::from(block_height) * u128::from(bits / 8)
            > MAX_BLOCK_BYTES as u128
        {
            return Err("strip or tile is larger than 512 MiB".into());
        }
        let counts = if strips {
            Tag::StripByteCounts
        } else {
            Tag::TileByteCounts
        };
        let block_bytes = guard(|| decoder.get_tag_u64_vec(counts))?;
        Ok(Self {
            name,
            epsg,
            crs,
            origin,
            step,
            size: [width, height],
            block: [block_width, block_height],
            blocks: vec![Vec::new(); block_bytes.len()],
            block_bytes,
            nodata,
            decoder,
        })
    }

    /// Fractional sample position of a projected point.
    pub fn index(&self, mut p: [f64; 2]) -> [f64; 2] {
        if let Some(period) = self.crs.period() {
            let middle = self.origin[0] + self.step[0] * f64::from(self.size[0]) * 0.5;
            p[0] += period * ((middle - p[0]) / period).round();
        }
        [
            (p[0] - self.origin[0]) / self.step[0],
            (p[1] - self.origin[1]) / self.step[1],
        ]
    }

    /// Ascending blocks that hold samples of an inclusive index rectangle.
    pub fn blocks_in(&self, lo: [f64; 2], hi: [f64; 2]) -> Vec<usize> {
        let mut span = [0..0, 0..0];
        for i in 0..2 {
            let last = f64::from(self.size[i] - 1);
            if hi[i] < 0.0 || lo[i] > last {
                return Vec::new();
            }
            let block = self.block[i] as usize;
            span[i] = lo[i].max(0.0) as usize / block..hi[i].min(last).ceil() as usize / block + 1;
        }
        let across = self.size[0].div_ceil(self.block[0]) as usize;
        let [columns, rows] = span;
        rows.flat_map(|y| columns.clone().map(move |x| y * across + x))
            .collect()
    }
    /// Memory of one full decoded block.
    pub fn block_memory(&self) -> usize {
        self.block[0] as usize * self.block[1] as usize * size_of::<f32>()
    }
    /// Frees decoded blocks that are not in the ascending list.
    pub fn retain(&mut self, keep: &[usize]) {
        for (i, block) in self.blocks.iter_mut().enumerate() {
            if !block.is_empty() && keep.binary_search(&i).is_err() {
                *block = Vec::new();
            }
        }
    }
    pub fn load(&mut self, block: usize) -> Result<(), Error> {
        if !self.blocks[block].is_empty() {
            return Ok(());
        }
        let decoder = &mut self.decoder;
        self.blocks[block] = if self.block_bytes[block] == 0 {
            // GDAL omits blocks filled with no-data, or with zeros when there is no such value.
            let (w, h) = decoder.chunk_data_dimensions(block as u32);
            let value = if self.nodata.is_some() { f32::NAN } else { 0.0 };
            vec![value; w as usize * h as usize]
        } else {
            let data = guard(|| decoder.read_chunk(block as u32))
                .map_err(|e| format!("{}: block {block}: {e}", self.name))?;
            convert(data, self.nodata).ok_or("unsupported sample format")?
        };
        Ok(())
    }

    /// NaN outside the raster, in unloaded blocks and for missing data.
    fn get(&self, x: i64, y: i64) -> f32 {
        let (w, h) = (i64::from(self.size[0]), i64::from(self.size[1]));
        if x < 0 || y < 0 || x >= w || y >= h {
            return f32::NAN;
        }
        let (bw, bh) = (i64::from(self.block[0]), i64::from(self.block[1]));
        let (bx, by) = (x / bw, y / bh);
        let block = &self.blocks[(by * ((w + bw - 1) / bw) + bx) as usize];
        // Decoded blocks have no padding at the right edge.
        let row = bw.min(w - bx * bw);
        block
            .get((y % bh * row + x % bw) as usize)
            .copied()
            .unwrap_or(f32::NAN)
    }
    /// Bilinear value where the nearest sample has data. `other` supplies missing neighbours by
    /// their projected position; neighbours without any data do not take part.
    fn bilinear(&self, p: [f64; 2], other: impl Fn([f64; 2]) -> Option<f64>) -> Option<f64> {
        let [x, y] = self.index(p);
        if self
            .get((x + 0.5).floor() as i64, (y + 0.5).floor() as i64)
            .is_nan()
        {
            return None;
        }
        let (x0, y0) = (x.floor(), y.floor());
        let (mut sum, mut total) = (0.0, 0.0);
        for (cx, wx) in [(x0, 1.0 - (x - x0)), (x0 + 1.0, x - x0)] {
            for (cy, wy) in [(y0, 1.0 - (y - y0)), (y0 + 1.0, y - y0)] {
                let weight = wx * wy;
                if weight == 0.0 {
                    continue;
                }
                let v = self.get(cx as i64, cy as i64);
                let v = if v.is_nan() {
                    other([
                        self.origin[0] + self.step[0] * cx,
                        self.origin[1] + self.step[1] * cy,
                    ])
                } else {
                    Some(f64::from(v))
                };
                if let Some(v) = v {
                    sum += v * weight;
                    total += weight;
                }
            }
        }
        Some(sum / total)
    }
}

/// Height from the first raster with data at the point; its edges blend into the others.
pub(crate) fn sample(rasters: &[Raster], p: [f64; 2]) -> Option<f64> {
    rasters.iter().enumerate().find_map(|(i, raster)| {
        raster.bilinear(p, |q| {
            rasters
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .find_map(|(_, r)| r.bilinear(q, |_| None))
        })
    })
}

fn convert(data: DecodingResult, nodata: Option<f64>) -> Option<Vec<f32>> {
    fn map<T: Copy>(data: &[T], value: impl Fn(T) -> f32, missing: impl Fn(T) -> bool) -> Vec<f32> {
        data.iter()
            .map(|&v| {
                let height = value(v);
                if missing(v) || !height.is_finite() {
                    f32::NAN
                } else {
                    height
                }
            })
            .collect()
    }
    Some(match data {
        DecodingResult::U16(d) => map(&d, f32::from, |v| nodata == Some(v.into())),
        DecodingResult::I16(d) => map(&d, f32::from, |v| nodata == Some(v.into())),
        DecodingResult::U32(d) => map(&d, |v| v as f32, |v| nodata == Some(v.into())),
        DecodingResult::I32(d) => map(&d, |v| v as f32, |v| nodata == Some(v.into())),
        // The tag is decimal text, so it is compared at the precision of the samples.
        DecodingResult::F32(d) => map(&d, |v| v, |v| nodata.is_some_and(|n| n as f32 == v)),
        DecodingResult::F64(d) => map(&d, |v| v as f32, |v| nodata == Some(v)),
        _ => return None,
    })
}

struct Tags<'a>(&'a mut Decoder<BufReader<File>>);
impl Tags<'_> {
    fn read<T>(
        &mut self,
        tag: Tag,
        convert: impl FnOnce(Value) -> TiffResult<T>,
    ) -> Result<Option<T>, Error> {
        guard(|| self.0.find_tag(tag)?.map(convert).transpose())
    }
    fn number(&mut self, tag: Tag, default: u32) -> Result<u32, Error> {
        Ok(self.read(tag, Value::into_u32)?.unwrap_or(default))
    }
    fn text(&mut self, tag: Tag) -> Result<Option<String>, Error> {
        let text = self.read(tag, Value::into_string)?;
        Ok(text.map(|v| {
            v.trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .into()
        }))
    }
    /// Keys whose value is stored in the directory itself.
    fn geo_keys(&mut self) -> Result<HashMap<u16, u16>, Error> {
        let data = self
            .read(Tag::GeoKeyDirectoryTag, Value::into_u16_vec)?
            .unwrap_or_default();
        let (entries, _) = data.as_chunks::<4>();
        Ok(entries
            .iter()
            .skip(1)
            .filter(|k| k[1] == 0)
            .map(|k| (k[0], k[3]))
            .collect())
    }
    /// Projected position of raster point (0, 0) and the signed pixel size.
    fn placement(&mut self) -> Result<([f64; 2], [f64; 2]), Error> {
        if let Some(m) = self.read(Tag::ModelTransformationTag, Value::into_f64_vec)? {
            if m.len() != 16 || m[1] != 0.0 || m[4] != 0.0 {
                return Err("rotated or invalid ModelTransformation is not supported".into());
            }
            return Ok(([m[3], m[7]], [m[0], m[5]]));
        }
        let scale = self.read(Tag::ModelPixelScaleTag, Value::into_f64_vec)?;
        let tie = self.read(Tag::ModelTiepointTag, Value::into_f64_vec)?;
        let (Some([sx, sy, ..]), Some([i, j, _, x, y, ..])) = (scale.as_deref(), tie.as_deref())
        else {
            return Err("no georeferencing (ModelPixelScale and ModelTiepoint)".into());
        };
        Ok(([x - i * sx, y + j * sy], [*sx, -sy]))
    }
}

fn coordinate_system(keys: &HashMap<u16, u16>) -> Result<(u32, Crs), Error> {
    const HINT: &str = "convert it with: gdalwarp -t_srs EPSG:4326 input.tif output.tif";
    let key = |id| keys.get(&id).copied();
    let code = match key(1024) {
        Some(1) => key(3072),
        Some(2) => key(2048),
        _ => None,
    };
    let Some(code) = code.map(u32::from).filter(|v| !matches!(v, 0 | 32767)) else {
        return Err(format!("no EPSG code of the coordinate system; {HINT}"));
    };
    let crs = Crs::from_epsg(code)
        .ok_or_else(|| format!("unsupported coordinate system EPSG:{code}; {HINT}"))?;
    let (unit, expected) = if crs == Crs::Geographic {
        (key(2054), 9102)
    } else {
        (key(3076), 9001)
    };
    if unit.is_some_and(|v| v != expected) {
        return Err(format!("unsupported units of EPSG:{code}; {HINT}"));
    }
    // Vertical unit, or a vertical system defined in feet.
    if key(4099).is_some_and(|v| v != 9001)
        || key(4096).is_some_and(|v| matches!(v, 5702 | 6358 | 6360 | 8050..=8053 | 8228))
    {
        return Err("heights must be in metres".into());
    }
    Ok((code, crs))
}

/// GDAL keeps the unit of the band and its scaling in XML items with these roles.
fn check_metadata(xml: &str) -> Result<(), Error> {
    let invalid = |e: &dyn std::fmt::Display| format!("invalid GDAL_METADATA: {e}");
    let mut reader = Reader::from_str(xml);
    // Role and text of every open element.
    let mut open: Vec<(String, String)> = Vec::new();
    loop {
        let event = reader.read_event().map_err(|e| invalid(&e))?;
        let closed = matches!(event, Event::Empty(_) | Event::End(_));
        let text = match event {
            Event::Start(e) | Event::Empty(e) => {
                let mut role = String::new();
                // The parser would compare every pair of names.
                let mut names = HashSet::new();
                for attribute in attributes(&e) {
                    let (key, value) = attribute.map_err(|e| invalid(&e))?;
                    if !names.insert(key.to_ascii_lowercase()) {
                        return Err(invalid(&"duplicate attribute"));
                    }
                    if key.eq_ignore_ascii_case(b"role") {
                        role = value.trim().to_ascii_lowercase();
                    }
                }
                open.push((role, String::new()));
                String::new()
            }
            Event::Text(e) => e.decode().map_err(|e| invalid(&e))?.into(),
            Event::CData(e) => e.decode().map_err(|e| invalid(&e))?.into(),
            Event::GeneralRef(e) => match e.resolve_char_ref().map_err(|e| invalid(&e))? {
                Some(c) => c.into(),
                None => {
                    let name = e.decode().map_err(|e| invalid(&e))?;
                    resolve_xml_entity(&name)
                        .ok_or_else(|| invalid(&format!("unknown entity {name:?}")))?
                        .into()
                }
            },
            Event::Eof if open.is_empty() => return Ok(()),
            Event::Eof => return Err(invalid(&"unclosed element")),
            _ => String::new(),
        };
        if let Some((_, value)) = open.last_mut() {
            value.push_str(&text);
        }
        if closed && let Some((role, value)) = open.pop() {
            check_item(&role, value.trim())?;
        }
    }
}
fn check_item(role: &str, value: &str) -> Result<(), Error> {
    let neutral = match role {
        "unittype" => {
            let metres = ["", "m", "metre", "metres", "meter", "meters"];
            if !metres.contains(&value.to_ascii_lowercase().as_str()) {
                return Err(format!("heights must be in metres, found {value:?}"));
            }
            return Ok(());
        }
        "scale" => 1.0,
        "offset" => 0.0,
        _ => return Ok(()),
    };
    if value.parse() != Ok(neutral) {
        return Err(format!("band {role} is not supported"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_metadata;

    #[test]
    fn metadata_items_are_found_in_any_valid_spelling() {
        let feet = [
            "<Item role=\"unittype\">ft</Item>",
            "<Item role='unittype'>ft</Item>",
            "<Item\n\trole = \"unittype\"  >\n ft </Item>",
            "<Item role='unittype' sample='0' name='UNITTYPE'>ft</Item>",
            "<Item name='UNITTYPE' sample='0' role='UnitType'>ft</Item>",
            "<Item role='&#117;nittype'>ft</Item>",
            "<Item role='unittype'>f&#116;</Item>",
            "<Item role='unittype'>f<!-- -->t</Item>",
            "<Item role='unittype'><![CDATA[ft]]></Item>",
            // Every band and every item counts.
            "<Item role='unittype' sample='0'>m</Item><Item role='unittype' sample='1'>ft</Item>",
            "<Item name='a'>role=\"unittype\">m</Item><Item role='unittype'>ft</Item>",
        ];
        for items in feet {
            let e = check_metadata(&format!("<GDALMetadata>{items}</GDALMetadata>")).unwrap_err();
            assert_eq!(e, "heights must be in metres, found \"ft\"", "{items}");
        }
        let e = check_metadata("<Item role='unittype'>&lt;ft&gt;</Item>").unwrap_err();
        assert!(e.contains("\"<ft>\""), "{e}");
        for (items, role) in [
            ("<Item sample='0' role='scale'>0.1</Item>", "scale"),
            ("<Item role='offset' sample='0'>-5</Item>", "offset"),
            (
                "<Item role='scale'>1</Item><Item role='scale'>2</Item>",
                "scale",
            ),
            ("<Item role='scale'>one</Item>", "scale"),
            ("<Item role='offset'/>", "offset"),
        ] {
            let e = check_metadata(items).unwrap_err();
            assert_eq!(e, format!("band {role} is not supported"), "{items}");
        }
        for items in [
            "",
            "<GDALMetadata/>",
            "<?xml version='1.0'?><GDALMetadata><Item name='AREA'>&amp; ft</Item></GDALMetadata>",
            "<Item role='unittype'> Metre </Item><Item role='unittype'/>",
            "<Item role='scale'>1.0</Item><Item role='offset'> 0e0 </Item>",
            "<!-- <Item role=\"unittype\">ft</Item> -->",
        ] {
            check_metadata(items).unwrap();
        }
    }

    #[test]
    fn malformed_metadata_is_an_error() {
        for xml in [
            "<Item role='unittype'>m",
            "<Item role='unittype",
            "<Item role=unittype>m</Item>",
            "<Item role>m</Item>",
            "<Item role='unittype' role='ignored'>ft</Item>",
            "<Item role='scale' name='SCALE' role='ignored'>0.1</Item>",
            "<Item role='&none;'>m</Item>",
            "<Item role='unittype'>&none;</Item>",
            "<Item role='unittype'>&#xFFFFFFFF;</Item>",
            "<Item role='unittype'>m & m</Item>",
            "<Item role='unittype'>m</Other>",
            "</Item>",
            "<!-- ",
            "<![CDATA[",
        ] {
            let e = check_metadata(xml).unwrap_err();
            assert!(e.starts_with("invalid GDAL_METADATA: "), "{xml}: {e}");
        }
    }
}
