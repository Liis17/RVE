//! Classes, shapes and widths of OSM objects by their tags.

use crate::osm_source::Tags;
use engine_terrain_gen::{
    GEO_MAX_LINE_WIDTH,
    GeoClass::{self, *},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Form {
    Polygon,
    Line { width: f32, bridge: bool },
}

/// Class and shape of a way or a multipolygon, `None` when it is not imported.
///
/// The first match wins: building, road, track, path, railway, areas in the order of
/// `area_class`, waterway lines. Areas need a closed way; an open way gets an area class only
/// when nothing else matches, and then it is broken. Lines stay lines when they are closed
/// (a roundabout) unless `area=yes` is set.
pub(crate) fn classify(tags: &Tags, closed: bool, multipolygon: bool) -> Option<(GeoClass, Form)> {
    // A passage through a building stays on the ground.
    let tunnel = tags.get("tunnel");
    if is_set(tunnel) && tunnel != "building_passage" {
        return None;
    }
    let area = if is_set(tags.get("building")) {
        Some(Building)
    } else {
        area_class(tags)
    };
    let line = transport(tags).or_else(|| waterway(tags));
    let area_first = matches!(line, None | Some((Water, _))) || area == Some(Building);
    if let Some(class) = area
        && (line.is_none() || area_first && (closed || multipolygon))
    {
        return Some((class, Form::Polygon));
    }
    let (class, width) = line?;
    let bridge = is_set(tags.get("bridge"));
    if multipolygon || closed && tags.get("area") == "yes" {
        // Polygons have no bridge flag, and the ground under a bridge must not change.
        return (!bridge).then_some((class, Form::Polygon));
    }
    let width = line_width(tags).unwrap_or(width);
    Some((class, Form::Line { width, bridge }))
}

fn is_set(value: &str) -> bool {
    !matches!(value, "" | "no")
}

fn area_class(tags: &Tags) -> Option<GeoClass> {
    let landuse = tags.get("landuse");
    let natural = tags.get("natural");
    Some(match (landuse, natural) {
        ("forest", _) | (_, "wood") => Forest,
        (_, "scrub" | "heath") => Scrub,
        ("grass" | "meadow", _) | (_, "grassland") => Grass,
        _ if tags.get("leisure") == "park" => Grass,
        ("farmland" | "orchard" | "vineyard", _) => Farmland,
        ("reservoir", _) | (_, "water") => Water,
        _ if tags.get("waterway") == "riverbank" => Water,
        (_, "wetland") => Wetland,
        (_, "sand" | "beach") => Sand,
        (_, "bare_rock" | "scree") => Rock,
        ("residential" | "commercial" | "industrial" | "retail", _) => Urban,
        _ => return None,
    })
}

/// Class and usual width in metres.
fn transport(tags: &Tags) -> Option<(GeoClass, f32)> {
    let road = match tags.get("highway") {
        "motorway" => (Road, 10.5),
        "trunk" => (Road, 10.0),
        "primary" => (Road, 9.0),
        "secondary" => (Road, 8.0),
        "tertiary" => (Road, 7.0),
        "residential" | "unclassified" => (Road, 6.0),
        "living_street" | "motorway_link" | "trunk_link" | "primary_link" | "secondary_link"
        | "tertiary_link" => (Road, 5.0),
        "service" => (Road, 4.0),
        "track" => (Track, 3.0),
        "pedestrian" => (Path, 4.0),
        "cycleway" => (Path, 2.5),
        "footway" | "bridleway" | "steps" => (Path, 2.0),
        "path" => (Path, 1.5),
        _ => match tags.get("railway") {
            "rail" => (Railway, 4.0),
            "light_rail" => (Railway, 3.5),
            "narrow_gauge" | "tram" => (Railway, 3.0),
            _ => return None,
        },
    };
    Some(road)
}

fn waterway(tags: &Tags) -> Option<(GeoClass, f32)> {
    Some(match tags.get("waterway") {
        "river" => (Water, 20.0),
        "canal" => (Water, 10.0),
        "stream" => (Water, 2.0),
        _ => return None,
    })
}

/// Width from the `width` tag or the number of lanes when it is plausible.
fn line_width(tags: &Tags) -> Option<f32> {
    let width = tags.get("width").trim();
    let width = width.strip_suffix('m').unwrap_or(width).trim_end();
    let lanes = tags.get("lanes").trim().parse::<f32>().ok();
    [width.parse().ok(), lanes.map(|v| v * 3.5)]
        .into_iter()
        .flatten()
        .find(|v| (1.0..=GEO_MAX_LINE_WIDTH).contains(v))
}
