use engine_files::VirtualPath;
use engine_terrain::{
    CHUNK_VERTICES, ChunkCoord, DEFAULT_CELL_SIZE, DEFAULT_HEIGHT_STEP, Terrain, TerrainChunk,
    TerrainDesc, TerrainError, TerrainFoliageType, TerrainLayer, global_cell_location,
    global_vertex_location,
};

fn layer(id: u8) -> TerrainLayer {
    TerrainLayer::new(id, format!("Layer {id}"), format!("textures/{id}.png"))
}

fn valid_manifest() -> String {
    r#"
version = 2
cell_size = 1.0
height_step = 0.015625
chunks = [[-1, 2], [3, -4]]

[[layers]]
id = 2
name = "Grass"
albedo = "textures/grass.png"
tiling = 1.0

[[foliage_types]]
id = 7
name = "Reeds"
"#
    .to_owned()
}

#[test]
fn manifest_toml_round_trip_and_defaults() {
    let desc = TerrainDesc::from_toml(&valid_manifest()).unwrap();
    assert_eq!(
        desc.chunks,
        [ChunkCoord::new(-1, 2), ChunkCoord::new(3, -4)]
    );
    assert_eq!(
        desc.foliage_type(7),
        Some(&TerrainFoliageType::new(7, "Reeds"))
    );

    let encoded = desc.to_toml().unwrap();
    assert_eq!(TerrainDesc::from_toml(&encoded).unwrap(), desc);

    let defaults = TerrainDesc::from_toml(
        r#"version = 2
[[layers]]
id = 0
name = "Default"
albedo = "textures/default.png"
tiling = 1.0
"#,
    )
    .unwrap();
    assert_eq!(defaults.cell_size, DEFAULT_CELL_SIZE);
    assert_eq!(defaults.height_step, DEFAULT_HEIGHT_STEP);
    assert_eq!(defaults.layers[0].tiling, 1.0);
    assert!(!defaults.to_toml().unwrap().contains("tiling"));
    assert!(!defaults.to_toml().unwrap().contains("[render]"));
}

#[test]
fn manifest_v1_is_rejected_with_a_migration_message() {
    let error = TerrainDesc::from_toml(
        r#"version = 1
[[layers]]
id = 0
name = "Default"
albedo = "textures/default.png"
tiling = [1.0, 1.0]
"#,
    )
    .unwrap_err();
    assert_eq!(error, TerrainError::UnsupportedVersion(1));
    assert!(
        error
            .to_string()
            .contains("resave the terrain using format v2")
    );
}

#[test]
fn manifest_v2_layer_and_render_fields_parse_and_omit_defaults() {
    let desc = TerrainDesc::from_toml(
        r#"version = 2
cell_size = 1.0

[[layers]]
id = 0
name = "Grass"
albedo = "textures/grass.png"
height = "textures/grass-height.png"
tiling = 12.0
roughness = 0.65
variation = "quarter_turns"

[render]
height_blend_depth = 0.4
variation_projections = "top_only"
"#,
    )
    .unwrap();
    assert_eq!(
        desc.layers[0].height.as_deref(),
        Some("textures/grass-height.png")
    );
    assert_eq!(
        desc.layers[0].variation,
        engine_terrain::TerrainTileVariation::QuarterTurns
    );
    let render = desc.render.as_ref().unwrap().resolve(desc.cell_size);
    assert_eq!(render.height_blend_depth, 0.4);
    assert_eq!(
        render.variation_projections,
        engine_terrain::TerrainVariationProjections::TopOnly
    );

    let mut defaults = desc.clone();
    defaults.render = Some(engine_terrain::TerrainRenderSettings {
        lod_base_distance: Some(60.0),
        height_blend_depth: Some(0.2),
        triplanar_threshold: Some(0.7),
        variation_projections: Some(engine_terrain::TerrainVariationProjections::All),
    });
    let encoded = defaults.to_toml().unwrap();
    assert!(!encoded.contains("[render]"));
    defaults.render = None;
    assert_eq!(TerrainDesc::from_toml(&encoded).unwrap(), defaults);
}

#[test]
fn manifest_lod_base_distance_uses_cell_size_boundaries() {
    for cell_size in [0.25, 4.0] {
        let minimum = engine_terrain::minimum_lod_base_distance(cell_size) as f32;
        let source = format!(
            "version = 2\ncell_size = {cell_size}\n[[layers]]\nid = 0\nname = \"Default\"\nalbedo = \"default.png\"\n[render]\nlod_base_distance = {minimum}\n"
        );
        assert!(TerrainDesc::from_toml(&source).is_ok());

        let below = format!(
            "version = 2\ncell_size = {cell_size}\n[[layers]]\nid = 0\nname = \"Default\"\nalbedo = \"default.png\"\n[render]\nlod_base_distance = {}\n",
            minimum - 0.01
        );
        assert!(matches!(
            TerrainDesc::from_toml(&below),
            Err(TerrainError::InvalidManifest(message)) if message.contains("lod_base_distance")
        ));
    }
}

