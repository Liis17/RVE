use crate::projection::Local;
use crate::tests::{CENTER, Folder};
use crate::*;
use engine_terrain_gen::GeoShape::{Line, Polygon};
use engine_terrain_gen::{GEO_MAX_VERTICES, GeoObject};
use std::fmt::Write;
use std::fs;
use tiff::encoder::compression::{CompressionAlgorithm, Deflate};

type Tag = (&'static str, &'static str);
type Member = (char, i64, &'static str);

/// Elements written independently of the readers.
#[derive(Clone, Default)]
struct World {
    /// Latitude and longitude in 1e-7 degrees.
    nodes: Vec<(i64, [i64; 2])>,
    ways: Vec<(i64, Vec<i64>, Vec<Tag>)>,
    relations: Vec<(i64, Vec<Member>, Vec<Tag>)>,
}
impl World {
    /// Nodes 1, 2, … at local metres of `CENTER`.
    fn new(points: &[[f64; 2]]) -> Self {
        let local = Local::new(CENTER);
        let mut world = Self::default();
        for (i, p) in points.iter().enumerate() {
            let p = local.to_geographic(*p);
            let position = [p.lat, p.lon].map(|v| (v * 1e7).round() as i64);
            world.nodes.push((i as i64 + 1, position));
        }
        world
    }
    fn way(mut self, id: i64, refs: &[i64], tags: &[Tag]) -> Self {
        self.ways.push((id, refs.to_vec(), tags.to_vec()));
        self
    }
    fn relation(mut self, id: i64, members: &[Member], tag: Tag) -> Self {
        let tags = vec![("type", "multipolygon"), tag];
        self.relations.push((id, members.to_vec(), tags));
        self
    }
    fn reversed(mut self) -> Self {
        self.nodes.reverse();
        self.ways.reverse();
        self.relations.reverse();
        self.relations.iter_mut().for_each(|r| r.1.reverse());
        self
    }

    /// `kinds` orders nodes, ways and relations.
    fn xml(&self, kinds: [usize; 3]) -> Vec<u8> {
        let degrees = |v: i64| {
            let sign = if v < 0 { "-" } else { "" };
            let v = v.abs();
            format!("{sign}{}.{:07}", v / 10_000_000, v % 10_000_000)
        };
        let mut parts = [const { String::new() }; 3];
        for (id, [lat, lon]) in &self.nodes {
            let (lat, lon) = (degrees(*lat), degrees(*lon));
            writeln!(parts[0], "<node id='{id}' lat='{lat}' lon=\"{lon}\"/>").unwrap();
        }
        let tags = |out: &mut String, tags: &[Tag]| {
            for (k, v) in tags {
                writeln!(out, "  <tag k=\"{k}\" v=\"{v}\"/>").unwrap();
            }
        };
        for (id, refs, way_tags) in &self.ways {
            writeln!(parts[1], "<way id=\"{id}\" visible=\"true\">").unwrap();
            for node in refs {
                writeln!(parts[1], "  <nd ref=\"{node}\"/>").unwrap();
            }
            tags(&mut parts[1], way_tags);
            parts[1] += "</way>\n";
        }
        for (id, members, relation_tags) in &self.relations {
            writeln!(parts[2], "<relation id=\"{id}\">").unwrap();
            for (kind, id, role) in members {
                let kind = if *kind == 'w' { "way" } else { "node" };
                let out = &mut parts[2];
                writeln!(out, "<member type='{kind}' ref='{id}' role='{role}'/>").unwrap();
            }
            tags(&mut parts[2], relation_tags);
            parts[2] += "</relation>\n";
        }
        let body = kinds.map(|i| parts[i].as_str()).concat();
        let start = "<?xml version='1.0' encoding='UTF-8'?>\n<osm version=\"0.6\">\n<!-- <way> -->";
        format!("{start}\n{body}</osm>").into_bytes()
    }

    /// `simple` writes uncompressed blocks with plain nodes and another resolution.
    fn pbf(&self, kinds: [usize; 3], simple: bool) -> Vec<u8> {
        let mut out = header(&["OsmSchema-V0.6", "DenseNodes"]);
        for kind in kinds {
            out.extend(blob("OSMData", &self.block(&[kind], simple), !simple));
        }
        out
    }
    fn block(&self, kinds: &[usize], simple: bool) -> Vec<u8> {
        let mut strings: Vec<&str> = vec![""];
        let mut string = |text: &'static str| {
            let known = strings.iter().position(|s| *s == text);
            varint(known.unwrap_or_else(|| {
                strings.push(text);
                strings.len() - 1
            }) as u64)
        };
        let mut groups = Vec::new();
        // Both in nanodegrees.
        let (granularity, offset) = if simple {
            (20, [-700, 1300])
        } else {
            (100, [0, 0])
        };
        for kind in kinds {
            let mut group = Vec::new();
            let mut dense = [const { Vec::new() }; 3];
            for (id, p) in self.nodes.iter().filter(|_| *kind == 0) {
                let v = [0, 1].map(|i| (p[i] * 100 - offset[i]) / granularity);
                if simple {
                    let v = v.map(zigzag);
                    let node = [int(1, zigzag(*id)), int(8, v[0]), int(9, v[1])];
                    group.extend(field(1, &node.concat()));
                } else {
                    dense[0].push(*id);
                    dense[1].push(v[0]);
                    dense[2].push(v[1]);
                }
            }
            if !dense[0].is_empty() {
                let [id, lat, lon] = dense.map(|v| deltas(&v));
                let node = [field(1, &id), field(8, &lat), field(9, &lon)];
                group.extend(field(2, &node.concat()));
            }
            let tags = |string: &mut dyn FnMut(&'static str) -> Vec<u8>, tags: &[Tag]| {
                let keys: Vec<u8> = tags.iter().flat_map(|t| string(t.0)).collect();
                let values: Vec<u8> = tags.iter().flat_map(|t| string(t.1)).collect();
                [field(2, &keys), field(3, &values)].concat()
            };
            for (id, refs, way_tags) in self.ways.iter().filter(|_| *kind == 1) {
                let way = [
                    int(1, *id as u64),
                    tags(&mut string, way_tags),
                    field(8, &deltas(refs)),
                ];
                group.extend(field(3, &way.concat()));
            }
            for (id, members, relation_tags) in self.relations.iter().filter(|_| *kind == 2) {
                let tags = tags(&mut string, relation_tags);
                let roles: Vec<u8> = members.iter().flat_map(|m| string(m.2)).collect();
                let types: Vec<u8> = members.iter().map(|m| u8::from(m.0 == 'w')).collect();
                let ids: Vec<i64> = members.iter().map(|m| m.1).collect();
                let relation = [
                    int(1, *id as u64),
                    tags,
                    field(8, &roles),
                    field(9, &deltas(&ids)),
                    field(10, &types),
                ];
                group.extend(field(4, &relation.concat()));
            }
            groups.extend(field(2, &group));
        }
        let strings: Vec<u8> = strings
            .iter()
            .flat_map(|s| field(1, s.as_bytes()))
            .collect();
        [
            field(1, &strings),
            groups,
            int(17, granularity as u64),
            int(19, offset[0] as u64),
            int(20, offset[1] as u64),
        ]
        .concat()
    }
}

