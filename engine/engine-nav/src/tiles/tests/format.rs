use super::*;

fn fixture() -> Vec<u8> {
    Scene::default()
        .floor([-60.0, 60.0], [-10.0, 10.0], 1.0)
        .block([-3.0, 0.0, -11.0], [3.0, 4.0, 4.0])
        .bake(config())
        .unwrap()
}

fn verify(bytes: &[u8]) -> Result<bool, NavFormatError> {
    verify_nav_file(&mut Cursor::new(bytes), Some([7; 32]), &|| false)
}

/// Пересчитывает хеши индекса и заголовка: проверка доходит до содержимого.
fn reseal(bytes: &mut [u8]) {
    let index = NavHeader::SIZE - 116..NavHeader::SIZE;
    let offset = u64::from_le_bytes(bytes[index.start - 16..index.start - 8].try_into().unwrap());
    let hash = blake3::hash(&bytes[offset as usize..]);
    bytes[index.start..index.start + 32].copy_from_slice(hash.as_bytes());
    let end = NavHeader::SIZE - 32;
    let hash = blake3::hash(&bytes[..end]);
    bytes[end..NavHeader::SIZE].copy_from_slice(hash.as_bytes());
}

fn index_start(bytes: &[u8]) -> usize {
    NavHeader::parse(bytes).unwrap().index_range().start as usize
}

#[test]
fn bake_is_deterministic_and_verifies() {
    let bytes = fixture();
    assert_eq!(bytes, fixture());
    assert_eq!(verify(&bytes), Ok(true));
    assert_eq!(
        verify_nav_revision(&mut Cursor::new(&bytes), [7; 32], &|| false),
        Ok(Some((bytes.len() as u64, *blake3::hash(&bytes).as_bytes())))
    );
    assert_eq!(
        verify_nav_revision(&mut Cursor::new(&bytes), [8; 32], &|| false),
        Ok(None)
    );
    let mut corrupted = bytes.clone();
    corrupted[NavHeader::SIZE] ^= 1;
    assert_eq!(
        verify_nav_revision(&mut Cursor::new(corrupted), [7; 32], &|| false),
        Err(NavFormatError::Corrupted)
    );
    let mut resealed = bytes.clone();
    reseal(&mut resealed);
    assert_eq!(resealed, bytes);
    assert_eq!(
        verify_nav_file(&mut Cursor::new(&bytes), Some([8; 32]), &|| false),
        Ok(false)
    );
    assert_eq!(
        verify_nav_file(&mut Cursor::new(&bytes), None, &|| true),
        Err(NavFormatError::Cancelled)
    );
}

#[test]
fn every_part_of_the_file_is_covered_by_a_checksum() {
    let bytes = fixture();
    for step in 0..400 {
        let mut broken = bytes.clone();
        broken[step * bytes.len() / 400] ^= 0x10;
        assert!(
            verify(&broken).is_err(),
            "byte {}",
            step * bytes.len() / 400
        );
    }
}

#[test]
fn old_foreign_truncated_and_extended_files_are_rejected() {
    let bytes = fixture();
    let mut old = bytes[..140].to_vec();
    old[8..10].copy_from_slice(&1_u16.to_le_bytes());
    assert_eq!(verify(&old), Err(NavFormatError::UnsupportedVersion));
    assert_eq!(
        verify(b"not a mesh, just text"),
        Err(NavFormatError::InvalidMagic)
    );
    for len in [0, 9, 200, 1000, bytes.len() / 2, bytes.len() - 1] {
        assert_eq!(
            verify(&bytes[..len]),
            Err(NavFormatError::Truncated),
            "{len}"
        );
    }
    let mut long = bytes;
    long.push(0);
    assert_eq!(verify(&long), Err(NavFormatError::TrailingBytes));
}

