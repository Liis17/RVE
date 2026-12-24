//! Repeated streaming passes over the elements of one `.osm` or `.osm.pbf` file.

use crate::{Error, guard};
use osmpbf::{BlobDecode, BlobReader, RelMemberType};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use std::borrow::Cow;
use std::cell::Cell;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, SeekFrom};
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_BLOB_BYTES: i32 = 32 * 1024 * 1024;
/// OSM itself allows 2000 nodes of a way and 32000 members of a relation.
const MAX_ELEMENT_ITEMS: usize = 1_000_000;
/// Longest single piece of XML markup or text; OSM limits keys and values to 255 characters.
const MAX_XML_EVENT: usize = 64 * 1024;
const MAX_XML_DEPTH: usize = 16;

/// Memory shared by the lists that grow with the file.
pub(crate) struct Budget {
    limit: usize,
    used: Cell<usize>,
}
impl Budget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: Cell::new(0),
        }
    }
    fn take(&self, bytes: usize) -> Result<(), Error> {
        let used = self.used.get().saturating_add(bytes);
        if used > self.limit {
            return Err(format!(
                "OSM data needs more than {} MB of memory; cut the extract closer to the area",
                self.limit / 1_000_000
            ));
        }
        self.used.set(used);
        Ok(())
    }
    /// An empty list with room for `count` items.
    pub fn list<T>(&self, count: usize) -> Result<Vec<T>, Error> {
        self.take(count.saturating_mul(size_of::<T>()))?;
        Ok(Vec::with_capacity(count))
    }
    /// Makes room for more items. The old storage counts until the items have moved.
    pub fn reserve<T>(&self, list: &mut Vec<T>, more: usize) -> Result<(), Error> {
        let needed = list.len().saturating_add(more);
        if needed <= list.capacity() {
            return Ok(());
        }
        let old = list.capacity() * size_of::<T>();
        let capacity = needed.max(list.capacity() / 2 * 3).max(64);
        self.take(capacity.saturating_mul(size_of::<T>()))?;
        list.reserve_exact(capacity - list.len());
        self.used.set(self.used.get().saturating_sub(old));
        Ok(())
    }
    pub fn push<T>(&self, list: &mut Vec<T>, item: T) -> Result<(), Error> {
        self.reserve(list, 1)?;
        list.push(item);
        Ok(())
    }
    pub fn free<T>(&self, list: Vec<T>) {
        let bytes = list.capacity() * size_of::<T>();
        self.used.set(self.used.get().saturating_sub(bytes));
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Node = 1,
    Way = 2,
    Relation = 4,
}

const KEYS: [&str; 13] = [
    "type", "area", "building", "highway", "railway", "landuse", "natural", "leisure", "waterway",
    "width", "lanes", "bridge", "tunnel",
];
/// Values of the keys the import looks at.
#[derive(Default)]
pub(crate) struct Tags([String; KEYS.len()]);
impl Tags {
    /// Empty when the element has no such tag.
    pub fn get(&self, key: &str) -> &str {
        KEYS.iter()
            .position(|k| *k == key)
            .map_or("", |i| &self.0[i])
    }
    fn clear(&mut self) {
        self.0.iter_mut().for_each(String::clear);
    }
    /// Values are plain ASCII words for these keys, so others are ignored.
    fn set(&mut self, key: &[u8], value: &[u8]) {
        if let Some(i) = KEYS.iter().position(|k| k.as_bytes() == key) {
            self.0[i].clear();
            self.0[i].push_str(std::str::from_utf8(value).unwrap_or_default());
        }
    }
}

/// A way of a relation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Member {
    pub inner: bool,
    pub way: i64,
}

/// The current element. Buffers are reused between elements.
#[derive(Default)]
pub(crate) struct Item {
    pub id: i64,
    /// Node latitude and longitude in 1e-7 degrees, the resolution of the OSM database.
    pub position: [i32; 2],
    pub refs: Vec<i64>,
    pub members: Vec<Member>,
    pub tags: Tags,
}
impl Item {
    fn start(&mut self, id: i64) {
        self.id = id;
        self.refs.clear();
        self.members.clear();
        self.tags.clear();
    }
    fn add_ref(&mut self, id: i64) -> Result<(), Error> {
        self.refs.push(id);
        self.check_count(self.refs.len())
    }
    fn add_member(&mut self, way: i64, role: &[u8]) -> Result<(), Error> {
        self.members.push(Member {
            inner: role == b"inner",
            way,
        });
        self.check_count(self.members.len())
    }
    fn check_count(&self, count: usize) -> Result<(), Error> {
        if count > MAX_ELEMENT_ITEMS {
            return Err(format!("element {} has too many parts", self.id));
        }
        Ok(())
    }
}