fn varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while v > 127 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
    out
}
fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}
fn deltas(values: &[i64]) -> Vec<u8> {
    let mut last = 0;
    let mut out = Vec::new();
    for v in values {
        out.extend(varint(zigzag(v - last)));
        last = *v;
    }
    out
}
fn int(number: u64, v: u64) -> Vec<u8> {
    [varint(number << 3), varint(v)].concat()
}
fn field(number: u64, bytes: &[u8]) -> Vec<u8> {
    let length = varint(bytes.len() as u64);
    [varint(number << 3 | 2), length, bytes.to_vec()].concat()
}
fn sized_blob(kind: &str, blob: &[u8], size: u64) -> Vec<u8> {
    let header = [field(1, kind.as_bytes()), int(3, size)].concat();
    [&(header.len() as u32).to_be_bytes()[..], &header, blob].concat()
}
fn blob(kind: &str, data: &[u8], compress: bool) -> Vec<u8> {
    let mut blob = field(1, data);
    if compress {
        let mut packed = Vec::new();
        Deflate::default().write_to(&mut packed, data).unwrap();
        blob = [int(2, data.len() as u64), field(3, &packed)].concat();
    }
    sized_blob(kind, &blob, blob.len() as u64)
}
fn header(features: &[&str]) -> Vec<u8> {
    let data: Vec<u8> = features
        .iter()
        .flat_map(|f| field(4, f.as_bytes()))
        .collect();
    blob("OSMHeader", &data, true)
}

fn request(osm: PathBuf) -> ImportRequest {
    ImportRequest {
        heights: Vec::new(),
        osm: Some(osm),
        center: CENTER,
        size: 1000.0,
    }
}
fn read(request: &ImportRequest, memory: usize) -> Result<Import, Error> {
    import_with(request, 1, memory, |_| {}, &AtomicBool::new(false))
}
fn import_bytes(name: &str, bytes: &[u8]) -> Result<Import, Error> {
    let folder = Folder::new();
    read(&request(folder.file(name, bytes)), MAX_OSM_MEMORY)
}
fn run(world: &World) -> (Vec<GeoObject>, usize) {
    let result = import_bytes("a.osm.pbf", &world.pbf([0, 1, 2], false)).unwrap();
    (result.area.osm.unwrap(), result.report.skipped)
}
/// Objects of the world without a marker building that keeps an import from being empty.
fn others(mut world: World) -> (Vec<GeoObject>, usize) {
    let first = 1000;
    for (i, p) in World::new(&square(0.0, 0.0, 1.0)).nodes {
        world.nodes.push((first + i, p));
    }
    let refs = [1, 2, 3, 4, 1].map(|i| first + i);
    let (mut objects, skipped) = run(&world.way(-1, &refs, &[("building", "yes")]));
    assert_eq!(objects.remove(0).class, GeoClass::Building);
    (objects, skipped)
}
fn square(x: f64, z: f64, half: f64) -> [[f64; 2]; 4] {
    [
        [x - half, z - half],
        [x + half, z - half],
        [x + half, z + half],
        [x - half, z + half],
    ]
}
fn rings(object: &GeoObject) -> &[Vec<[f32; 2]>] {
    match &object.shape {
        Polygon(rings) => rings,
        Line { .. } => panic!("{object:?}"),
    }
}
fn line(object: &GeoObject) -> (&[[f32; 2]], f32, bool) {
    match &object.shape {
        Line {
            points,
            width,
            bridge,
        } => (points, *width, *bridge),
        Polygon(_) => panic!("{object:?}"),
    }
}
fn near(points: &[[f32; 2]], expected: &[[f64; 2]], tolerance: f64) {
    assert_eq!(points.len(), expected.len(), "{points:?}");
    for (p, e) in points.iter().zip(expected) {
        for axis in 0..2 {
            let d = (f64::from(p[axis]) - e[axis]).abs();
            assert!(d <= tolerance, "{p:?} instead of {e:?}");
        }
    }
}
const FOREST: Tag = ("landuse", "forest");

