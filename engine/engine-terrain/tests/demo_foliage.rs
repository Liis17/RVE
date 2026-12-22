use engine_terrain::{FoliageCell, GridRect, Terrain, TerrainChunk, TerrainDesc};
use std::{fs, path::PathBuf};

fn load_demo() -> (PathBuf, Terrain) {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo-game/Assets/terrain");
    let desc = TerrainDesc::from_toml(&fs::read_to_string(root.join("hills.rveterrain")).unwrap())
        .unwrap();
    let chunks = desc
        .chunks
        .iter()
        .map(|coord| {
            TerrainChunk::decode(
                &fs::read(root.join(format!("hills.chunks/c_{}_{}.rvetchunk", coord.x, coord.z)))
                    .unwrap(),
                *coord,
            )
            .unwrap()
        })
        .collect();
    (root, Terrain::from_parts(desc, chunks).unwrap())
}

fn populate(terrain: &mut Terrain) {
    let cells = (0..512 * 512)
        .map(|index| {
            let x = index % 512;
            let z = index / 512;
            let normal = terrain
                .normal_at((x as f64 + 0.5) * 0.25, (z as f64 + 0.5) * 0.25)
                .unwrap();
            if normal.y < 0.9 {
                return FoliageCell::EMPTY;
            }
            let hash = (x as u32).wrapping_mul(73856093) ^ (z as u32).wrapping_mul(19349663);
            if hash.is_multiple_of(97) {
                FoliageCell {
                    type_id: 1,
                    density: 255,
                }
            } else {
                FoliageCell {
                    type_id: 0,
                    density: 210,
                }
            }
        })
        .collect::<Vec<_>>();
    terrain
        .write_foliage(GridRect::new(0, 0, 512, 512), &cells)
        .unwrap();
}

#[test]
#[ignore = "regenerates checked-in demo foliage maps"]
fn generate_demo_foliage() {
    let (root, mut terrain) = load_demo();
    populate(&mut terrain);
    for (coord, chunk) in terrain.chunks() {
        fs::write(
            root.join(format!("hills.chunks/c_{}_{}.rvetchunk", coord.x, coord.z)),
            chunk.encode().unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn demo_foliage_is_deterministic_on_gentle_slopes_and_below_budget() {
    let (_, terrain) = load_demo();
    let mut expected = terrain.clone();
    populate(&mut expected);
    let mut counts = [0_u32; 2];
    for (coord, chunk) in terrain.chunks() {
        let other = expected.chunks().find(|(c, _)| *c == coord).unwrap().1;
        for z in 0..256 {
            for x in 0..256 {
                let cell = chunk.foliage_at(x, z).unwrap();
                assert_eq!(cell, other.foliage_at(x, z).unwrap());
                if cell.type_id != 255 {
                    counts[cell.type_id as usize] += 1;
                }
            }
        }
    }
    assert!(counts[0] > 100_000);
    assert!(counts[1] > 1_000 && counts[1] < counts[0] / 50);
    // At 0.25m spacing even rounding every occupied cell up stays below the candidate budget.
    assert!(counts.iter().all(|count| *count < 1_048_576));
}