/// Receives every element of the requested kind.
pub(crate) type Each<'a> = &'a mut dyn FnMut(&Item) -> Result<(), Error>;
/// Receives the read share of a pass and fails when the import is cancelled.
pub(crate) type Tick<'a> = &'a mut dyn FnMut(f32) -> Result<(), Error>;

pub(crate) struct Source {
    path: PathBuf,
    len: u64,
    pbf: bool,
    /// Offsets of data blobs with the kinds of their elements, known after the first pass.
    blobs: Option<Vec<(u64, u8)>>,
}
impl Source {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let name = path.to_string_lossy().to_ascii_lowercase();
        let pbf = name.ends_with(".pbf");
        if !pbf && !name.ends_with(".osm") {
            return Err("expected an .osm or .osm.pbf file".into());
        }
        let len = path.metadata().map_err(|e| e.to_string())?.len();
        if len > MAX_FILE_BYTES {
            return Err("the file is larger than 2 GB; cut the extract closer to the area".into());
        }
        Ok(Self {
            path: path.into(),
            len,
            pbf,
            blobs: None,
        })
    }
    pub fn pass(
        &mut self,
        kind: Kind,
        budget: &Budget,
        tick: Tick,
        each: Each,
    ) -> Result<(), Error> {
        let file = BufReader::with_capacity(
            256 * 1024,
            File::open(&self.path).map_err(|e| e.to_string())?,
        );
        if self.pbf {
            self.pbf_pass(file, kind, budget, tick, each)
        } else {
            self.xml_pass(file, kind, tick, each)
        }
    }

    fn pbf_pass(
        &mut self,
        file: BufReader<File>,
        kind: Kind,
        budget: &Budget,
        tick: Tick,
        each: Each,
    ) -> Result<(), Error> {
        let mut reader = BlobReader::new_seekable(file).map_err(|e| e.to_string())?;
        let mut item = Item::default();
        if let Some(blobs) = &self.blobs {
            for &(offset, kinds) in blobs {
                tick(offset as f32 / self.len as f32)?;
                if kinds & kind as u8 != 0 {
                    let blob = guard(|| reader.blob_from_offset(osmpbf::ByteOffset(offset)))?;
                    read_blob(&blob, kind, &mut item, each)?;
                }
            }
            return Ok(());
        }
        let mut blobs = Vec::new();
        let mut header = false;
        loop {
            // The iterator of the reader takes a cut length of a blob for the end of the file.
            let start = guard(|| reader.seek_raw(SeekFrom::Current(0)))?;
            if start == self.len {
                break;
            }
            tick(start as f32 / self.len as f32)?;
            let (blob_header, offset) =
                guard(|| reader.next_header_skip_blob().transpose())?.ok_or("the file is cut")?;
            let offset = offset.ok_or("the file is cut")?;
            if !(0..=MAX_BLOB_BYTES).contains(&blob_header.get_blob_size()) {
                return Err("a block of the file is larger than 32 MiB".into());
            }
            let end = guard(|| reader.seek_raw(SeekFrom::Current(0)))?;
            if end > self.len {
                return Err("the file is cut".into());
            }
            let blob = guard(|| reader.blob_from_offset(offset))?;
            let kinds = read_blob(&blob, kind, &mut item, each)?;
            match kinds {
                Some(kinds) if header => budget.push(&mut blobs, (offset.0, kinds))?,
                Some(_) => return Err("data before the file header".into()),
                None => header |= blob.get_type() == osmpbf::BlobType::OsmHeader,
            }
        }
        if !header {
            return Err("no OSM file header".into());
        }
        self.blobs = Some(blobs);
        Ok(())
    }

    fn xml_pass(
        &self,
        file: BufReader<File>,
        kind: Kind,
        tick: Tick,
        each: Each,
    ) -> Result<(), Error> {
        let mut reader = Reader::from_reader(Limited {
            inner: file,
            left: MAX_XML_EVENT,
        });
        let (mut buffer, mut item) = (Vec::new(), Item::default());
        let mut depth = 0;
        let mut root = false;
        // The current element is of the requested kind.
        let mut wanted = false;
        for count in 0_u64.. {
            if count.is_multiple_of(4096) {
                tick(reader.buffer_position() as f32 / self.len.max(1) as f32)?;
            }
            buffer.clear();
            reader.get_mut().left = MAX_XML_EVENT;
            let event = reader.read_event_into(&mut buffer).map_err(|e| {
                let position = reader.error_position();
                format!("invalid XML at byte {position}: {e}")
            })?;
            let (element, closed) = match &event {
                Event::Start(e) => (Some(e), false),
                Event::Empty(e) => (Some(e), true),
                Event::End(_) => (None, true),
                Event::Eof => break,
                _ => continue,
            };
            if let Some(e) = element {
                depth += 1;
                match depth {
                    1 if e.name().as_ref() == b"osm" && !root => root = true,
                    1 => return Err("expected one <osm> element".into()),
                    2 => wanted = start_xml(e, kind, &mut item)?,
                    3 if wanted => add_xml(e, &mut item)?,
                    MAX_XML_DEPTH.. => return Err("XML is nested too deeply".into()),
                    _ => {}
                }
            }
            if closed {
                if depth == 2 && wanted {
                    each(&item)?;
                }
                depth -= 1;
            }
        }
        if !root || depth != 0 {
            return Err("the file is cut or is not OSM XML".into());
        }
        Ok(())
    }
}