#[test]
fn manifest_rejects_invalid_numbers_duplicates_unknown_fields_and_limits() {
    assert!(
        TerrainDesc::from_toml(&valid_manifest().replace("cell_size = 1.0", "cell_size = nan"))
            .is_err()
    );
    assert!(
        TerrainDesc::from_toml(&valid_manifest().replace("[-1, 2], [3, -4]", "[-1, 2], [-1, 2]"))
            .is_err()
    );
    assert!(
        TerrainDesc::from_toml(&valid_manifest().replace(
            "id = 2\nname = \"Grass\"",
            "id = 2\nname = \"Grass\"\nextra = 4"
        ))
        .is_err()
    );
    let duplicate_layer = format!(
        "{}\n[[layers]]\nid = 2\nname = \"Duplicate\"\nalbedo = \"textures/other.png\"\ntiling = 1.0\n",
        valid_manifest()
    );
    assert!(TerrainDesc::from_toml(&duplicate_layer).is_err());
    let duplicate_foliage = format!(
        "{}\n[[foliage_types]]\nid = 7\nname = \"Duplicate\"\n",
        valid_manifest()
    );
    assert!(TerrainDesc::from_toml(&duplicate_foliage).is_err());

    let mut too_many_layers = TerrainDesc::new((0..=32).map(layer).collect());
    too_many_layers.chunks.clear();
    assert!(matches!(
        too_many_layers.validate(),
        Err(TerrainError::InvalidManifest(_))
    ));

    let mut duplicate = TerrainDesc::new(vec![layer(1), layer(1)]);
    duplicate.foliage_types = vec![
        TerrainFoliageType::new(1, "One"),
        TerrainFoliageType::new(1, "Two"),
    ];
    assert!(matches!(
        duplicate.validate(),
        Err(TerrainError::InvalidManifest(_))
    ));
}

#[test]
fn manifest_rejects_non_finite_height_steps_and_layer_tiling() {
    let mut invalid_height_step = TerrainDesc::new(vec![layer(0)]);
    invalid_height_step.height_step = f64::NAN;
    assert!(matches!(
        invalid_height_step.validate(),
        Err(TerrainError::InvalidManifest(_))
    ));

    invalid_height_step.height_step = f64::INFINITY;
    assert!(matches!(
        invalid_height_step.validate(),
        Err(TerrainError::InvalidManifest(_))
    ));

    let mut invalid_tiling = TerrainDesc::new(vec![layer(0)]);
    invalid_tiling.layers[0].tiling = f64::NEG_INFINITY;
    assert!(matches!(
        invalid_tiling.validate(),
        Err(TerrainError::InvalidManifest(_))
    ));
}

#[test]
fn manifest_rejects_height_steps_and_tiling_outside_f32_range() {
    for source in [
        valid_manifest().replace("height_step = 0.015625", "height_step = 1e100"),
        valid_manifest().replace("height_step = 0.015625", "height_step = 1e-100"),
        valid_manifest().replace("tiling = 1.0", "tiling = 1e100"),
        valid_manifest().replace("tiling = 1.0", "tiling = 1e-100"),
    ] {
        assert!(matches!(
            TerrainDesc::from_toml(&source),
            Err(TerrainError::InvalidManifest(_))
        ));
    }

    let mut desc = TerrainDesc::new(vec![layer(0)]);
    desc.height_step = f64::from(f32::MIN_POSITIVE);
    desc.layers[0].tiling = f64::from(f32::MAX);
    assert!(desc.validate().is_ok());

    desc.height_step = f64::from(f32::MAX);
    desc.layers[0].tiling = f64::from(f32::MIN_POSITIVE);
    assert!(desc.validate().is_ok());
}

#[test]
fn manifest_chunk_path_uses_virtual_path_and_coordinate() {
    let manifest = VirtualPath::parse("/terrain/world.rveterrain").unwrap();
    assert_eq!(
        TerrainDesc::chunk_path(&manifest, ChunkCoord::new(-1, 3))
            .unwrap()
            .as_str(),
        "terrain/world.chunks/c_-1_3.rvetchunk"
    );
    assert!(
        TerrainDesc::chunk_path(
            &VirtualPath::parse("terrain/world.toml").unwrap(),
            ChunkCoord::new(0, 0)
        )
        .is_err()
    );

    let manifest = VirtualPath::parse("/Terrain/Island.RVETERRAIN").unwrap();
    assert_eq!(
        TerrainDesc::chunk_path(&manifest, ChunkCoord::new(-1, 3))
            .unwrap()
            .as_str(),
        "Terrain/Island.chunks/c_-1_3.rvetchunk"
    );
}