fn rich_world() -> World {
    let points = [
        &square(0.0, 0.0, 300.0)[..],
        &square(0.0, 0.0, 50.0),
        &square(200.0, 200.0, 20.0),
        &[[-700.0, 10.0], [0.3, 0.7], [800.0, -20.0]],
    ]
    .concat();
    let road = [("highway", "primary"), ("lanes", "4"), ("bridge", "yes")];
    let outline = [('w', 10, "outer"), ('w', 11, ""), ('w', 12, "inner")];
    let mut world = World::new(&points)
        .way(10, &[1, 2, 3], &[])
        .way(11, &[1, 4, 3], &[("source", "survey")])
        .way(12, &[5, 6, 7, 8, 5], &[("natural", "water")])
        .way(13, &[9, 10, 11, 12, 9], &[("building", "house")])
        .way(14, &[13, 14, 15], &road)
        .way(15, &[13, 14], &[("highway", "proposed")])
        .way(16, &[1, 2, 99], &[("natural", "scrub")])
        .relation(20, &[&outline[..], &[('n', 1, "label")]].concat(), FOREST)
        .relation(21, &[('w', 10, "outer"), ('w', 77, "outer")], FOREST);
    // Another relation type is not an area.
    let tags = vec![("type", "route"), FOREST];
    world.relations.push((22, vec![('w', 12, "outer")], tags));
    world
}

#[test]
fn formats_and_orders_give_equal_results() {
    let world = rich_world();
    let folder = Folder::new();
    let load = |name: &str, bytes: Vec<u8>| {
        let result = read(&request(folder.file(name, &bytes)), MAX_OSM_MEMORY).unwrap();
        assert_eq!(result.area.sources, [name]);
        (result.area.osm.unwrap(), result.report)
    };
    let expected = load("a.osm.pbf", world.pbf([0, 1, 2], false));
    let reversed = world.clone().reversed();
    assert_eq!(load("a.osm", world.xml([0, 1, 2])), expected);
    assert_eq!(load("A.OSM", reversed.xml([2, 0, 1])), expected);
    assert_eq!(load("b.pbf", world.pbf([1, 2, 0], true)), expected);
    assert_eq!(load("c.osm.pbf", reversed.pbf([2, 1, 0], false)), expected);
    let block = blob("OSMData", &world.block(&[2, 1, 0], false), true);
    assert_eq!(load("d.pbf", [header(&[]), block].concat()), expected);

    let (objects, report) = expected;
    // The scrub without a node and the relation without a way.
    assert_eq!(report.skipped, 2);
    let mut counts = [0; 14];
    let classes = [
        GeoClass::Water,
        GeoClass::Building,
        GeoClass::Road,
        GeoClass::Forest,
    ];
    for class in classes {
        counts[class as usize] = 1;
    }
    assert_eq!(report.objects, counts);
    let [water, building, road, forest] = &objects[..] else {
        panic!("{objects:?}");
    };
    assert_eq!(rings(forest).len(), 2);
    near(&rings(forest)[0], &square(0.0, 0.0, 300.0), 0.02);
    near(&rings(forest)[1], &square(0.0, 0.0, 50.0), 0.02);
    // Shared nodes give the same bits.
    assert_eq!(rings(water), &rings(forest)[1..]);
    near(&rings(building)[0], &square(200.0, 200.0, 20.0), 0.02);
    let (points, width, bridge) = line(road);
    near(points, &[[-700.0, 10.0], [0.3, 0.7], [800.0, -20.0]], 0.02);
    assert_eq!((width, bridge), (14.0, true));
}

/// The degrees are PROJ 9.8.1 results for offsets of ±10 km, the same as in the height tests.
#[test]
fn local_positions_match_proj() {
    let mut world = World::default();
    let corners = [
        [42.326477334, 43.439941935],
        [42.573522666, 43.439941935],
        [42.573158141, 43.259923634],
        [42.326841859, 43.259923634],
    ];
    for (id, [lon, lat]) in (1..).zip(corners) {
        let position = [lat, lon].map(|v: f64| (v * 1e7).round() as i64);
        world.nodes.push((id, position));
    }
    // No node is inside the area, but the forest covers it.
    let (objects, skipped) = run(&world.way(1, &[1, 2, 3, 4, 1], &[FOREST]));
    assert_eq!((objects.len(), skipped), (1, 0));
    near(&rings(&objects[0])[0], &square(0.0, 0.0, 10_000.0), 0.02);
}