/// Passes on elements of one kind. Returns the kinds in a data blob, `None` for other blobs.
fn read_blob(
    blob: &osmpbf::Blob,
    kind: Kind,
    item: &mut Item,
    each: Each,
) -> Result<Option<u8>, Error> {
    let block = match guard(|| blob.decode())? {
        BlobDecode::OsmData(block) => block,
        BlobDecode::OsmHeader(header) => {
            for feature in header.required_features() {
                if !matches!(feature.as_str(), "OsmSchema-V0.6" | "DenseNodes") {
                    return Err(format!("unsupported PBF feature {feature:?}"));
                }
            }
            return Ok(None);
        }
        BlobDecode::Unknown(_) => return Ok(None),
    };
    // Delta sums and enums of the library panic on hostile values.
    guard(|| {
        let strings = block.raw_stringtable();
        let text = |i: usize| {
            let text = strings.get(i).map(Vec::as_slice);
            text.ok_or("invalid string index in a PBF block")
        };
        let mut kinds = 0;
        for group in block.groups() {
            if group.nodes().next().is_some() || group.dense_nodes().next().is_some() {
                kinds |= Kind::Node as u8;
            }
            if group.ways().next().is_some() {
                kinds |= Kind::Way as u8;
            }
            if group.relations().next().is_some() {
                kinds |= Kind::Relation as u8;
            }
            match kind {
                Kind::Node => {
                    for n in group.nodes() {
                        item.start(n.id());
                        item.position = position(n.nano_lat(), n.nano_lon())?;
                        each(item)?;
                    }
                    for n in group.dense_nodes() {
                        item.start(n.id());
                        item.position = position(n.nano_lat(), n.nano_lon())?;
                        each(item)?;
                    }
                }
                Kind::Way => {
                    for way in group.ways() {
                        item.start(way.id());
                        for (k, v) in way.raw_tags() {
                            item.tags.set(text(k as usize)?, text(v as usize)?);
                        }
                        for id in way.refs() {
                            item.add_ref(id)?;
                        }
                        each(item)?;
                    }
                }
                Kind::Relation => {
                    for relation in group.relations() {
                        item.start(relation.id());
                        for (k, v) in relation.raw_tags() {
                            item.tags.set(text(k as usize)?, text(v as usize)?);
                        }
                        for m in relation.members() {
                            if m.member_type == RelMemberType::Way {
                                item.add_member(m.member_id, text(m.role_sid as usize)?)?;
                            }
                        }
                        each(item)?;
                    }
                }
            }
        }
        Ok::<_, Error>(Some(kinds))
    })
}

