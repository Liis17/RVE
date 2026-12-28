use crate::areas::{Areas, Window};
use crate::*;
use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainFoliageType, TerrainLayer};
use std::sync::{Arc, atomic::AtomicBool};

const SCALES: [f64; 2] = [1.0, 0.25];

fn object(class: GeoClass, rings: &[&[[f32; 2]]]) -> GeoObject {
    GeoObject {
        class,
        shape: GeoShape::Polygon(rings.iter().map(|r| r.to_vec()).collect()),
    }
}
pub(crate) fn line(class: GeoClass, points: &[[f32; 2]], width: f32) -> GeoObject {
    GeoObject {
        class,
        shape: GeoShape::Line {
            points: points.to_vec(),
            width,
            bridge: false,
        },
    }
}
/// A 6 km area; heights are a plane rising to the east and, slower, to the south.
pub(crate) fn area(osm: Vec<GeoObject>) -> GeoArea {
    GeoArea {
        center: LatLon {
            lat: 43.0,
            lon: 42.0,
        },
        size: 6000.0,
        sources: Vec::new(),
        heights: Some(HeightGrid {
            origin: [-3100.0, -3100.0],
            step: 100.0,
            size: [63, 63],
            heights: (0..63 * 63)
                .map(|i| {
                    let x = (i % 63) as f32 * 100.0 - 3100.0;
                    let z = (i / 63) as f32 * 100.0 - 3100.0;
                    1000.0 + x * 0.25 + z * 0.125
                })
                .collect(),
        }),
        osm: Some(osm),
    }
}
pub(crate) fn settings(text: &str) -> GeneratorSettings {
    GeneratorSettings::from_toml(text).unwrap()
}
pub(crate) fn desc() -> TerrainDesc {
    let mut desc = TerrainDesc::new(vec![
        TerrainLayer::new(0, "ground", "ground.png"),
        TerrainLayer::new(1, "forest", "forest.png"),
        TerrainLayer::new(2, "road", "road.png"),
    ]);
    desc.foliage_types = vec![
        TerrainFoliageType::new(0, "grass"),
        TerrainFoliageType::new(1, "tree"),
    ];
    desc
}
/// Position in real metres of a vertex.
fn real(s: &GeneratorSettings, cell: f64, v: f64, axis: usize) -> f64 {
    let geo = s.geo.as_ref().unwrap();
    v * cell / geo.scale + geo.offset[axis]
}