#[test]
fn classes_follow_tags() {
    use GeoClass::*;
    let world = World::new(&square(0.0, 0.0, 100.0));
    let closed = [1, 2, 3, 4, 1];
    let single = [
        ("landuse", "forest", Forest),
        ("natural", "wood", Forest),
        ("natural", "scrub", Scrub),
        ("natural", "heath", Scrub),
        ("landuse", "grass", Grass),
        ("landuse", "meadow", Grass),
        ("natural", "grassland", Grass),
        ("leisure", "park", Grass),
        ("landuse", "farmland", Farmland),
        ("landuse", "orchard", Farmland),
        ("landuse", "vineyard", Farmland),
        ("natural", "water", Water),
        ("landuse", "reservoir", Water),
        ("waterway", "riverbank", Water),
        ("natural", "wetland", Wetland),
        ("natural", "sand", Sand),
        ("natural", "beach", Sand),
        ("natural", "bare_rock", Rock),
        ("natural", "scree", Rock),
        ("landuse", "residential", Urban),
        ("landuse", "commercial", Urban),
        ("landuse", "industrial", Urban),
        ("landuse", "retail", Urban),
        ("building", "garage", Building),
    ];
    for (key, value, class) in single {
        let (objects, skipped) = others(world.clone().way(1, &closed, &[(key, value)]));
        assert_eq!((objects.len(), skipped), (1, 0), "{key}={value}");
        assert_eq!(objects[0].class, class, "{key}={value}");
        assert_eq!(rings(&objects[0]).len(), 1);
        // An open way has no area.
        let open = world.clone().way(1, &closed[..4], &[(key, value)]);
        assert_eq!(others(open), (vec![], 1), "{key}={value}");
    }
    let several: [(&[Tag], GeoClass); 7] = [
        (&[("natural", "water"), FOREST], Forest),
        (&[("landuse", "residential"), ("natural", "sand")], Sand),
        (&[FOREST, ("building", "yes")], Building),
        (&[("building", "no"), FOREST], Forest),
        (&[("building", "yes"), ("highway", "path")], Building),
        (&[("waterway", "river"), ("natural", "water")], Water),
        (&[("highway", "service"), ("area", "yes"), FOREST], Road),
    ];
    for (tags, class) in several {
        let (objects, skipped) = others(world.clone().way(1, &closed, tags));
        assert_eq!((objects.len(), skipped), (1, 0), "{tags:?}");
        assert_eq!(objects[0].class, class, "{tags:?}");
        assert_eq!(rings(&objects[0]).len(), 1);
    }

    let lines = [
        ("highway", "motorway", Road),
        ("highway", "trunk", Road),
        ("highway", "primary", Road),
        ("highway", "secondary", Road),
        ("highway", "tertiary", Road),
        ("highway", "residential", Road),
        ("highway", "unclassified", Road),
        ("highway", "living_street", Road),
        ("highway", "service", Road),
        ("highway", "motorway_link", Road),
        ("highway", "trunk_link", Road),
        ("highway", "primary_link", Road),
        ("highway", "secondary_link", Road),
        ("highway", "tertiary_link", Road),
        ("highway", "track", Track),
        ("highway", "path", Path),
        ("highway", "footway", Path),
        ("highway", "cycleway", Path),
        ("highway", "bridleway", Path),
        ("highway", "steps", Path),
        ("highway", "pedestrian", Path),
        ("railway", "rail", Railway),
        ("railway", "light_rail", Railway),
        ("railway", "narrow_gauge", Railway),
        ("railway", "tram", Railway),
        ("waterway", "river", Water),
        ("waterway", "canal", Water),
        ("waterway", "stream", Water),
    ];
    for (key, value, class) in lines {
        // A roundabout stays a line.
        for refs in [&closed[..3], &closed] {
            let (objects, skipped) = others(world.clone().way(1, refs, &[(key, value)]));
            assert_eq!((objects.len(), skipped), (1, 0), "{key}={value}");
            assert_eq!(objects[0].class, class, "{key}={value}");
            let (points, width, _) = line(&objects[0]);
            assert_eq!(points.len(), refs.len());
            assert!((1.5..=20.0).contains(&width));
        }
        let tags = [(key, value), ("area", "yes")];
        let (objects, _) = others(world.clone().way(1, &closed, &tags));
        assert_eq!(objects[0].class, class);
        assert_eq!(rings(&objects[0]).len(), 1);
    }
    for tag in [
        ("natural", "glacier"),
        ("highway", "construction"),
        ("railway", "abandoned"),
        ("waterway", "dam"),
        ("building", "no"),
        ("name", "forest"),
    ] {
        let other = world.clone().way(1, &closed, &[tag]);
        assert_eq!(others(other), (vec![], 0), "{tag:?}");
    }
}