#[test]
fn global_indices_use_euclidean_division_at_negative_and_i32_boundaries() {
    for coord in [i32::MIN, -2, -1, 0, 1, i32::MAX] {
        let global = i64::from(coord) * 256;
        assert_eq!(global_vertex_location(global), Some((coord, 0)));
        assert_eq!(global_cell_location(global), Some((coord, 0)));
        if coord == i32::MIN {
            assert_eq!(global_vertex_location(global - 1), None);
            assert_eq!(global_cell_location(global - 1), None);
        } else {
            assert_eq!(global_vertex_location(global - 1), Some((coord - 1, 255)));
            assert_eq!(global_cell_location(global - 1), Some((coord - 1, 255)));
        }
    }
    assert_eq!(global_vertex_location(-1), Some((-1, 255)));
    assert_eq!(global_vertex_location(256), Some((1, 0)));
    let last_chunk_boundary = (i64::from(i32::MAX) + 1) * 256;
    assert_eq!(
        global_vertex_location(last_chunk_boundary),
        Some((i32::MAX, 256))
    );
    assert_eq!(global_vertex_location(last_chunk_boundary + 1), None);
    assert_eq!(global_cell_location(last_chunk_boundary), None);
    let last_chunk = ChunkCoord::new(-1, i32::MAX);
    let last_vertex = (
        i64::from(last_chunk.x) * 256 + 256,
        i64::from(last_chunk.z) * 256,
    );
    assert_eq!(last_vertex, (0, i64::from(i32::MAX) * 256));
}

#[test]
fn quantization_uses_half_away_from_zero_and_validates_i32_range() {
    use engine_terrain::quantize_height;

    assert_eq!(quantize_height(1.5, 1.0).unwrap(), 2);
    assert_eq!(quantize_height(-1.5, 1.0).unwrap(), -2);
    assert_eq!(quantize_height(16_777_216.0, 1.0).unwrap(), 16_777_216);
    assert_eq!(quantize_height(16_777_217.0, 1.0).unwrap(), 16_777_217);
    assert!(matches!(
        quantize_height(f64::INFINITY, 1.0),
        Err(TerrainError::HeightOutOfRange)
    ));
    assert!(matches!(
        quantize_height(1.0, 0.0),
        Err(TerrainError::HeightOutOfRange)
    ));
}

#[test]
fn chunk_quantized_heights_preserve_i32_boundaries_and_adjacent_large_values() {
    let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
    chunk
        .replace_heights_q(&vec![i64::from(i32::MIN); CHUNK_VERTICES * CHUNK_VERTICES])
        .unwrap();
    assert_eq!(chunk.base(), i32::MIN);
    assert_eq!(chunk.height_q(0, 0), Some(i64::from(i32::MIN)));

    let mut upper_bound = vec![i64::from(i32::MAX - 65_535); CHUNK_VERTICES * CHUNK_VERTICES];
    *upper_bound.last_mut().unwrap() = i64::from(i32::MAX);
    chunk.replace_heights_q(&upper_bound).unwrap();
    assert_eq!(chunk.base(), i32::MAX - 65_535);
    assert_eq!(chunk.height_q(256, 256), Some(i64::from(i32::MAX)));

    let baseline = 16_777_216_i64;
    chunk
        .replace_heights_q(&vec![baseline; CHUNK_VERTICES * CHUNK_VERTICES])
        .unwrap();
    chunk.set_height_q(1, 0, baseline + 1).unwrap();
    assert_eq!(chunk.height_q(0, 0), Some(16_777_216));
    assert_eq!(chunk.height_q(1, 0), Some(16_777_217));
    assert_eq!(chunk.base(), 16_777_216);
}

#[test]
fn chunk_height_rebase_and_range_errors_are_atomic() {
    let mut chunk = TerrainChunk::new(ChunkCoord::new(2, -3), 0).unwrap();
    chunk
        .replace_heights_q(&vec![1_000; CHUNK_VERTICES * CHUNK_VERTICES])
        .unwrap();
    assert_eq!(chunk.base(), 1_000);
    chunk.set_height_q(4, 8, 4_000).unwrap();
    assert_eq!(chunk.base(), 1_000);
    assert_eq!(chunk.height_q(4, 8), Some(4_000));

    let before = chunk.clone();
    assert!(matches!(
        chunk.set_height_q(4, 8, i64::from(i32::MAX) + 1),
        Err(TerrainError::HeightOutOfRange)
    ));
    assert_eq!(chunk, before);

    assert!(matches!(
        chunk.set_height_q(4, 8, 70_000),
        Err(TerrainError::HeightSpanExceeded)
    ));
    assert_eq!(chunk, before);
}

#[test]
fn from_parts_rejects_unknown_layer_and_foliage_ids() {
    let coord = ChunkCoord::new(0, 0);
    let mut desc = TerrainDesc::new(vec![layer(0)]);
    desc.chunks = vec![coord];
    desc.foliage_types = vec![TerrainFoliageType::new(7, "Reeds")];
    let unknown_layer = TerrainChunk::new(coord, 9).unwrap();
    assert_eq!(
        Terrain::from_parts(desc.clone(), vec![unknown_layer]).unwrap_err(),
        TerrainError::UnknownLayerId(9)
    );

    let mut unknown_foliage = TerrainChunk::new(coord, 0).unwrap();
    unknown_foliage
        .set_foliage(
            0,
            0,
            engine_terrain::FoliageCell {
                type_id: 8,
                density: 1,
            },
        )
        .unwrap();
    assert_eq!(
        Terrain::from_parts(desc, vec![unknown_foliage]).unwrap_err(),
        TerrainError::UnknownFoliageTypeId(8)
    );
}
