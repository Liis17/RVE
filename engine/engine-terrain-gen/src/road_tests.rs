use crate::geo_tests::{area, desc, line, settings};
use crate::*;
use engine_terrain::Terrain;
use std::sync::{Arc, atomic::AtomicBool};

const STEP: f64 = 1.0 / 64.0;
const RECT: Grid = Grid {
    origin: [-1, -1],
    size: [2, 2],
};
/// Rough hills in `RECT`.
const HILLS: &str = "seed=7\n[grid]\norigin=[-1,-1]\nsize=[2,2]\n[base]\nkind='noise'\namplitude=70.0\n\
    feature_size=260.0\n[erosion]\nenabled=false\n[geo]\npath='a.rvegeo'\n[geo.roads]\n";

fn road(points: &[[f32; 2]], width: f32) -> GeoObject {
    line(GeoClass::Road, points, width)
}
fn plan(text: &str, objects: Vec<GeoObject>) -> Plan {
    prepare(settings(text), desc(), None, Some(Arc::new(area(objects)))).unwrap()
}
fn tile(text: &str, objects: Vec<GeoObject>) -> Tile {
    let cancel = AtomicBool::new(false);
    let plan = plan(text, objects);
    let coarse = plan.coarse(8, |_| {}, &cancel).unwrap();
    plan.tile(&coarse, RECT, 8, |_| {}, &cancel).unwrap()
}
/// Height in metres.
fn at(t: &Tile, x: i64, z: i64) -> f64 {
    let i = (z - t.origin[1]) as usize * t.size[0] + (x - t.origin[0]) as usize;
    t.heights[i] as f64 * STEP
}
/// A closed road around the middle of the grid.
fn circle(radius: f32) -> Vec<[f32; 2]> {
    (0..=120)
        .map(|i| {
            let a = (i % 120) as f32 / 120.0 * std::f32::consts::TAU;
            [radius * a.cos(), radius * a.sin()]
        })
        .collect()
}
fn steep(t: &Tile) -> u32 {
    t.steep.values().sum()
}