#[test]
fn line_widths_bridges_and_tunnels() {
    let world = World::new(&[[-10.0, 0.0], [10.0, 0.0], [0.0, 10.0]]);
    let read = |tags: &[Tag]| {
        let tags = [&[("highway", "tertiary")], tags].concat();
        let (objects, skipped) = others(world.clone().way(1, &[1, 2], &tags));
        assert_eq!(skipped, 0);
        objects.first().map(|o| (line(o).1, line(o).2))
    };
    let widths: [(&[Tag], f32); 12] = [
        (&[], 7.0),
        (&[("width", "9.5")], 9.5),
        (&[("width", " 12 m "), ("lanes", "2")], 12.0),
        (&[("width", "1")], 1.0),
        (&[("width", "60")], 60.0),
        (&[("width", "0.9"), ("lanes", "2")], 7.0),
        (&[("width", "61"), ("lanes", "3")], 10.5),
        (&[("width", "12'"), ("lanes", "1")], 3.5),
        (&[("width", "NaN")], 7.0),
        (&[("lanes", "0")], 7.0),
        (&[("lanes", "18")], 7.0),
        (&[("lanes", "2;3")], 7.0),
    ];
    for (tags, width) in widths {
        assert_eq!(read(tags), Some((width, false)), "{tags:?}");
    }
    assert_eq!(read(&[("bridge", "viaduct")]), Some((7.0, true)));
    assert_eq!(read(&[("bridge", "no")]), Some((7.0, false)));
    assert_eq!(read(&[("tunnel", "no")]), Some((7.0, false)));
    assert_eq!(read(&[("tunnel", "yes")]), None);
    assert_eq!(read(&[("tunnel", "culvert")]), None);
    assert_eq!(read(&[("tunnel", "building_passage")]), Some((7.0, false)));
    // A square on a bridge must not change the ground.
    let tags = [
        ("highway", "pedestrian"),
        ("area", "yes"),
        ("bridge", "yes"),
    ];
    assert_eq!(others(world.way(1, &[1, 2, 3, 1], &tags)), (vec![], 0));
}

#[test]
fn multipolygons_are_joined_from_pieces() {
    let points = [
        square(-200.0, 0.0, 100.0),
        square(-200.0, 0.0, 20.0),
        square(200.0, 0.0, 100.0),
        square(0.0, -200.0, 90.0),
    ]
    .concat();
    let outer = [8, 3, 1, 1, 2, 7, 6].map(|id| ('w', id, "outer"));
    let inner = [5, 4].map(|id| ('w', id, "inner"));
    let world = World::new(&points)
        // Directions of the pieces differ.
        .way(1, &[1, 2], &[])
        .way(2, &[3, 2], &[])
        .way(3, &[3, 4, 1], &[FOREST])
        .way(4, &[5, 6, 7], &[])
        .way(5, &[5, 8, 7], &[])
        .way(6, &[9, 10, 11, 12, 9], &[])
        // Another outline touches the closed one at node 9.
        .way(7, &[9, 13, 14], &[])
        .way(8, &[14, 16, 9], &[])
        .relation(1, &[&inner[..], &outer].concat(), ("natural", "scrub"));
    let (objects, skipped) = run(&world);
    assert_eq!((objects.len(), skipped), (1, 0));
    let rings = rings(&objects[0]);
    assert_eq!(rings.len(), 4);
    let expected: [&[usize]; 4] = [
        &[1, 2, 3, 4],
        &[9, 10, 11, 12],
        &[9, 13, 14, 16],
        &[5, 6, 7, 8],
    ];
    for (ring, ids) in rings.iter().zip(expected) {
        let expected: Vec<_> = ids.iter().map(|i| points[i - 1]).collect();
        near(ring, &expected, 0.02);
    }
}

#[test]
fn broken_rings_are_dropped_and_counted() {
    let points = [
        square(-200.0, 0.0, 100.0),
        square(-200.0, 0.0, 20.0),
        square(200.0, 0.0, 100.0),
        square(200.0, 0.0, 20.0),
        square(3000.0, 0.0, 100.0),
    ]
    .concat();
    let world = World::new(&points)
        .way(1, &[1, 2, 3, 4, 1], &[])
        .way(2, &[5, 6, 7, 8, 5], &[])
        .way(3, &[9, 10, 11, 12], &[])
        .way(4, &[13, 14, 15, 16, 13], &[])
        .way(5, &[13, 14, 15, 400, 13], &[])
        .way(6, &[13, 13, 14, 14, 13], &[])
        .way(7, &[17, 18, 19], &[]);
    let forest = |members: &[Member]| {
        let (objects, skipped) = others(world.clone().relation(1, members, FOREST));
        let counts: Vec<_> = objects.iter().map(|o| rings(o).len()).collect();
        (counts, skipped)
    };
    let (good, hole) = (('w', 1, "outer"), ('w', 2, "inner"));
    assert_eq!(forest(&[good, hole]), (vec![2], 0));
    // The hole of a lost outline is lost too, or it would become filled.
    let open = ('w', 3, "outer");
    let holes = [good, hole, open, ('w', 4, "inner")];
    assert_eq!(forest(&holes), (vec![2], 1));
    for id in [3, 5, 6, 70] {
        let lost = ('w', id, "outer");
        assert_eq!(forest(&[good, lost]), (vec![1], 1), "{id}");
        assert_eq!(forest(&[lost]), (vec![], 1), "{id}");
        assert_eq!(forest(&[lost, hole]), (vec![], 1), "{id}");
    }
    assert_eq!(forest(&[good, ('w', 3, "inner")]), (vec![1], 1));
    assert_eq!(forest(&[]), (vec![], 1));
    // Damage far from the area does not matter.
    assert_eq!(forest(&[('w', 7, "outer")]), (vec![], 0));
}

