use engine_terrain::{
    ChunkCoord, FoliageCell, TerrainChunk, TerrainDesc, TerrainFoliageType, TerrainLayer,
};
use std::fs;

#[test]
#[ignore = "writes the checked-in v2 manifest and chunk fixtures"]
fn generate_v2_fixtures() {
    let coord = ChunkCoord::new(-1, 2);
    let mut desc = TerrainDesc::new(vec![
        TerrainLayer::new(2, "Grass", "textures/grass.png"),
        TerrainLayer::new(4, "Rock", "textures/rock.png"),
    ]);
    desc.foliage_types = vec![TerrainFoliageType::new(7, "Reeds")];
    desc.chunks = vec![coord];

    let mut chunk = TerrainChunk::new(coord, 2).unwrap();
    let heights = (0..257 * 257)
        .map(|index| {
            let x = index % 257;
            let z = index / 257;
            1_000 + x as i64 + 2 * z as i64
        })
        .collect::<Vec<_>>();
    chunk.replace_heights_q(&heights).unwrap();
    chunk.set_layer_weight(4, 5, 4, 64).unwrap();
    chunk
        .set_foliage(
            3,
            7,
            FoliageCell {
                type_id: 7,
                density: 123,
            },
        )
        .unwrap();

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2");
    fs::create_dir_all(root.join("world.chunks")).unwrap();
    fs::write(root.join("world.rveterrain"), desc.to_toml().unwrap()).unwrap();
    fs::write(
        root.join("world.chunks/c_-1_2.rvetchunk"),
        chunk.encode().unwrap(),
    )
    .unwrap();
}