#[test]
fn carriageway_is_level_across() {
    assert_eq!(desc().height_step, STEP);
    let raw = tile(HILLS, vec![]);
    let graded = tile(HILLS, vec![road(&[[-400.0, 10.0], [400.0, 10.0]], 8.5)]);
    let mut natural = 0.0_f64;
    for x in -256..=256 {
        for z in 6..14 {
            let step = at(&graded, x, z) - at(&graded, x, z + 1);
            assert!(step.abs() <= STEP * 1.01, "{x},{z}: {step}");
            natural = natural.max((at(&raw, x, z) - at(&raw, x, z + 1)).abs());
        }
    }
    assert!(natural > 0.3, "{natural}");
    // The points (x + k, x - k) are straight across a diagonal road.
    let graded = tile(HILLS, vec![road(&[[-400.0, -400.0], [400.0, 400.0]], 8.0)]);
    for x in -250..=250 {
        for k in -2..2 {
            let step = at(&graded, x + k, x - k) - at(&graded, x + k + 1, x - k - 1);
            assert!(step.abs() <= STEP * 1.01, "{x},{k}: {step}");
        }
    }
    // Points on one radius of a bend.
    let graded = tile(HILLS, vec![road(&circle(26.0), 8.0)]);
    for r in 22..30 {
        for (x, z) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
            let step = at(&graded, x * r, z * r) - at(&graded, x * (r + 1), z * (r + 1));
            assert!(step.abs() <= STEP * 1.01, "{x},{z} {r}: {step}");
        }
    }
}
#[test]
fn side_slopes_keep_their_angle_and_end_at_reach() {
    let raw = tile(HILLS, vec![]);
    let graded = tile(HILLS, vec![road(&[[-400.0, 10.0], [400.0, 10.0]], 8.5)]);
    let mut clamped = 0;
    for x in -256..=256 {
        for z in -256..=256 {
            let d = ((z - 10_i64).abs() - 4) as f64;
            let (h, before) = (at(&graded, x, z), at(&raw, x, z));
            if d >= 48.0 {
                assert_eq!(h, before);
            } else if d > 0.0 && d <= 36.0 && h != before {
                // Farther from the road its height is averaged over a longer part.
                let rise = (h - at(&graded, x, 10)).abs();
                assert!(
                    rise <= d * 36.0_f64.to_radians().tan() + STEP,
                    "{x},{z}: {rise}"
                );
                clamped += 1;
            }
        }
    }
    assert!(clamped > 1000, "{clamped}");
}
#[test]
fn zero_reach_changes_only_the_carriageway() {
    let raw = tile(HILLS, vec![]);
    let graded = tile(
        &format!("{HILLS}reach=0.0"),
        vec![road(&[[-400.0, 10.0], [400.0, 10.0]], 8.5)],
    );
    let mut changed = 0;
    for x in -256..=256 {
        for z in -256..=256 {
            if at(&graded, x, z) != at(&raw, x, z) {
                assert!((6..=14).contains(&z));
                changed += 1;
            }
        }
        for z in 6..14 {
            let step = at(&graded, x, z) - at(&graded, x, z + 1);
            assert!(step.abs() <= STEP * 1.01);
        }
    }
    assert!(changed > 3000, "{changed}");
    assert_eq!(steep(&graded), 0);
}
#[test]
fn big_height_difference_is_counted_and_finite() {
    let cancel = AtomicBool::new(false);
    let objects = || {
        vec![
            road(&circle(150.0), 8.0),
            road(&[[0.0, -300.0], [0.0, 300.0]], 6.0),
        ]
    };
    let text = format!(
        "{}reach=20.0\nslope=10.0",
        HILLS.replace("amplitude=70.0", "amplitude=2000.0")
    );
    let graded = tile(&text, objects());
    assert!(steep(&graded) > 1000, "{}", steep(&graded));
    let highest = graded.heights.iter().map(|h| h.abs()).max().unwrap();
    assert!(highest as f64 * STEP < 4000.0);
    // Counts of reused chunks add up to those of a cold run.
    let p = plan(&text, objects());
    let cold = p
        .generate_with_chunks(Vec::new(), None, 3, |_| {}, &cancel)
        .unwrap();
    assert_eq!(cold.steep, u64::from(steep(&graded)));
    let coarse = p.coarse(8, |_| {}, &cancel).unwrap();
    let rect = Grid {
        origin: [-1, 0],
        size: [2, 1],
    };
    let part = p.tile(&coarse, rect, 1, |_| {}, &cancel).unwrap();
    assert_eq!(part.steep.len(), 2);
    for (coord, count) in &part.steep {
        assert_eq!(graded.steep[coord], *count);
    }
    let ready = p
        .chunks_from_tile(&part, rect, 8, |_| {}, &cancel)
        .unwrap()
        .into_iter()
        .map(|chunk| {
            let count = part.steep[&chunk.coord()];
            (chunk, count)
        })
        .collect();
    let warm = p
        .generate_with_chunks(ready, Some(&coarse), 8, |_| {}, &cancel)
        .unwrap();
    assert_eq!(warm.steep, cold.steep);
    assert_eq!(warm.terrain, cold.terrain);
    let flat = HILLS.replace("amplitude=70.0", "amplitude=2.0");
    assert_eq!(steep(&tile(&flat, objects())), 0);
}
#[test]
fn junctions_and_parallel_roads_have_no_steps() {
    for objects in [
        // A shared node inside one line and at the ends of others.
        vec![
            road(&[[-300.0, -40.0], [0.0, 0.0], [300.0, 60.0]], 9.0),
            road(&[[20.0, -300.0], [0.0, 0.0]], 5.0),
            road(&[[0.0, 0.0], [-60.0, 300.0]], 12.0),
        ],
        // Overlapping, touching and separate carriageways without shared points.
        vec![
            road(&[[-300.0, 0.0], [300.0, 0.0]], 8.0),
            road(&[[-300.0, 6.0], [300.0, 30.0]], 8.0),
            road(&[[-300.0, -14.0], [300.0, -14.0]], 5.0),
        ],
        // A hairpin.
        vec![road(
            &[
                [-300.0, 0.0],
                [90.0, -8.0],
                [97.0, 0.0],
                [90.0, 8.0],
                [-300.0, 40.0],
            ],
            6.0,
        )],
    ] {
        let raw = tile(HILLS, vec![]);
        let t = tile(HILLS, objects);
        for z in -250..250 {
            for x in -250..250 {
                for (nx, nz) in [(x + 1, z), (x, z + 1)] {
                    let step = (at(&t, x, z) - at(&t, nx, nz)).abs();
                    let natural = (at(&raw, x, z) - at(&raw, nx, nz)).abs();
                    // Between roads at different heights the slope is steeper than beside one.
                    assert!(step < natural.max(1.4), "{x},{z}: {step} {natural}");
                }
            }
        }
    }
}
#[test]
fn dead_ends_stay_on_the_ground_of_a_slope() {
    let raw = tile(HILLS, vec![]);
    let mut natural = 0.0_f64;
    for x in (-200..=200).step_by(50) {
        // A short road beside a street without a common point.
        let ends = [[x as f32, -70.0], [x as f32, -30.0]];
        let graded = tile(HILLS, vec![road(&ends, 5.0)]);
        for z in [-70, -30] {
            let gap = at(&graded, x, z) - at(&raw, x, z);
            assert!(gap.abs() < 0.8, "{x},{z}: {gap}");
        }
        natural = natural.max((at(&raw, x, -70) - at(&raw, x, -30)).abs());
    }
    assert!(natural > 5.0, "{natural}");
}
#[test]
fn bridges_and_other_classes_are_not_graded() {
    let raw = tile(HILLS, vec![]);
    let ends = [[-250.0, 0.0], [-100.0, 0.0], [100.0, 0.0], [250.0, 0.0]];
    let gap = |bridge| {
        let mut middle = road(&ends[1..3], 8.0);
        let GeoShape::Line { bridge: b, .. } = &mut middle.shape else {
            unreachable!()
        };
        *b = bridge;
        vec![road(&ends[..2], 8.0), middle, road(&ends[2..], 8.0)]
    };
    let t = tile(HILLS, gap(true));
    // Not even the profile of the approaches depends on the bridge. A tunnel is not in the file.
    let tunnel = vec![road(&ends[..2], 8.0), road(&ends[2..], 8.0)];
    assert_eq!(t.heights, tile(HILLS, tunnel).heights);
    for x in -47..=47 {
        for z in -60..=60 {
            assert_eq!(at(&t, x, z), at(&raw, x, z));
        }
    }
    assert_ne!(at(&t, -150, 0), at(&raw, -150, 0));
    assert_ne!(tile(HILLS, gap(false)).heights, t.heights);
    let others = vec![
        line(GeoClass::Track, &ends, 5.0),
        line(GeoClass::Path, &ends, 5.0),
        line(GeoClass::Railway, &ends, 5.0),
        line(GeoClass::Water, &ends, 5.0),
        GeoObject {
            class: GeoClass::Road,
            shape: GeoShape::Polygon(vec![vec![[0.0, 0.0], [90.0, 0.0], [0.0, 90.0]]]),
        },
    ];
    assert_eq!(tile(HILLS, others).heights, raw.heights);
    let disabled = format!("{HILLS}enabled=false");
    assert_eq!(tile(&disabled, gap(false)).heights, raw.heights);
}