/// Independent answer: whether a real point is inside, and its distance to the nearest boundary.
fn exact(objects: &[GeoObject], class: GeoClass, p: [f64; 2]) -> (bool, f64) {
    let mut inside = false;
    let mut nearest = f64::INFINITY;
    let distance = |a: [f32; 2], b: [f32; 2]| {
        let a = a.map(f64::from);
        let d = [f64::from(b[0]) - a[0], f64::from(b[1]) - a[1]];
        let t = ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]);
        let t = t.clamp(0.0, 1.0);
        (p[0] - a[0] - d[0] * t).hypot(p[1] - a[1] - d[1] * t)
    };
    for o in objects.iter().filter(|o| o.class == class) {
        let GeoShape::Polygon(rings) = &o.shape else {
            panic!("polygons only")
        };
        let mut odd = false;
        for ring in rings {
            for (i, a) in ring.iter().enumerate() {
                let b = ring[(i + 1) % ring.len()];
                nearest = nearest.min(distance(*a, b));
                let [ax, az, bx, bz] = [a[0], a[1], b[0], b[1]].map(f64::from);
                odd ^=
                    (az > p[1]) != (bz > p[1]) && p[0] < (bx - ax) * (p[1] - az) / (bz - az) + ax;
            }
        }
        inside |= odd;
    }
    (inside, nearest)
}
/// A wavy star with a square hole and an island in the hole.
fn star() -> GeoObject {
    let ring = |count: usize, radius: f32, wave: f32| -> Vec<[f32; 2]> {
        (0..count)
            .map(|i| {
                let a = i as f32 / count as f32 * std::f32::consts::TAU;
                let r = radius + wave * (a * 7.0).sin();
                [r * a.cos() - 31.3, r * a.sin() + 17.7]
            })
            .collect()
    };
    object(
        GeoClass::Forest,
        &[
            &ring(301, 420.0, 90.0),
            &ring(4, 200.0, 0.0),
            &ring(50, 60.0, 9.0),
        ],
    )
}
#[test]
fn polygon_masks_match_an_exact_test_at_all_chunks_and_steps() {
    let objects = vec![
        star(),
        object(
            GeoClass::Forest,
            &[&[[300.0, 300.0], [900.0, 310.0], [620.0, 700.0]]],
        ),
        object(
            GeoClass::Water,
            &[&[
                [-2900.0, -40.0],
                [2900.0, -45.0],
                [2900.0, 60.0],
                [-2900.0, 50.0],
            ]],
        ),
    ];
    let area = area(objects.clone());
    for scale in SCALES {
        for cell in [1.0, 0.5] {
            let s = settings(&format!(
                "[geo]\npath='a.rvegeo'\nscale={scale}\noffset=[12.5,-7.25]\n\
                 [[layers]]\nlayer=1\nareas=['forest']\narea_falloff=20.0\n\
                 [[foliage]]\nexclude_areas=['water']"
            ));
            let chunks: Vec<_> = (-2..2)
                .flat_map(|z| (-2..2).map(move |x| ChunkCoord::new(x, z)))
                .collect();
            let masks = Areas::new(&s, Some(&area), cell, &chunks).unwrap();
            let windows = chunks
                .iter()
                .map(|c| (1, [i64::from(c.x) * 256, i64::from(c.z) * 256]))
                .chain([(16, [-512, -512])]);
            let cancel = AtomicBool::new(false);
            let mut seen = [0; 2];
            for (step, origin) in windows {
                let window = Window { origin, step };
                for (cells, shift) in [(false, 0.0), (true, 0.5)] {
                    let chunk = masks.chunk(window, cells, &cancel).unwrap();
                    let forest = chunk.allowed(&[GeoClass::Forest], &[]).unwrap();
                    let dry = chunk.allowed(&[], &[GeoClass::Water]).unwrap();
                    let faded = chunk
                        .weights(&[GeoClass::Forest], &[], 20.0)
                        .unwrap()
                        .unwrap();
                    for z in (0..257).step_by(3).chain([256]) {
                        for x in (0..257).step_by(3).chain([256]) {
                            let at = |axis: usize, i: usize| {
                                let v = (origin[axis] + i as i64 * step) as f64 + shift;
                                real(&s, cell, v, axis)
                            };
                            let p = [at(0, x), at(1, z)];
                            // Culled objects may be missing far outside the chunks.
                            if p.iter().any(|v| v.abs() > 512.0 * cell / scale) {
                                continue;
                            }
                            let (inside, distance) = exact(&objects, GeoClass::Forest, p);
                            if distance > 0.001 {
                                assert_eq!(forest.get(x, z), inside, "{scale} {step} {p:?}");
                                seen[usize::from(inside)] += 1;
                            }
                            let t = (distance * scale / 20.0).min(1.0);
                            let weight = if inside {
                                1.0
                            } else {
                                1.0 - t * t * (3.0 - 2.0 * t)
                            };
                            let actual = f64::from(faded[z * 257 + x]);
                            assert!((actual - weight).abs() < 1e-3, "{actual} {weight} {p:?}");
                            let (inside, distance) = exact(&objects, GeoClass::Water, p);
                            if distance > 0.001 {
                                assert_eq!(dry.get(x, z), !inside, "{scale} {step} {p:?}");
                            }
                        }
                    }
                }
            }
            assert!(seen.iter().all(|v| *v > 1000), "{seen:?}");
        }
    }
}
#[test]
fn neighbouring_polygons_leave_no_gap_and_share_no_vertex() {
    // The common edge runs exactly through vertices.
    let a = object(
        GeoClass::Forest,
        &[&[[0.0, 0.0], [100.0, 200.0], [0.0, 200.0]]],
    );
    let b = object(
        GeoClass::Water,
        &[&[[100.0, 200.0], [0.0, 0.0], [100.0, 0.0]]],
    );
    let area = area(vec![a, b]);
    let s = settings(
        "[geo]\npath='a.rvegeo'\n[[layers]]\nlayer=1\nareas=['forest']\nexclude_areas=['water']",
    );
    let masks = Areas::new(&s, Some(&area), 1.0, &[ChunkCoord::new(0, 0)]).unwrap();
    let window = Window {
        origin: [0, 0],
        step: 1,
    };
    let cancel = AtomicBool::new(false);
    let chunk = masks.chunk(window, false, &cancel).unwrap();
    let forest = chunk.allowed(&[GeoClass::Forest], &[]).unwrap();
    let water = chunk.allowed(&[GeoClass::Water], &[]).unwrap();
    for z in 0..200 {
        for x in 0..100 {
            assert!(forest.get(x, z) ^ water.get(x, z), "{x},{z}");
        }
    }
    // Millions of points in one chunk take minutes.
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(chunk.weights(&[GeoClass::Forest], &[], 9.0).is_err());
    assert!(masks.chunk(window, false, &cancel).is_err());
}

