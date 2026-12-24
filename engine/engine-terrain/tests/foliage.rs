use engine_terrain::TerrainDesc;
fn source(fields: &str) -> String {
    format!(
        "version = 2\n[[layers]]\nid = 0\nname = \"Ground\"\nalbedo = \"ground.png\"\n[[foliage_types]]\nid = 1\nname = \"Grass\"\n{fields}"
    )
}
#[test]
fn round_trip_defaults_and_legacy() {
    for fields in [
        "",
        "kind = \"card\"\ntexture = \"grass.png\"",
        "kind = \"mesh\"\nmodel = \"bush.fbx\"",
        "kind = \"mesh\"\nmodel = \"/trees/oak.rvetree\"",
    ] {
        let desc = TerrainDesc::from_toml(&source(fields)).unwrap();
        let output = desc.to_toml().unwrap();
        assert_eq!(desc, TerrainDesc::from_toml(&output).unwrap());
        for field in [
            "density",
            "scale",
            "random_yaw",
            "align_to_normal",
            "max_distance",
            "fade_distance",
            "casts_shadow",
            "wind_bend",
            "alpha_cutoff",
            "width",
            "height",
            "billboard_distance",
        ] {
            assert!(!output.contains(&format!("{field} =")), "{output}");
        }
    }
    let fixture = include_str!("fixtures/v2/world.rveterrain");
    let desc = TerrainDesc::from_toml(fixture).unwrap();
    assert_eq!(
        desc,
        TerrainDesc::from_toml(&desc.to_toml().unwrap()).unwrap()
    );
}
#[test]
fn custom_values_and_dynamic_defaults() {
    for resource in [
        "kind = \"card\"\ntexture = \"grass.png\"\nalpha_cutoff = 0.2\nwidth = 0.5\nheight = 2.0",
        "kind = \"mesh\"\nmodel = \"bush.fbx\"\nmaterials = [\"bush.rvemat\"]",
    ] {
        let desc = TerrainDesc::from_toml(&source(&format!("{resource}\ndensity = 4.0\nscale = [0.5, 2.0]\nrandom_yaw = false\nalign_to_normal = 0.5\nmax_distance = 500.0\nwind_bend = 2.0"))).unwrap();
        assert_eq!(desc.foliage_types[0].fade_distance, 50.0);
        let output = desc.to_toml().unwrap();
        assert!(!output.contains("fade_distance"));
        assert_eq!(desc, TerrainDesc::from_toml(&output).unwrap());
    }
}
#[test]
fn reject_ranges() {
    for (field, values) in [
        ("density", vec!["-0.1", "64.1", "nan", "inf"]),
        (
            "scale",
            vec![
                "[0.0, 1.0]",
                "[1.0, 101.0]",
                "[2.0, 1.0]",
                "[nan, 1.0]",
                "[1.0, inf]",
            ],
        ),
        ("align_to_normal", vec!["-0.1", "1.1", "nan"]),
        ("max_distance", vec!["0.9", "2001.0", "inf"]),
        ("fade_distance", vec!["-0.1", "81.0", "nan"]),
        ("wind_bend", vec!["-0.1", "4.1", "inf"]),
        ("billboard_distance", vec!["0.0", "60.0"]),
        ("alpha_cutoff", vec!["-0.1", "1.1", "nan"]),
        ("width", vec!["0.0", "20.1", "inf"]),
        ("height", vec!["0.0", "20.1", "nan"]),
    ] {
        for value in values {
            let error = TerrainDesc::from_toml(&source(&format!(
                "kind = \"card\"\ntexture = \"grass.png\"\n{field} = {value}"
            )))
            .unwrap_err()
            .to_string();
            assert!(error.contains("Grass") && error.contains(field), "{error}");
        }
    }
}
#[test]
fn billboard_distance_follows_the_model() {
    let load = |fields: &str| {
        TerrainDesc::from_toml(&source(&format!("kind = \"mesh\"\n{fields}")))
            .map(|desc| (desc.foliage_types[0].clone(), desc.to_toml().unwrap()))
    };
    for (model, default) in [("bush.fbx", 0.0), ("/trees/oak.RVETREE", 60.0)] {
        let model = format!("model = \"{model}\"");
        let (ty, output) = load(&model).unwrap();
        assert_eq!(ty.billboard_distance, default);
        assert_eq!(ty.has_billboards(), default > 0.0);
        assert!(!output.contains("billboard_distance"));
        for value in [0.0, 60.0, 2000.0] {
            let (ty, output) = load(&format!("{model}\nbillboard_distance = {value:?}")).unwrap();
            assert_eq!(ty.billboard_distance, value);
            assert_eq!(output.contains("billboard_distance"), value != default);
            assert_eq!(TerrainDesc::from_toml(&output).unwrap().foliage_types, [ty]);
        }
        for value in ["-0.1", "2000.1", "nan", "inf"] {
            let error = load(&format!("{model}\nbillboard_distance = {value}"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("Grass") && error.contains("billboard_distance"));
        }
    }
    let near = "model = \"a.fbx\"\nmax_distance = 80.0\nbillboard_distance = ";
    assert!(load(&format!("{near}79.0")).unwrap().0.has_billboards());
    assert!(!load(&format!("{near}80.0")).unwrap().0.has_billboards());
}
#[test]
fn reject_paths_missing_and_incompatible_fields() {
    for (fields, field) in [
        ("kind = \"card\"\ntexture = \"../grass.png\"", "texture"),
        ("kind = \"mesh\"\nmodel = \"../bush.fbx\"", "model"),
        (
            "kind = \"mesh\"\nmodel = \"bush.fbx\"\nmaterials = [\"../bush.rvemat\"]",
            "materials",
        ),
        (
            "kind = \"mesh\"\nmodel = \"bush.fbx\"\ntexture = \"grass.png\"",
            "texture",
        ),
        (
            "kind = \"card\"\ntexture = \"grass.png\"\nmodel = \"bush.fbx\"",
            "model",
        ),
        (
            "kind = \"card\"\ntexture = \"grass.png\"\nmaterials = [\"bush.rvemat\"]",
            "materials",
        ),
        (
            "kind = \"mesh\"\nmodel = \"bush.fbx\"\nwidth = 1.0",
            "width",
        ),
        (
            "kind = \"mesh\"\nmodel = \"bush.fbx\"\nheight = 1.0",
            "height",
        ),
        (
            "kind = \"mesh\"\nmodel = \"bush.fbx\"\nalpha_cutoff = 0.5",
            "alpha_cutoff",
        ),
        ("kind = \"card\"", "texture"),
        ("kind = \"mesh\"", "model"),
        ("texture = \"grass.png\"", "kind"),
    ] {
        let error = TerrainDesc::from_toml(&source(fields))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Grass") && error.contains(field), "{error}");
    }
    assert!(TerrainDesc::from_toml(&source("unknown = true")).is_err());
    assert!(TerrainDesc::from_toml(&source("kind = \"invalid\"")).is_err());
}