#[test]
fn missing_nodes_split_lines() {
    let points: Vec<_> = (0..6).map(|i| [f64::from(i) * 10.0, 0.0]).collect();
    let world = World::new(&points);
    let lengths = |refs: &[i64]| {
        let track = world.clone().way(1, refs, &[("highway", "track")]);
        let (objects, skipped) = others(track);
        let lengths: Vec<_> = objects.iter().map(|o| line(o).0.len()).collect();
        (lengths, skipped)
    };
    assert_eq!(lengths(&[1, 2, 70, 3, 4, 5, 71, 6]), (vec![2, 3], 1));
    assert_eq!(lengths(&[1, 70, 2]), (vec![], 1));
    assert_eq!(lengths(&[70, 71]), (vec![], 1));
    assert_eq!(lengths(&[1, 1, 2, 2]), (vec![2], 0));
    assert_eq!(lengths(&[1]), (vec![], 1));
}

#[test]
fn objects_are_chosen_by_bounds() {
    let near_road = [[-600.0, 502.0], [600.0, 502.0]];
    let far_road = [[-600.0, 506.0], [600.0, 506.0]];
    let points = [
        &square(560.0, 0.0, 50.0)[..],
        &square(540.0, 0.0, 50.0),
        &near_road,
        &far_road,
    ]
    .concat();
    let road = [("highway", "primary")];
    let world = World::new(&points)
        .way(1, &[1, 2, 3, 4, 1], &[FOREST])
        .way(2, &[5, 6, 7, 8, 5], &[FOREST])
        // Half of the 9 m width reaches the area from 2 m but not from 6 m.
        .way(3, &[9, 10], &road)
        .way(4, &[11, 12], &road);
    let (objects, skipped) = run(&world);
    assert_eq!((objects.len(), skipped), (2, 0));
    near(&rings(&objects[0])[0], &square(540.0, 0.0, 50.0), 0.02);
    near(line(&objects[1]).0, &near_road, 0.02);
}

#[test]
fn antimeridian() {
    let folder = Folder::new();
    // 0.02 degrees on both sides of the meridian; another forest is across the Earth.
    let world = World {
        nodes: vec![
            (1, [-168_100_000, 1_799_800_000]),
            (2, [-168_100_000, -1_799_800_000]),
            (3, [-167_900_000, -1_799_800_000]),
            (4, [-167_900_000, 1_799_800_000]),
            (5, [-168_100_000, -100_000]),
            (6, [-168_100_000, 100_000]),
            (7, [-167_900_000, 0]),
        ],
        ..World::default()
    }
    .way(1, &[1, 2, 3, 4, 1], &[FOREST])
    .way(2, &[5, 6, 7, 5], &[FOREST]);
    let path = folder.file("a.osm", &world.xml([0, 1, 2]));
    for (lon, shift) in [
        (180.0, 0.0),
        (-180.0, 0.0),
        (179.99, 1066.0),
        (-179.99, -1066.0),
    ] {
        let request = ImportRequest {
            center: LatLon { lat: -16.8, lon },
            ..request(path.clone())
        };
        let result = read(&request, MAX_OSM_MEMORY).unwrap();
        assert_eq!(result.report.skipped, 0);
        let objects = result.area.osm.unwrap();
        assert_eq!(objects.len(), 1);
        // 0.02 degrees along the parallel and 0.01 degrees along the meridian.
        let (w, h) = (2132.0, 1106.5);
        let corners = [[-w, h], [w, h], [w, -h], [-w, -h]];
        let expected = corners.map(|p| [p[0] + shift, p[1]]);
        near(&rings(&objects[0])[0], &expected, 3.0);
    }
}

#[test]
fn memory_limit() {
    let folder = Folder::new();
    let world = rich_world();
    for path in [
        folder.file("a.osm", &world.xml([0, 1, 2])),
        folder.file("a.osm.pbf", &world.pbf([0, 1, 2], false)),
    ] {
        let request = request(path);
        let whole = read(&request, MAX_OSM_MEMORY).unwrap();
        // Every smaller limit fails at some list and never changes the result.
        let mut limit = 0;
        loop {
            match read(&request, limit) {
                Ok(result) => {
                    assert_eq!(result, whole);
                    break;
                }
                Err(e) => assert!(e.contains("cut the extract"), "{e}"),
            }
            limit += 64;
        }
        assert!((1024..64 * 1024).contains(&limit), "{limit}");
    }
}