fn start_xml(e: &BytesStart, kind: Kind, item: &mut Item) -> Result<bool, Error> {
    let found = match e.name().as_ref() {
        b"node" => Kind::Node,
        b"way" => Kind::Way,
        b"relation" => Kind::Relation,
        _ => return Ok(false),
    };
    if found != kind {
        return Ok(false);
    }
    let (mut id, mut lat, mut lon) = (None, None, None);
    for attribute in attributes(e) {
        let (key, value) = attribute?;
        match key {
            b"id" => id = value.parse().ok(),
            b"lat" => lat = degrees(&value),
            b"lon" => lon = degrees(&value),
            // Editors keep deleted elements in their files.
            b"visible" if value == "false" => return Ok(false),
            b"action" if value == "delete" => return Ok(false),
            _ => {}
        }
    }
    item.start(id.ok_or("an XML element has no valid id")?);
    if kind == Kind::Node {
        let (Some(lat), Some(lon)) = (lat, lon) else {
            return Err(format!("node {} has no valid position", item.id));
        };
        item.position = position(lat, lon)?;
    }
    Ok(true)
}

fn add_xml(e: &BytesStart, item: &mut Item) -> Result<(), Error> {
    let name = e.name();
    let name = name.as_ref();
    if !matches!(name, b"nd" | b"tag" | b"member") {
        return Ok(());
    }
    let (mut first, mut second, mut way) = (None, None, false);
    for attribute in attributes(e) {
        let (key, value) = attribute?;
        match key {
            b"ref" | b"k" => first = Some(value),
            b"role" | b"v" => second = Some(value),
            b"type" => way = value == "way",
            _ => {}
        }
    }
    let first = first.unwrap_or_default();
    let second = second.unwrap_or_default();
    if name == b"tag" {
        item.tags.set(first.as_bytes(), second.as_bytes());
        return Ok(());
    }
    let id = first
        .parse()
        .map_err(|_| format!("element {} has an invalid reference", item.id))?;
    if name == b"nd" {
        item.add_ref(id)?;
    } else if way {
        item.add_member(id, second.as_bytes())?;
    }
    Ok(())
}

/// Names and unescaped values. Only the five predefined entities are known, so entities of a
/// document type are errors and never expand.
pub(crate) fn attributes<'a>(
    e: &'a BytesStart,
) -> impl Iterator<Item = Result<(&'a [u8], Cow<'a, str>), Error>> {
    let mut attributes = e.attributes();
    // The check for duplicates compares every pair of names.
    attributes.with_checks(false);
    attributes.map(|a| {
        let invalid = |e: &dyn std::fmt::Display| format!("invalid XML attribute: {e}");
        let a = a.map_err(|e| invalid(&e))?;
        let value = a
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|e| invalid(&e))?;
        Ok((a.key.into_inner(), value))
    })
}

fn degrees(text: &str) -> Option<i64> {
    let value: f64 = text.parse().ok()?;
    (value.abs() <= 360.0).then(|| (value * 1e9).round() as i64)
}
/// Converts nanodegrees.
fn position(lat: i64, lon: i64) -> Result<[i32; 2], Error> {
    if lat.unsigned_abs() > 90_000_000_000 || lon.unsigned_abs() > 180_000_000_000 {
        return Err("a node is outside the world".into());
    }
    Ok([lat, lon].map(|v| (v + 50).div_euclid(100) as i32))
}

/// Fails when one XML event takes more than `left` bytes, before the parser stores them.
struct Limited<R> {
    inner: R,
    left: usize,
}
impl<R: BufRead> Read for Limited<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.fill_buf()?.read(buffer)?;
        self.consume(count);
        Ok(count)
    }
}
impl<R: BufRead> BufRead for Limited<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let data = self.inner.fill_buf()?;
        if self.left == 0 && !data.is_empty() {
            return Err(io::Error::other("an XML element is longer than 64 KiB"));
        }
        Ok(&data[..data.len().min(self.left)])
    }
    fn consume(&mut self, count: usize) {
        self.left -= count;
        self.inner.consume(count);
    }
}
