use super::*;
use crate::TerrainSnapshot;
use engine_scene::{SceneDocument, World};
use engine_terrain::{
    ChunkCoord, Terrain, TerrainDesc, TerrainFar, TerrainFarSource, TerrainLayer,
};
use rve_sdk::{Context, Params, Script, terrain::TerrainError};

const LUA: &str = r#"
local Probe = {}
function Probe:on_start()
    local a,b = rve.find("a"), rve.find("b")
    local api = rve.terrain
    local p = rve.find("path"):spline_sample(0).position
    local exact = api.is_loaded(a, p.x, p.z)
    local sample,reason = api.sample(a, 4, -2)
    if exact then
        assert(sample and not sample.approximate and not reason)
    else
        assert(not sample and reason == "not_loaded")
    end
    local s,miss = api.sample(a, 4, -2, true)
    if s then
        assert(s.approximate == (not exact) and s.height == 5 and s.normal.y == 1)
        assert(#s.layers == 1 and s.layers[1].id == 7 and s.layers[1].weight == 1)
        assert(api.sample(b, 0, 0, true).height == 0)
        local outside,why = api.sample(a, 3, -2, true)
        assert(not outside and why == "outside")
    else
        assert(miss == "not_loaded")
    end
    assert(not api.is_loaded(a, 3, -2))
    for _,v in ipairs({0/0, math.huge, "1", false}) do
        assert(not pcall(api.is_loaded, a, v, 0))
        assert(not pcall(api.sample, a, 0, v))
    end
    assert(not pcall(api.sample, a, 4, -2, 1))
    assert(not pcall(api.sample, {}, 4, -2))
    assert(not pcall(api.is_loaded, rve.find("camera"), 0, 0))
    rve.log("lua " .. (exact and "exact" or s and "far" or "missing"))
end
function Probe:on_destroy()
    if rve.terrain.is_loaded(rve.find("a"),4,-2) then rve.log("old exact") end
end
return Probe
"#;

struct Probe;
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let a = ctx.find("a").unwrap();
        let b = ctx.find("b").unwrap();
        let path = ctx.find("path").unwrap();
        let p = path.sample_spline(ctx, 0.).unwrap().unwrap().position;
        let api = ctx.terrain();
        let exact = api.is_loaded(a, p.x.into(), p.z.into()).unwrap();
        if !exact {
            assert_eq!(api.sample(a, 4., -2., false), Err(TerrainError::NotLoaded));
        }
        let sample = api.sample(a, 4., -2., true);
        if let Ok(s) = &sample {
            assert_eq!(s.approximate, !exact);
            assert_eq!(s.height, 5.);
            assert_eq!(s.normal.y, 1.);
            assert_eq!(s.layers.len(), 1);
            assert_eq!((s.layers[0].id, s.layers[0].weight), (7, 1.));
            assert_eq!(api.sample(b, 0., 0., true).unwrap().height, 0.);
            assert_eq!(api.sample(a, 3., -2., true), Err(TerrainError::Outside));
        } else {
            assert_eq!(sample, Err(TerrainError::NotLoaded));
        }
        assert_eq!(api.is_loaded(a, 3., -2.), Ok(false));
        for v in [f64::NAN, f64::INFINITY] {
            assert_eq!(api.is_loaded(a, v, 0.), Err(TerrainError::InvalidPoint));
            assert_eq!(api.sample(a, 0., v, true), Err(TerrainError::InvalidPoint));
        }
        assert_eq!(
            api.is_loaded(ctx.object(), 0., 0.),
            Err(TerrainError::InvalidObject)
        );
        ctx.log_info(if exact {
            "rust exact"
        } else if sample.is_ok() {
            "rust far"
        } else {
            "rust missing"
        });
    }
}
fn probe(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Probe))
}

fn world(heavy: &str) -> World {
    let scene = format!(
        r#"
[[assets]]
path="probe.lua"
[[assets]]
path="ground.rveterrain"
[[objects]]
id="a"
static=true
[objects.transform]
position=[4,5,-2]
[objects.terrain]
terrain="ground.rveterrain"
collides=false
[[objects]]
id="b"
static=true
[objects.terrain]
terrain="ground.rveterrain"
[[objects]]
id="path"
[objects.spline]
[[objects.spline.points]]
position=[4,0,-2]
[[objects.spline.points]]
position=[5,0,-2]
[[objects]]
id="camera"
[objects.camera]
[[objects.lite_scripts]]
path="probe.lua"
{heavy}
"#
    );
    World::from_document(&SceneDocument::parse("probe.rvescene", &scene).unwrap()).unwrap()
}

fn ground() -> Arc<Terrain> {
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(7, "grass", "grass.png")]);
    desc.chunks = vec![ChunkCoord::new(0, 0)];
    Arc::new(Terrain::new(desc).unwrap())
}

fn messages(host: &mut ScriptHost) -> Vec<String> {
    host.drain_events()
        .into_iter()
        .map(|e| {
            assert_ne!(e.level, ScriptEventLevel::Error, "{}", e.message);
            e.message
        })
        .collect()
}

fn far_grid(t: &Terrain) -> Arc<TerrainFar> {
    let sources = t
        .chunks()
        .map(|(&c, chunk)| {
            (
                c,
                TerrainFarSource {
                    file_len: chunk.encode().unwrap().len() as u64,
                    content_hash: chunk.content_hash(),
                },
            )
        })
        .collect();
    Arc::new(TerrainFar::from_terrain(t, None, &sources).unwrap())
}