#[test]
fn size_limits() {
    // Many relations repeat the points of one way.
    let mut refs: Vec<i64> = (0..400_000).map(|i| i % 4 + 1).collect();
    refs.push(1);
    let mut world = World::new(&square(0.0, 0.0, 100.0)).way(1, &refs, &[]);
    for id in 0..=(GEO_MAX_VERTICES / 400_000) as i64 {
        world = world.relation(id, &[('w', 1, "outer")], FOREST);
    }
    let e = import_bytes("a.osm.pbf", &world.pbf([0, 1, 2], false)).unwrap_err();
    assert!(e.contains("more than 16000000 points"), "{e}");

    let world = World::default().way(1, &vec![1; 1_000_001], &[]);
    let e = import_bytes("a.pbf", &world.pbf([0, 1, 2], false)).unwrap_err();
    assert!(e.contains("too many parts"), "{e}");

    let folder = Folder::new();
    let huge = folder.0.join("huge.osm.pbf");
    let file = fs::File::create(&huge).unwrap();
    // Only the length is set, no data is written.
    file.set_len(2 * 1024 * 1024 * 1024 + 1).unwrap();
    let e = read(&request(huge), MAX_OSM_MEMORY).unwrap_err();
    assert!(e.contains("larger than 2 GB"), "{e}");
}

#[test]
fn damaged_files_are_errors_without_panics() {
    let world = rich_world();
    let folder = Folder::new();
    let import =
        |name: &str, bytes: &[u8]| read(&request(folder.file(name, bytes)), MAX_OSM_MEMORY);
    let xml = world.xml([0, 1, 2]);
    for len in 0..xml.len() {
        assert!(import("a.osm", &xml[..len]).is_err(), "length {len}");
    }
    for i in 0..xml.len() {
        let mut damaged = xml.clone();
        damaged[i] ^= 0x11;
        let _ = import("a.osm", &damaged);
    }
    for compress in [true, false] {
        let data = blob("OSMData", &world.block(&[0, 1, 2], false), compress);
        let pbf = [header(&["DenseNodes"]), data].concat();
        import("a.pbf", &pbf).unwrap();
        for len in 0..pbf.len() {
            assert!(import("a.pbf", &pbf[..len]).is_err(), "length {len}");
        }
        for i in 0..pbf.len() {
            for bits in [0x01, 0x80, 0xff] {
                let mut damaged = pbf.clone();
                damaged[i] ^= bits;
                let _ = import("a.pbf", &damaged);
            }
        }
    }
}

#[test]
fn hostile_pbf_files_are_errors() {
    let fails = |parts: &[Vec<u8>], text: &str| {
        let e = import_bytes("a.osm.pbf", &parts.concat()).unwrap_err();
        assert!(e.starts_with("a.osm.pbf: ") && e.contains(text), "{e}");
    };
    let start = || header(&["OsmSchema-V0.6"]);
    let data = |block: &[u8]| blob("OSMData", block, true);
    fails(
        &[header(&["HistoricalInformation"])],
        "HistoricalInformation",
    );
    fails(&[data(&field(1, &[]))], "before the file header");
    fails(&[blob("Other", &[], true)], "no OSM file header");
    for size in [32 * 1024 * 1024 + 1, i32::MAX as u64, -1_i64 as u64] {
        fails(&[start(), sized_blob("OSMData", &[0; 64], size)], "32 MiB");
    }
    fails(&[start(), sized_blob("OSMData", &[0; 64], 65)], "cut");
    fails(&[start(), vec![0x7f; 64]], "");
    // Zeros that unpack far beyond the limit of a block.
    fails(&[start(), data(&vec![0; 200_000_000])], "");

    let strings = field(1, &field(1, b"type"));
    let block = |group: Vec<u8>| data(&[strings.clone(), field(2, &group)].concat());
    // A valid path makes later passes read the nodes too.
    let path = World::default().way(1, &[1, 2], &[("highway", "path")]);
    let path = data(&path.block(&[1], false));
    let zero = varint(0);
    let bad_string = [int(1, 1), field(2, &varint(7)), field(3, &zero)].concat();
    // Sums that overflow, an unknown member type and a node outside the world.
    let extremes = varint(zigzag(i64::MAX)).repeat(2);
    let dense = [
        field(1, &extremes),
        field(8, &extremes),
        field(9, &extremes),
    ];
    let way = [int(1, 1), field(8, &extremes)];
    let member = [
        int(1, 1),
        field(8, &zero),
        field(9, &zero),
        field(10, &varint(9)),
    ];
    let far = [int(1, 2), int(8, zigzag(910_000_000)), int(9, 0)];
    for (group, text) in [
        (field(3, &bad_string), "string index"),
        (field(4, &bad_string), "string index"),
        (field(2, &dense.concat()), ""),
        (field(3, &way.concat()), ""),
        (field(4, &member.concat()), ""),
        (field(1, &far.concat()), "outside the world"),
    ] {
        fails(&[start(), path.clone(), block(group)], text);
    }
}

