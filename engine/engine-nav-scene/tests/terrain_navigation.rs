use engine_nav_scene::{NavInputs, input_hash, input_hash_with_far};
use engine_scene::{SceneDocument, World};
use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainFarBuilder, TerrainLayer};

#[test]
fn navigation_uses_the_same_full_heights_in_all_terrain_modes() {
    let document = SceneDocument::parse(
        "nav.rvescene",
        r#"
[navigation]
[[assets]]
path='/ground.rveterrain'
[[objects]]
id='camera'
[objects.camera]
[[objects]]
id='ground'
static=true
[objects.terrain]
terrain='/ground.rveterrain'
"#,
    )
    .unwrap();
    let world = World::from_document(&document).unwrap();
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
    desc.chunks
        .extend([ChunkCoord::new(-1, 0), ChunkCoord::new(0, 0)]);
    let mut terrain = Terrain::new(desc).unwrap();
    let full = |terrain: &Terrain| {
        input_hash(NavInputs {
            world: &world,
            models: &[],
            terrain: &|_| Some(terrain),
        })
        .unwrap()
    };
    let flat = full(&terrain);
    // This vertex is between the samples of the far grid.
    terrain.set_height_q(-5, 3, 17).unwrap();
    let mut builder = TerrainFarBuilder::new(terrain.desc());
    for (_, chunk) in terrain.chunks() {
        builder.add(chunk, 100).unwrap();
    }
    let far = builder.finish().unwrap();
    let streamed = input_hash_with_far(
        NavInputs {
            world: &world,
            models: &[],
            terrain: &|_| None,
        },
        &|_| Some(&far),
    )
    .unwrap();
    assert_ne!(flat, streamed);
    assert_eq!(full(&terrain), streamed);
    assert_eq!(
        streamed,
        [
            127, 47, 59, 172, 165, 116, 200, 131, 243, 120, 63, 111, 205, 176, 246, 123, 127, 251,
            174, 204, 56, 215, 211, 159, 245, 204, 255, 13, 113, 25, 228, 236
        ]
    );
}