#[test]
fn fractional_seam_uses_only_the_canonical_chunks_residency_and_hash() {
    use crate::TerrainMiss;
    for index in [1, -1] {
        let left = ChunkCoord::new(index - 1, 0);
        let right = ChunkCoord::new(index, 0);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(7, "grass", "grass.png")]);
        desc.chunks = vec![left, right];
        desc.cell_size = 0.3;
        let origin = [100_f32, 0., 0.];
        let x = f64::from(origin[0]) + f64::from(index * 256) * desc.cell_size;
        let t = Terrain::new(desc).unwrap();
        let far = far_grid(&t);
        let view = |loaded, stale| TerrainSnapshot::Streaming {
            far: far.clone(),
            chunks: Arc::new([(loaded, Arc::new(t.chunk(loaded).unwrap().clone()))].into()),
            stale: Arc::new(if stale {
                [left].into()
            } else {
                Default::default()
            }),
        };
        let a = view(left, false);
        assert!(a.is_loaded(origin, x, 1.));
        assert!(!a.sample(origin, x, 1., true).unwrap().approximate);
        let b = view(right, false);
        assert!(!b.is_loaded(origin, x, 1.));
        assert_eq!(b.sample(origin, x, 1., false), Err(TerrainMiss::NotLoaded));
        assert!(b.sample(origin, x, 1., true).unwrap().approximate);
        let stale = view(right, true);
        assert_eq!(
            stale.sample(origin, x, 1., true),
            Err(TerrainMiss::NotLoaded)
        );
        assert!(!stale.is_loaded(origin, x.next_down(), 1.));
        assert!(stale.is_loaded(origin, x.next_up(), 1.));
    }
}

#[test]
fn lua_and_rust_agree_on_exact_far_missing_and_invalid_queries() {
    let module = rve_sdk::script_module! {"Probe"=>probe};
    assert_eq!(module.header.abi_version, 43);
    // SAFETY: the SDK macro returns a process-lifetime descriptor.
    let library = unsafe { crate::ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let t = ground();
    let far = far_grid(&t);
    for (label, snapshot) in [
        ("exact", Some(TerrainSnapshot::Full(t))),
        (
            "far",
            Some(TerrainSnapshot::Streaming {
                far,
                chunks: Arc::default(),
                stale: Arc::default(),
            }),
        ),
        ("missing", None),
    ] {
        let mut w = world("[[objects.heavy_scripts]]\nname='Probe'");
        let mut host = ScriptHost::load(
            &w,
            "probe",
            &[("probe.lua".into(), LUA.into())].into(),
            Some(&library),
        )
        .unwrap();
        if let Some(view) = snapshot {
            host.set_terrains([("ground.rveterrain".into(), view)].into());
        }
        host.start(&mut w, ScriptTime::default());
        let events = messages(&mut host);
        for language in ["lua", "rust"] {
            assert!(
                events.contains(&format!("{language} {label}")),
                "{events:?}"
            );
        }
    }
}

#[test]
fn replacement_keeps_old_data_until_destroy_and_failure_does_not_clear_it() {
    let mut w = world("");
    let sources = [("probe.lua".into(), LUA.into())].into();
    let mut host = ScriptHost::load(&w, "old", &sources, None).unwrap();
    host.set_terrains([("ground.rveterrain".into(), TerrainSnapshot::Full(ground()))].into());
    host.start(&mut w, ScriptTime::default());
    assert!(messages(&mut host).contains(&"lua exact".into()));
    host.replace_scene(
        &mut w,
        world("[[objects.heavy_scripts]]\nname='Missing'"),
        &sources,
        "bad",
        ScriptTime::default(),
    )
    .unwrap_err();
    host.replace_scene(&mut w, world(""), &sources, "new", ScriptTime::default())
        .unwrap();
    assert!(messages(&mut host).contains(&"old exact".into()));
    host.set_terrains(Default::default());
    host.update(&mut w, 1. / 60., ScriptTime::default());
    assert!(messages(&mut host).contains(&"lua missing".into()));
}

#[test]
fn regional_snapshot_uses_manifest_owner_before_residency_in_distant_worlds() {
    use crate::TerrainMiss;
    let left = ChunkCoord::new(-1, 0);
    let right = ChunkCoord::new(0, 0);
    let mut desc = ground().desc().clone();
    desc.chunks = vec![right, left];
    let coverage = engine_terrain::TerrainCoverage::owned(desc.clone()).unwrap();
    let terrain = Terrain::new(desc).unwrap();
    let far = far_grid(&terrain);
    let view = |stale: bool, available: bool| TerrainSnapshot::Regional {
        coverage: coverage.clone(),
        chunks: Arc::new([(right, Arc::new(terrain.chunk(right).unwrap().clone()))].into()),
        leaves: Arc::new(if available {
            [(left, Arc::new(far.chunk(left).unwrap().clone()))].into()
        } else {
            Default::default()
        }),
        stale: Arc::new(if stale {
            [left].into()
        } else {
            Default::default()
        }),
    };
    for x in [-10_000_000., 10_000_000.] {
        let origin = [x, 3., 0.];
        assert_eq!(
            view(false, true).sample_exact(origin, x, 1., false),
            Err(TerrainMiss::NotLoaded)
        );
        assert!(
            view(false, true)
                .sample_exact(origin, x, 1., true)
                .unwrap()
                .approximate
        );
        assert!(view(false, true).is_loaded_exact(origin, x + 0.01, 1.));
        assert_eq!(
            view(false, false).sample_exact(origin, x, 1., true),
            Err(TerrainMiss::NotLoaded)
        );
        assert_eq!(
            view(true, true).sample_exact(origin, x, 1., true),
            Err(TerrainMiss::NotLoaded)
        );
        assert_eq!(
            view(false, true).sample_exact(origin, x, 300., true),
            Err(TerrainMiss::Outside)
        );
    }
}