/// Terrain of flat noise with layer 1 in the tested areas.
fn painted(objects: Vec<GeoObject>, scale: f64, rule: &str) -> Terrain {
    let s = settings(&format!(
        "[grid]\norigin=[-1,-1]\nsize=[2,2]\n[geo]\npath='a.rvegeo'\nscale={scale}\n\
         [base]\nkind='noise'\namplitude=0.0\n[erosion]\nenabled=false\n\
         [[layers]]\nlayer=0\n[[layers]]\nlayer=1\n{rule}\n[[foliage]]\ntype=1\nareas=['road']"
    ));
    prepare(s, desc(), None, Some(Arc::new(area(objects))))
        .unwrap()
        .generate(2, |_| {}, &AtomicBool::new(false))
        .unwrap()
}
fn weight(t: &Terrain, x: i64, z: i64) -> u8 {
    t.layer_weights_at(x, z)
        .unwrap()
        .iter()
        .find(|w| w.layer_id == 1)
        .map_or(0, |w| w.weight)
}
/// Width in vertices of layer 1 across an east-west line through the origin.
fn width(t: &Terrain) -> usize {
    (-200..200).filter(|z| weight(t, 40, *z) == 255).count()
}
#[test]
fn line_widths_bridges_and_draft() {
    let across = [[-900.0, 0.0], [900.0, 0.0]];
    for scale in SCALES {
        for class in [
            GeoClass::Road,
            GeoClass::Track,
            GeoClass::Path,
            GeoClass::Railway,
        ] {
            let name = format!("{class:?}").to_lowercase();
            let t = painted(
                vec![line(class, &across, 12.0)],
                scale,
                &format!("areas=['{name}']"),
            );
            assert_eq!(width(&t), 13, "{class:?} {scale}");
        }
        let river = painted(
            vec![line(GeoClass::Water, &across, 80.0)],
            scale,
            "areas=['water']",
        );
        assert_eq!(width(&river), if scale == 1.0 { 81 } else { 21 });
    }
    // Thinner than a cell: still continuous.
    let stream = line(GeoClass::Water, &[[-900.0, -400.0], [900.0, 377.0]], 2.0);
    let t = painted(vec![stream], 0.25, "areas=['water']");
    for x in -200..200 {
        assert!((-200..200).any(|z| weight(&t, x, z) == 255), "{x}");
    }
    let mut bridge = line(GeoClass::Road, &across, 12.0);
    let GeoShape::Line { bridge: flag, .. } = &mut bridge.shape else {
        unreachable!()
    };
    *flag = true;
    let t = painted(vec![bridge], 1.0, "areas=['road']");
    assert_eq!(width(&t), 0);
    assert!(t.chunks().all(|(_, c)| {
        (0..256 * 256).all(|i| c.foliage_at(i % 256, i / 256).unwrap().density == 0)
    }));
    let t = painted(vec![line(GeoClass::Road, &across, 6.0)], 1.0, "");
    // Cells are tested at their centers.
    let c = t.chunk(ChunkCoord::new(0, 0)).unwrap();
    for z in 0..10 {
        assert_eq!(c.foliage_at(5, z).unwrap().density, u8::from(z < 3), "{z}");
    }
    // A six-metre road stays visible between vertices sixteen metres apart.
    let s = settings(
        "[grid]\norigin=[-2,-2]\nsize=[4,4]\n[geo]\npath='a.rvegeo'\n[erosion]\nenabled=false\n\
         [[layers]]\nlayer=0\n[[layers]]\nlayer=1\nareas=['road']",
    );
    let road = line(GeoClass::Road, &[[-500.0, 7.0], [500.0, 7.0]], 6.0);
    let plan = prepare(s, desc(), None, Some(Arc::new(area(vec![road])))).unwrap();
    let cancel = AtomicBool::new(false);
    let draft = plan.draft(2, |_| {}, &cancel).unwrap();
    let chunks = plan.draft_chunks(&draft, &cancel).unwrap();
    for x in 1..64 {
        let hits = (0..64).filter(|z| chunks[0].layer_weight(x, *z, 1) == Some(255));
        assert_eq!(hits.collect::<Vec<_>>(), [32], "{x}");
    }
}
#[test]
fn falloff_exclusion_and_other_conditions() {
    let square = object(
        GeoClass::Forest,
        &[&[[-50.0, -50.0], [50.0, -50.0], [50.0, 50.0], [-50.0, 50.0]]],
    );
    let road = line(GeoClass::Road, &[[-900.0, 0.0], [900.0, 0.0]], 10.0);
    let objects = vec![square, road];
    let t = painted(objects.clone(), 1.0, "areas=['forest']\narea_falloff=16.0");
    assert_eq!(weight(&t, 0, 30), 255);
    assert_eq!(weight(&t, 50, 30), 255);
    assert!((127..=128).contains(&weight(&t, 58, 30)));
    assert_eq!(weight(&t, 66, 30), 0);
    let t = painted(
        objects.clone(),
        1.0,
        "areas=['forest']\nexclude_areas=['road']",
    );
    assert_eq!(weight(&t, 0, 5), 0);
    assert_eq!(weight(&t, 0, 6), 255);
    assert_eq!(weight(&t, 60, 6), 0);
    let t = painted(
        objects.clone(),
        1.0,
        "exclude_areas=['road']\narea_falloff=16.0",
    );
    assert_eq!(weight(&t, 0, 5), 0);
    assert!((127..=128).contains(&weight(&t, 0, 13)));
    assert_eq!(weight(&t, 0, 21), 255);
    // Height still limits the rule inside the area.
    let t = painted(objects, 1.0, "areas=['forest']\nheight=[5.0,10.0]");
    assert_eq!(weight(&t, 0, 30), 0);
}
#[test]
fn heights_follow_the_plane_under_scales_and_offset() {
    for (scale, height_scale) in [(1.0, None), (0.25, None), (0.25, Some(2.0))] {
        let extra = height_scale.map_or(String::new(), |v| format!("height_scale={v:.1}\n"));
        let s = settings(&format!(
            "[grid]\norigin=[-2,-1]\nsize=[3,2]\n[geo]\npath='a.rvegeo'\nscale={scale}\n{extra}\
             base_height=900.0\noffset=[40.0,-80.0]\n[base]\nkind='geo'\n[erosion]\nenabled=false"
        ));
        let plan = prepare(s.clone(), desc(), None, Some(Arc::new(area(Vec::new())))).unwrap();
        let t = plan.generate(2, |_| {}, &AtomicBool::new(false)).unwrap();
        for (x, z) in [(-512, -256), (-300, 7), (0, 0), (113, -201), (256, 256)] {
            let height =
                100.0 + real(&s, 1.0, x as f64, 0) * 0.25 + real(&s, 1.0, z as f64, 1) * 0.125;
            let expected = height * height_scale.unwrap_or(scale);
            let actual = t.height_q_at(x, z).unwrap() as f64 * t.desc().height_step;
            assert!((actual - expected).abs() < 0.01, "{actual} {expected}");
        }
        // Detail adds noise to every level.
        let mut noisy = s;
        noisy.base = BaseSettings::Geo(GeoBase { detail: 20.0 });
        let plan = prepare(noisy, desc(), None, Some(Arc::new(area(Vec::new())))).unwrap();
        assert_ne!(
            t,
            plan.generate(2, |_| {}, &AtomicBool::new(false)).unwrap()
        );
    }
}
#[test]
fn resampled_heights_have_no_facets() {
    let mut area = area(Vec::new());
    let grid = area.heights.as_mut().unwrap();
    for (i, v) in grid.heights.iter_mut().enumerate() {
        *v = ((i % 63) as f32 * 0.9).sin() * 40.0;
    }
    let slope = |x: f64| (grid.sample(x + 0.5, 0.0) - grid.sample(x - 0.5, 0.0)).abs();
    for i in -1000..1000 {
        let x = f64::from(i);
        // Linear interpolation breaks the slope by up to 0.3 at a sample.
        assert!((slope(x + 1.0) - slope(x)).abs() < 0.02, "{x}");
    }
}