#[test]
fn index_fields_are_checked_even_with_valid_checksums() {
    let bytes = fixture();
    let start = index_start(&bytes);
    let counts: Vec<usize> = (0..5)
        .map(|index| {
            let at = start + index * 4;
            u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
        })
        .collect();
    let [tiles, components, entries, links, _] = counts[..] else {
        panic!("five counts");
    };
    let tile = start + 20;
    let component = tile + tiles * 112;
    let entry = component + components * 16;
    let link = entry + entries * 12;
    let edits: [(&str, usize, &[u8]); 13] = [
        ("tile count", start, &u32::MAX.to_le_bytes()),
        ("cost count", start + 16, &u32::MAX.to_le_bytes()),
        ("tile order", tile, &i64::MAX.to_le_bytes()),
        ("base height", tile + 16, &f64::NAN.to_le_bytes()),
        ("section length", tile + 32, &u32::MAX.to_le_bytes()),
        ("overlapping section", tile + 32, &1_u32.to_le_bytes()),
        ("tile polygons", tile + 104, &0_u32.to_le_bytes()),
        ("tile components", tile + 108, &7_u32.to_le_bytes()),
        ("island", component, &u32::MAX.to_le_bytes()),
        ("component entries", component + 12, &u32::MAX.to_le_bytes()),
        ("entry side", entry, &4_u16.to_le_bytes()),
        ("entry range", entry + 4, &300_u16.to_le_bytes()),
        ("link entry", link, &u32::MAX.to_le_bytes()),
    ];
    assert!(links > 0);
    for (name, at, value) in edits {
        let mut broken = bytes.clone();
        broken[at..at + value.len()].copy_from_slice(value);
        reseal(&mut broken);
        assert!(
            matches!(
                verify(&broken),
                Err(NavFormatError::InvalidIndex
                    | NavFormatError::Truncated
                    | NavFormatError::BudgetExceeded)
            ),
            "{name}: {:?}",
            verify(&broken)
        );
    }
}

#[test]
fn tile_fields_are_checked_before_use() {
    let bytes = fixture();
    let file = NavFile::read(&mut Cursor::new(&bytes)).unwrap();
    // Плитка со стеной: в ней есть и порталы, и входы.
    let number = (0..file.index.tiles.len())
        .max_by_key(|&tile| file.index.tiles[tile].polys)
        .unwrap();
    let range = file.index.tiles[number].nav.range();
    let tile = &bytes[range.start as usize..range.end as usize];
    let decode =
        |bytes: &[u8]| super::super::format::decode_tile(bytes, &file.index, number as u32);
    let good = decode(tile).unwrap();
    assert!(!good.portals.is_empty() && !good.edges.is_empty());
    let polys = 16 + good.components.len() * 8;
    let portals = polys + good.polys.len() * 24;
    let edges = portals + good.portals.len() * 16;
    let hops = edges + good.edges.len() * 12;
    let edits: [(&str, usize, &[u8]); 10] = [
        ("portal count", 8, &u32::MAX.to_le_bytes()),
        ("component polygons", 16, &u32::MAX.to_le_bytes()),
        ("polygon size", polys + 4, &0_u16.to_le_bytes()),
        ("polygon outside", polys + 4, &999_u16.to_le_bytes()),
        ("polygon height", polys + 8, &f32::NAN.to_le_bytes()),
        ("portal polygon", portals, &u32::MAX.to_le_bytes()),
        ("portal range", portals + 14, &999_u16.to_le_bytes()),
        ("edge polygon", edges + 4, &u32::MAX.to_le_bytes()),
        ("edge order", edges, &u32::MAX.to_le_bytes()),
        ("hop", hops, &60_000_u16.to_le_bytes()),
    ];
    for (name, at, value) in edits {
        let mut broken = tile.to_vec();
        broken[at..at + value.len()].copy_from_slice(value);
        assert!(decode(&broken).is_err(), "{name}");
    }
    assert_eq!(
        decode(&tile[..tile.len() - 2]),
        Err(NavFormatError::Truncated)
    );
}