#[test]
fn hostile_xml_files_are_errors() {
    let long = "x".repeat(70_000);
    let deep = "<a>".repeat(100_000);
    let entities = "<!DOCTYPE osm [<!ENTITY a 'forest'><!ENTITY b '&a;&a;&a;'>]>";
    for (text, expected) in [
        ("", "not OSM XML"),
        ("text", "not OSM XML"),
        ("<html></html>", "<osm>"),
        ("<osm></osm><osm></osm>", "<osm>"),
        ("<osm><way id='1'></osm>", "invalid XML"),
        ("<osm></osm></osm>", "invalid XML"),
        (&format!("<osm>{deep}"), "nested"),
        (&format!("<osm><way id='1' user='{long}'/></osm>"), "64 KiB"),
        (&format!("<osm><{long}"), "64 KiB"),
        (&format!("<osm>{long}</osm>"), "64 KiB"),
        (&format!("<osm><!--{long}--></osm>"), "64 KiB"),
        ("<osm><way/></osm>", "no valid id"),
        ("<osm><way id='x'/></osm>", "no valid id"),
        ("<osm><way id='1'><nd/></way></osm>", "reference"),
        ("<osm><way id=1/></osm>", "attribute"),
        ("<osm><way id='1'><nd x=1/></way></osm>", "attribute"),
        (
            &format!("{entities}<osm><way id='1'><tag k='landuse' v='&b;'/></way></osm>"),
            "attribute",
        ),
        ("<osm><way id='1'/></osm>", "no supported objects"),
    ] {
        let e = import_bytes("a.osm", text.as_bytes()).unwrap_err();
        let shown = &text[..text.len().min(60)];
        assert!(
            e.starts_with("a.osm: ") && e.contains(expected),
            "{shown}: {e}"
        );
    }
    for (position, expected) in [
        ("lat='91' lon='0'", "outside the world"),
        ("lat='NaN' lon='0'", "no valid position"),
        ("lat='1'", "no valid position"),
    ] {
        let text = format!("<osm><node id='1' {position}/></osm>");
        let e = import_bytes("a.osm", text.as_bytes()).unwrap_err();
        assert!(e.contains(expected), "{e}");
    }
    // Thousands of attributes in one element are read in linear time.
    let many = " k='a'".repeat(10_000);
    let text = format!("<osm><way id='1'><tag{many}/></way></osm>");
    let e = import_bytes("a.osm", text.as_bytes()).unwrap_err();
    assert!(e.contains("no supported objects"), "{e}");
}

#[test]
fn deleted_xml_elements_are_ignored() {
    let xml = String::from_utf8(rich_world().xml([0, 1, 2])).unwrap();
    let hidden = "<way id=\"13\" visible=\"false\"";
    let deleted = xml
        .replace("<way id=\"13\" visible=\"true\"", hidden)
        .replace("<way id=\"14\"", "<way action=\"delete\" id=\"14\"");
    let result = import_bytes("a.osm", deleted.as_bytes()).unwrap();
    assert_eq!(result.report.objects[GeoClass::Building as usize], 0);
    assert_eq!(result.report.objects[GeoClass::Road as usize], 0);
    assert_eq!(result.report.objects[GeoClass::Water as usize], 1);
}

#[test]
fn heights_and_osm_are_optional_and_cancellable() {
    let folder = Folder::new();
    let world = rich_world();
    let heights = folder.file("h.tif", &crate::tests::flat_raster());
    let xml = folder.file("a.osm", &world.xml([0, 1, 2]));
    let pbf = folder.file("a.osm.pbf", &world.pbf([0, 1, 2], false));
    let none = ImportRequest {
        osm: None,
        ..request(PathBuf::new())
    };
    assert!(read(&none, MAX_OSM_MEMORY).is_err());
    let only_heights = ImportRequest {
        heights: vec![heights.clone()],
        ..none
    };
    for path in [xml, pbf] {
        let osm = request(path);
        let both = ImportRequest {
            heights: vec![heights.clone()],
            ..osm.clone()
        };
        let results = [&only_heights, &osm, &both].map(|r| read(r, MAX_OSM_MEMORY).unwrap());
        let [a, b, c] = &results;
        assert!(a.area.heights.is_some() && a.area.osm.is_none());
        assert!(b.area.heights.is_none() && b.area.osm.is_some());
        assert_eq!(c.area.heights, a.area.heights);
        assert_eq!(c.area.osm, b.area.osm);
        let sources = [&a.area.sources[..], &b.area.sources].concat();
        assert_eq!(c.area.sources, sources);
        assert_eq!(c.report.objects, b.report.objects);
        assert_eq!(a.report.objects, [0; 14]);
        for result in &results {
            let bytes = result.area.encode().unwrap();
            assert_eq!(GeoArea::decode(&bytes).unwrap(), result.area);
        }

        let mut steps = Vec::new();
        import(&both, 1, |p| steps.push(p), &AtomicBool::new(false)).unwrap();
        assert!(steps.is_sorted());
        assert_eq!(steps.last(), Some(&1.0));
        for stop in 0..steps.len() - 1 {
            let cancel = AtomicBool::new(false);
            let mut count = 0;
            let step = |_| {
                if count == stop {
                    cancel.store(true, Ordering::Relaxed);
                }
                count += 1;
            };
            let e = import(&both, 1, step, &cancel).unwrap_err();
            assert!(e.contains("import cancelled"), "{e}");
        }
    }
    // Heights stay useful where OSM has nothing.
    let empty = ImportRequest {
        heights: vec![heights],
        ..request(folder.file("empty.osm", b"<osm/>"))
    };
    let result = read(&empty, MAX_OSM_MEMORY).unwrap();
    assert_eq!(result.area.osm, Some(vec![]));
    for name in ["a.txt", "absent.osm", "absent.pbf"] {
        let e = read(&request(folder.0.join(name)), MAX_OSM_MEMORY).unwrap_err();
        assert!(e.starts_with(name), "{e}");
    }
}
