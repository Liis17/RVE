use engine_files::VirtualPath;
use engine_terrain::{
    CHUNK_HEADER_LEN, CHUNK_UNCOMPRESSED_LEN, ChunkCoord, FoliageCell, TerrainChunk, TerrainDesc,
    TerrainError,
};
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2")
}

#[test]
fn v2_fixture_decodes_manifest_height_weights_and_foliage() {
    let root = fixture_root();
    let manifest_path = VirtualPath::parse("world.rveterrain").unwrap();
    let manifest_text = fs::read_to_string(root.join("world.rveterrain")).unwrap();
    let desc = TerrainDesc::from_toml(&manifest_text).unwrap();
    let coord = ChunkCoord::new(-1, 2);
    assert_eq!(desc.chunks, [coord]);

    let chunk_path = TerrainDesc::chunk_path(&manifest_path, coord).unwrap();
    let encoded = fs::read(root.join(chunk_path.as_str())).unwrap();
    let chunk = TerrainChunk::decode(&encoded, coord).unwrap();
    assert_eq!(chunk.base(), 1_000);
    assert_eq!(chunk.height_q(0, 0), Some(1_000));
    assert_eq!(chunk.height_q(4, 5), Some(1_014));
    assert_eq!(chunk.height_q(256, 256), Some(1_768));
    assert_eq!(chunk.layer_weight(4, 5, 2), Some(191));
    assert_eq!(chunk.layer_weight(4, 5, 4), Some(64));
    assert_eq!(chunk.layer_weight(4, 5, 5), Some(0));
    assert_eq!(
        chunk.foliage_at(3, 7),
        Some(FoliageCell {
            type_id: 7,
            density: 123
        })
    );
    assert_eq!(chunk.foliage_at(0, 0), Some(FoliageCell::EMPTY));
    let reencoded = chunk.encode().unwrap();
    assert_eq!(&reencoded[..CHUNK_HEADER_LEN], &encoded[..CHUNK_HEADER_LEN]);
    let expected_payload =
        zstd::stream::decode_all(Cursor::new(&encoded[CHUNK_HEADER_LEN..])).unwrap();
    let actual_payload =
        zstd::stream::decode_all(Cursor::new(&reencoded[CHUNK_HEADER_LEN..])).unwrap();
    assert_eq!(actual_payload, expected_payload);
}

#[test]
fn chunk_encoding_round_trips_with_the_palette_prefix_and_map_order() {
    let mut chunk = TerrainChunk::new(ChunkCoord::new(-4, 5), 2).unwrap();
    let mut heights = vec![i64::from(i32::MIN); 257 * 257];
    heights[256 * 257 + 256] = i64::from(i32::MIN) + 7;
    chunk.replace_heights_q(&heights).unwrap();
    chunk.set_layer_weight(8, 9, 4, 90).unwrap();
    chunk
        .set_foliage(
            11,
            12,
            FoliageCell {
                type_id: 7,
                density: 200,
            },
        )
        .unwrap();

    let encoded = chunk.encode().unwrap();
    assert_eq!(
        u32::from_le_bytes(encoded[18..22].try_into().unwrap()) as usize,
        CHUNK_UNCOMPRESSED_LEN
    );
    assert_eq!(CHUNK_UNCOMPRESSED_LEN, 791_570);
    let decoded = TerrainChunk::decode(&encoded, chunk.coord()).unwrap();
    assert_eq!(decoded, chunk);

    let payload = zstd::stream::decode_all(Cursor::new(&encoded[CHUNK_HEADER_LEN..])).unwrap();
    assert_eq!(payload.len(), 791_570);
    assert_eq!(&payload[..8], &[2, 4, 255, 255, 255, 255, 255, 255]);
    let height_offset = 8;
    let weight_map_0_offset = height_offset + 257 * 257 * 2;
    let weight_map_1_offset = weight_map_0_offset + 257 * 257 * 4;
    let vertex_index = 9 * 257 + 8;
    assert_eq!(
        &payload
            [weight_map_0_offset + vertex_index * 4..weight_map_0_offset + vertex_index * 4 + 4],
        &[165, 90, 0, 0]
    );
    assert_eq!(
        &payload
            [weight_map_1_offset + vertex_index * 4..weight_map_1_offset + vertex_index * 4 + 4],
        &[0, 0, 0, 0]
    );
}

#[test]
fn decoder_rejects_invalid_magic_version_length_truncation_tail_and_coordinate() {
    let chunk = TerrainChunk::new(ChunkCoord::new(3, -2), 0).unwrap();
    let encoded = chunk.encode().unwrap();

    let mut wrong_magic = encoded.clone();
    wrong_magic[0] = b'X';
    assert!(matches!(
        TerrainChunk::decode(&wrong_magic, chunk.coord()),
        Err(TerrainError::InvalidChunkFile(_))
    ));

    let mut future_version = encoded.clone();
    future_version[4..6].copy_from_slice(&2_u16.to_le_bytes());
    assert_eq!(
        TerrainChunk::decode(&future_version, chunk.coord()),
        Err(TerrainError::UnsupportedVersion(2))
    );

    let mut wrong_length = encoded.clone();
    wrong_length[18..22].copy_from_slice(&791_569_u32.to_le_bytes());
    assert_eq!(
        TerrainChunk::decode(&wrong_length, chunk.coord()),
        Err(TerrainError::InvalidChunkLength)
    );
    assert_eq!(
        TerrainChunk::decode(&encoded[..5], chunk.coord()),
        Err(TerrainError::InvalidChunkLength)
    );
    assert!(TerrainChunk::decode(&encoded[..encoded.len() - 1], chunk.coord()).is_err());

    let mut tail = encoded.clone();
    tail.push(0);
    assert!(matches!(
        TerrainChunk::decode(&tail, chunk.coord()),
        Err(TerrainError::InvalidChunkFile(_))
    ));
    assert_eq!(
        TerrainChunk::decode(&encoded, ChunkCoord::new(3, -1)),
        Err(TerrainError::CoordMismatch {
            expected: ChunkCoord::new(3, -1),
            actual: chunk.coord(),
        })
    );
}

#[test]
fn decoder_rejects_a_valid_frame_with_the_wrong_decoded_length() {
    let chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 1).unwrap();
    let encoded = chunk.encode().unwrap();
    let short_payload = vec![0; CHUNK_UNCOMPRESSED_LEN - 1];
    let compressed = zstd::stream::encode_all(Cursor::new(short_payload), 3).unwrap();
    let mut wrong_frame = encoded[..CHUNK_HEADER_LEN].to_vec();
    wrong_frame.extend_from_slice(&compressed);

    assert_eq!(
        TerrainChunk::decode(&wrong_frame, chunk.coord()),
        Err(TerrainError::InvalidChunkLength)
    );
}

#[test]
fn generated_fixture_description_uses_stable_layer_ids() {
    let manifest = fs::read_to_string(fixture_root().join("world.rveterrain")).unwrap();
    let desc = TerrainDesc::from_toml(&manifest).unwrap();
    assert_eq!(desc.layer(2).unwrap().name, "Grass");
    assert_eq!(desc.layer(4).unwrap().name, "Rock");
    assert_eq!(desc.to_toml().unwrap(), manifest);
}