const FULL: &str = "seed=3\n[grid]\norigin=[-2,-1]\nsize=[3,2]\n\
    [geo]\npath='a.rvegeo'\nscale=SCALE\nbase_height=950.0\n[base]\nBASE\n[erosion]\nduration=0.1\n\
    [[layers]]\nlayer=0\n[[layers]]\nlayer=1\nareas=['forest']\narea_falloff=9.0\nnoise=0.2\n\
    [[layers]]\nlayer=2\nareas=['road','path']\n\
    [[foliage]]\nexclude_areas=['road','water']\ncoverage=0.6\npatch_size=9.0\n\
    [[foliage]]\ntype=1\nareas=['forest']\nslope=[0.0,40.0]";
fn objects() -> Vec<GeoObject> {
    vec![
        star(),
        object(
            GeoClass::Water,
            &[&[[-600.0, -90.0], [100.0, -120.0], [40.0, 80.0]]],
        ),
        line(
            GeoClass::Road,
            &[[-2000.0, -100.0], [-100.0, 33.0], [700.0, -444.0]],
            7.0,
        ),
        line(GeoClass::Path, &[[10.0, -1000.0], [-30.0, 1000.0]], 1.5),
    ]
}
#[test]
fn preview_result_and_repaint_are_identical_for_all_threads() {
    let cancel = AtomicBool::new(false);
    for (scale, base) in [
        ("1.0", "kind='geo'\ndetail=3.0"),
        ("0.25", "kind='geo'"),
        ("0.25", "kind='noise'"),
    ] {
        let s = settings(&FULL.replace("SCALE", scale).replace("BASE", base));
        let area = Arc::new(area(objects()));
        let plan = prepare(s.clone(), desc(), None, Some(area.clone())).unwrap();
        let one = plan.generate(1, |_| {}, &cancel).unwrap();
        assert_eq!(one, plan.generate(8, |_| {}, &cancel).unwrap());
        let coarse = plan.coarse(8, |_| {}, &cancel).unwrap();
        for threads in [1, 8] {
            for (origin, size) in [([-2, -1], [1, 1]), ([-1, -1], [2, 2])] {
                let rect = Grid { origin, size };
                for chunk in plan
                    .chunks(&coarse, rect, threads, |_| {}, &cancel)
                    .unwrap()
                {
                    assert_eq!(Some(&chunk), one.chunk(chunk.coord()));
                }
            }
            // Partial operations need no plan and touch only their own data.
            let mut blank = s.clone();
            blank.layers.clear();
            blank.foliage.clear();
            let blank = prepare(blank, desc(), None, Some(area.clone())).unwrap();
            let t = blank.generate(8, |_| {}, &cancel).unwrap();
            assert_ne!(t, one);
            let t = apply_layers(&t, &s, Some(&area), threads, |_| {}, &cancel).unwrap();
            assert_ne!(t, one);
            let t = apply_foliage(&t, &s, Some(&area), threads, |_| {}, &cancel).unwrap();
            assert_eq!(t, one);
        }
    }
}
#[test]
fn rules_and_osm_change_without_new_heights() {
    let cancel = AtomicBool::new(false);
    let s = settings(&FULL.replace("SCALE", "1.0").replace("BASE", "kind='geo'"));
    let rect = Grid {
        origin: [-1, 0],
        size: [1, 1],
    };
    let old_area = Arc::new(area(objects()));
    let mut plan = prepare(s.clone(), desc(), None, Some(old_area.clone())).unwrap();
    let coarse = plan.coarse(4, |_| {}, &cancel).unwrap();
    let relief = plan.relief(&coarse, rect, 4, |_| {}, &cancel).unwrap();
    let tile = plan.grade(&coarse, &relief, 4, &cancel).unwrap();
    let before = plan
        .chunks_from_tile(&tile, rect, 4, |_| {}, &cancel)
        .unwrap();
    let new_area = Arc::new(area(vec![object(
        GeoClass::Forest,
        &[&[[-200.0, 20.0], [-20.0, 20.0], [-90.0, 200.0]]],
    )]));
    let mut new = s.clone();
    new.layers[1].area_falloff = 2.0;
    for (area, expected) in [
        (old_area.clone(), Invalidated::Chunks),
        (new_area.clone(), Invalidated::Roads),
        (new_area.clone(), Invalidated::Nothing),
    ] {
        assert_eq!(
            plan.replace_rules(new.clone(), Some(area)).unwrap(),
            expected
        );
    }
    let tile = plan.grade(&coarse, &relief, 4, &cancel).unwrap();
    let warm = plan
        .chunks_from_tile(&tile, rect, 4, |_| {}, &cancel)
        .unwrap();
    assert_ne!(before, warm);
    let cold = prepare(new.clone(), desc(), None, Some(new_area.clone())).unwrap();
    let cold_coarse = cold.coarse(4, |_| {}, &cancel).unwrap();
    assert_eq!(
        warm,
        cold.chunks(&cold_coarse, rect, 4, |_| {}, &cancel).unwrap()
    );
    // With this base the placement of the area belongs to heights, with noise only roads use it.
    new.geo.as_mut().unwrap().scale = 0.5;
    assert!(
        plan.replace_rules(new.clone(), Some(new_area.clone()))
            .is_err()
    );
    new.base = BaseSettings::default();
    let mut plan = prepare(new.clone(), desc(), None, Some(new_area.clone())).unwrap();
    new.geo.as_mut().unwrap().scale = 1.0;
    assert_eq!(
        plan.replace_rules(new.clone(), Some(new_area.clone()))
            .unwrap(),
        Invalidated::Roads
    );
    // Disabled roads leave only masks.
    new.geo.as_mut().unwrap().roads.enabled = false;
    assert_eq!(
        plan.replace_rules(new.clone(), Some(new_area.clone()))
            .unwrap(),
        Invalidated::Roads
    );
    new.geo.as_mut().unwrap().roads.width_scale = 2.0;
    assert_eq!(
        plan.replace_rules(new.clone(), Some(new_area)).unwrap(),
        Invalidated::Chunks
    );
    assert_eq!(
        plan.replace_rules(new, Some(old_area)).unwrap(),
        Invalidated::Chunks
    );
}
#[test]
fn unusable_areas_are_rejected() {
    let cancel = AtomicBool::new(false);
    let grid = "[grid]\norigin=[-2,-2]\nsize=[4,4]\n[erosion]\nenabled=false\n";
    let check = |text: &str, area: Option<GeoArea>, message: &str| {
        let s = settings(&format!("{grid}{text}"));
        let error = prepare(s.clone(), desc(), None, area.clone().map(Arc::new))
            .err()
            .unwrap();
        assert!(error.contains(message), "{error}");
        if matches!(s.base, BaseSettings::Noise(_)) {
            let mut d = desc();
            d.chunks = vec![ChunkCoord::new(-2, 0), ChunkCoord::new(1, -2)];
            let t = Terrain::new(d).unwrap();
            for error in [
                apply_layers(&t, &s, area.as_ref(), 1, |_| {}, &cancel),
                apply_foliage(&t, &s, area.as_ref(), 1, |_| {}, &cancel),
            ] {
                let error = error.unwrap_err();
                assert!(error.contains(message), "{error}");
            }
        }
    };
    let geo = "[geo]\npath='a.rvegeo'\n";
    let rule = "[[foliage]]\nareas=['forest']\n";
    check(geo, None, "area source required");
    let mut no_osm = area(Vec::new());
    no_osm.osm = None;
    check(&format!("{geo}{rule}"), Some(no_osm), "foliage[0].areas");
    let mut no_heights = area(Vec::new());
    no_heights.heights = None;
    check(
        &format!("{geo}[base]\nkind='geo'"),
        Some(no_heights),
        "no heights",
    );
    // 512 m at 0.1 reach 5120 m from the center, and 100 m more with the offset.
    check(
        &format!("{geo}scale=0.1\noffset=[0.0,-100.0]\n"),
        Some(area(Vec::new())),
        "needs an area of 10440 m, but the file covers 6000 m",
    );
    // An exact fit is accepted.
    let s = settings(&format!("{grid}{geo}scale=0.32\n"));
    let mut fit = area(Vec::new());
    fit.size = 3200.0;
    prepare(s, desc(), None, Some(Arc::new(fit))).unwrap();
}
#[test]
fn settings_ranges_and_round_trip() {
    let geo = "[geo]\npath='maps/a.rvegeo'\n";
    for (text, message) in [
        ("[base]\nkind='geo'".into(), "base.kind"),
        ("[[layers]]\nareas=['forest']".into(), "layers[0].areas"),
        (
            "[[foliage]]\n[[foliage]]\nexclude_areas=['road']".into(),
            "foliage[1].areas",
        ),
        ("[geo]\npath='a.png'".into(), "geo.path"),
        ("[geo]\nscale=1.0".into(), "path"),
        (format!("{geo}scale=0.009"), "geo.scale"),
        (format!("{geo}scale=10.1"), "geo.scale"),
        (format!("{geo}height_scale=0.0"), "geo.height_scale"),
        (format!("{geo}height_scale=nan"), "geo.height_scale"),
        (format!("{geo}base_height=inf"), "geo.base_height"),
        (format!("{geo}offset=[0.0,100001.0]"), "geo.offset"),
        (format!("{geo}unknown=1"), "unknown"),
        (
            format!("{geo}[base]\nkind='geo'\ndetail=101.0"),
            "base.detail",
        ),
        (format!("{geo}[[layers]]\nareas=['lava']"), "lava"),
        (
            format!("{geo}[[layers]]\narea_falloff=64.5"),
            "area_falloff",
        ),
        (
            format!("{geo}[[layers]]\narea_falloff=-1.0"),
            "area_falloff",
        ),
        (
            format!("{geo}[[foliage]]\narea_falloff=1.0"),
            "area_falloff",
        ),
        (format!("{geo}[geo.roads]\nwidth_scale=0.2"), "width_scale"),
        (format!("{geo}[geo.roads]\nwidth_scale=4.1"), "width_scale"),
        (format!("{geo}[geo.roads]\nsmoothing=-1.0"), "smoothing"),
        (format!("{geo}[geo.roads]\nsmoothing=501.0"), "smoothing"),
        (format!("{geo}[geo.roads]\nslope=9.0"), "geo.roads.slope"),
        (format!("{geo}[geo.roads]\nslope=61.0"), "geo.roads.slope"),
        (format!("{geo}[geo.roads]\nreach=nan"), "geo.roads.reach"),
        (format!("{geo}[geo.roads]\nreach=129.0"), "geo.roads.reach"),
        (format!("{geo}[geo.roads]\nunknown=1"), "unknown"),
    ] {
        let error = GeneratorSettings::from_toml(&text).unwrap_err();
        assert!(error.contains(message), "{text}: {error}");
    }
    let s = settings(&format!(
        "{geo}scale=0.25\nheight_scale=0.5\nbase_height=800.0\noffset=[1.0,-2.0]\n\
         [base]\nkind='geo'\ndetail=2.0\n[[layers]]\nareas=['forest','railway']\n\
         exclude_areas=['water']\narea_falloff=3.0"
    ));
    let text = s.to_toml().unwrap();
    assert_eq!(settings(&text), s);
    let text = settings(&format!("{geo}[base]\nkind='geo'"))
        .to_toml()
        .unwrap();
    assert_eq!(
        text,
        "[base]\nkind = \"geo\"\n\n[geo]\npath = \"maps/a.rvegeo\"\n"
    );
    let roads = "[geo]\npath = \"maps/a.rvegeo\"\n\n[geo.roads]\nenabled = false\nreach = 0.0\n\
                 slope = 60.0\nsmoothing = 0.0\nwidth_scale = 4.0\n";
    assert_eq!(settings(roads).to_toml().unwrap(), roads);
    // Files of the previous version keep their exact text.
    let old = "seed = 5\n\n[base]\nkind = \"noise\"\nridges = 0.6\n\n[[foliage]]\ncoverage = 0.5\n\n\
               [[layers]]\nlayer = 1\nnoise = 0.1\n";
    assert_eq!(settings(old).to_toml().unwrap(), old);
}