const FULL: &str = "seed=3\n[grid]\norigin=[-9,-1]\nsize=[10,2]\n[geo]\npath='a.rvegeo'\n\
    scale=1.0\n[base]\nkind='noise'\namplitude=60.0\n[erosion]\nduration=0.05\n[[layers]]\nlayer=0\n\
    [[layers]]\nlayer=2\nareas=['road','track']\narea_falloff=2.0\n\
    [[foliage]]\nexclude_areas=['road']\ncoverage=0.6";
/// Crosses chunks, the border of windows at chunk -1 and the borders of the grid.
fn network() -> Vec<GeoObject> {
    vec![
        road(
            &[
                [-5500.0, -300.0],
                [-600.0, 90.0],
                [-500.0, 0.0],
                [900.0, 7.0],
            ],
            7.0,
        ),
        road(&[[-500.0, 0.0], [-512.0, 512.0]], 5.0),
        road(&[[-3000.0, 2.0], [-600.0, 90.0], [-590.0, -480.0]], 9.0),
        line(GeoClass::Track, &[[-900.0, -300.0], [-100.0, 200.0]], 3.0),
        road(&circle(120.0), 6.0),
    ]
}
fn generate(p: &Plan, threads: usize) -> Terrain {
    p.generate(threads, |_| {}, &AtomicBool::new(false))
        .unwrap()
}
#[test]
fn borders_threads_and_object_order_do_not_matter() {
    let cancel = AtomicBool::new(false);
    let p = plan(FULL, network());
    let one = generate(&p, 1);
    assert_eq!(one, generate(&p, 8));
    let coarse = p.coarse(8, |_| {}, &cancel).unwrap();
    for (origin, size, threads) in [
        ([-2, -1], [2, 2], 1),
        ([-1, 0], [1, 1], 8),
        ([-9, -1], [9, 1], 8),
        ([0, -1], [1, 2], 3),
    ] {
        let rect = Grid { origin, size };
        for chunk in p.chunks(&coarse, rect, threads, |_| {}, &cancel).unwrap() {
            assert_eq!(Some(&chunk), one.chunk(chunk.coord()));
        }
    }
    // Order of objects, direction of lines and their division.
    let mut other = network();
    other.reverse();
    for o in &mut other {
        if let GeoShape::Line { points, .. } = &mut o.shape {
            points.reverse();
        }
    }
    let GeoShape::Line { points, .. } = &mut other[4].shape else {
        unreachable!()
    };
    assert_eq!(points.remove(0), [900.0, 7.0]);
    other.push(road(&[[-500.0, 0.0], [900.0, 7.0]], 7.0));
    assert_eq!(one, generate(&plan(FULL, other), 8));
    // Masks have the graded width.
    let wide = plan(&format!("{FULL}\n[geo.roads]\nwidth_scale=3.0"), network());
    let painted = |t: &Terrain| {
        t.chunks()
            .flat_map(|(_, c)| {
                (0..257 * 257).filter(|i| c.layer_weight(i % 257, i / 257, 2) == Some(255))
            })
            .count()
    };
    let ratio = painted(&generate(&wide, 8)) as f64 / painted(&one) as f64;
    assert!((2.5..3.5).contains(&ratio), "{ratio}");
}
#[test]
fn road_changes_regrade_kept_relief() {
    let cancel = AtomicBool::new(false);
    let mut p = plan(FULL, network());
    let coarse = p.coarse(8, |_| {}, &cancel).unwrap();
    let rect = Grid {
        origin: [-2, -1],
        size: [2, 1],
    };
    let relief = p.relief(&coarse, rect, 8, |_| {}, &cancel).unwrap();
    let mut before = p.grade(&coarse, &relief, 8, &cancel).unwrap();
    for change in [
        "enabled=false",
        "width_scale=2.0",
        "smoothing=200.0",
        "slope=12.0",
        "reach=9.0",
    ] {
        let text = format!("{FULL}\n[geo.roads]\n{change}");
        let s = settings(&text);
        assert_eq!(s.height_inputs(), settings(FULL).height_inputs());
        let area = Arc::new(area(network()));
        assert_eq!(p.replace_rules(s, Some(area)).unwrap(), Invalidated::Roads);
        let warm = p.grade(&coarse, &relief, 8, &cancel).unwrap();
        assert_ne!(warm.heights, before.heights, "{change}");
        let cold = plan(&text, network());
        let cold_coarse = cold.coarse(8, |_| {}, &cancel).unwrap();
        assert_eq!(
            p.chunks_from_tile(&warm, rect, 8, |_| {}, &cancel).unwrap(),
            cold.chunks(&cold_coarse, rect, 8, |_| {}, &cancel).unwrap(),
            "{change}"
        );
        before = warm;
    }
}
#[test]
fn too_many_roads_are_an_error_before_they_are_divided() {
    let cancel = AtomicBool::new(false);
    // A thousand lines of two points across 64 chunks.
    let text = HILLS
        .replace("origin=[-1,-1]", "origin=[-32,0]")
        .replace("size=[2,2]", "size=[64,1]")
        .replace("path='a.rvegeo'", "path='a.rvegeo'\nscale=10.0");
    let objects = vec![road(&[[-2000.0, 1.0], [2000.0, 1.0]], 8.0); 1000];
    let p = plan(&format!("{text}smoothing=0.0"), objects.clone());
    let coarse = p.coarse(8, |_| {}, &cancel).unwrap();
    let rect = Grid {
        origin: [0, 0],
        size: [1, 1],
    };
    let relief = p.relief(&coarse, rect, 8, |_| {}, &cancel).unwrap();
    let e = p.grade(&coarse, &relief, 8, &cancel).err().unwrap();
    assert!(
        e.contains("profile segments") && e.contains("smoothing"),
        "{e}"
    );
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let e = p.grade(&coarse, &relief, 8, &cancel).err().unwrap();
    assert!(e.contains("cancelled"), "{e}");
    // The advice of the error helps.
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let p = plan(&format!("{text}smoothing=64.0"), objects[..10].to_vec());
    assert!(p.grade(&coarse, &relief, 8, &cancel).is_ok());
}
#[test]
fn too_many_wide_roads_in_one_place_are_an_error() {
    let text = format!("{HILLS}smoothing=0.0\nwidth_scale=4.0\nreach=128.0");
    let objects = vec![road(&[[-2000.0, 1.0], [2000.0, 1.0]], GEO_MAX_LINE_WIDTH); 6000];
    let desc = engine_terrain::TerrainDesc {
        cell_size: 0.25,
        ..desc()
    };
    let p = prepare(settings(&text), desc, None, Some(Arc::new(area(objects)))).unwrap();
    let cancel = AtomicBool::new(false);
    let coarse = p.coarse(8, |_| {}, &cancel).unwrap();
    let e = p.tile(&coarse, RECT, 8, |_| {}, &cancel).err().unwrap();
    assert!(e.contains("width_scale"), "{e}");
}
