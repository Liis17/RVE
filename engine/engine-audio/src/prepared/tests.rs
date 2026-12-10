use super::*;
use std::collections::BTreeSet;
use std::io::Cursor;
use std::sync::atomic::AtomicBool;

// ffmpeg `-f lavfi -i 'aevalsrc=0.4*sin(2*PI*440*t)+if(eq(n\,5000)\,0.5\,0):s=22050:d=1'`
// `-map_metadata -1 -c:a libvorbis -q:a 5`.
const OGG_FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/prepared_modes.ogg");

fn wav(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
    let block_align = channels * bits / 8;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&format.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

fn live() -> AtomicBool {
    AtomicBool::new(false)
}

fn append_bits(bytes: &mut Vec<u8>, position: &mut usize, value: u32, count: u32) {
    for bit in 0..count {
        if (*position).is_multiple_of(8) {
            bytes.push(0);
        }
        if value & (1 << bit) != 0 {
            let byte = bytes.last_mut().unwrap();
            *byte |= 1 << (*position % 8);
        }
        *position += 1;
    }
}

fn setup_with_huge_lookup() -> Vec<u8> {
    let mut bytes = vec![5];
    bytes.extend_from_slice(b"vorbis");
    let mut position = 0;
    append_bits(&mut bytes, &mut position, 0, 8); // один кодбук
    append_bits(&mut bytes, &mut position, 0x56_43_42, 24);
    append_bits(&mut bytes, &mut position, u32::from(u16::MAX), 16);
    append_bits(&mut bytes, &mut position, 0x00ff_ffff, 24);
    append_bits(&mut bytes, &mut position, 1, 1); // упорядоченные длины
    append_bits(&mut bytes, &mut position, 0, 5); // длина кода 1
    append_bits(&mut bytes, &mut position, 0x00ff_ffff, 24); // заполнить все записи
    append_bits(&mut bytes, &mut position, 2, 4); // lookup type 2
    append_bits(&mut bytes, &mut position, 0, 32);
    append_bits(&mut bytes, &mut position, 0, 32);
    append_bits(&mut bytes, &mut position, 0, 4); // множитель в 1 бит
    append_bits(&mut bytes, &mut position, 0, 1);
    bytes
}

fn source_packets(bytes: &[u8]) -> Vec<ogg::Packet> {
    let mut reader = PacketReader::new(Cursor::new(bytes));
    std::iter::from_fn(|| reader.read_packet().unwrap()).collect()
}

fn rewrite_packets(packets: Vec<ogg::Packet>, change: impl FnMut(usize, &mut Vec<u8>)) -> Vec<u8> {
    let mut change = change;
    let mut output = Vec::new();
    {
        let mut writer = ogg::PacketWriter::new(&mut output);
        for (index, packet) in packets.into_iter().enumerate() {
            let serial = packet.stream_serial();
            let last_in_stream = packet.last_in_stream();
            let last_in_page = packet.last_in_page();
            let granule = packet.absgp_page();
            let mut data = packet.data;
            change(index, &mut data);
            let end = if last_in_stream {
                ogg::PacketWriteEndInfo::EndStream
            } else if last_in_page {
                ogg::PacketWriteEndInfo::EndPage
            } else {
                ogg::PacketWriteEndInfo::NormalPacket
            };
            writer
                .write_packet(data.into_boxed_slice(), serial, end, granule)
                .unwrap();
        }
    }
    output
}

fn has_continued_page(bytes: &[u8]) -> bool {
    let mut position = 0;
    while position + 27 <= bytes.len() {
        if &bytes[position..position + 4] != b"OggS" {
            return false;
        }
        if bytes[position + 5] & 1 != 0 {
            return true;
        }
        let segments = usize::from(bytes[position + 26]);
        let table = position + 27;
        let body = table + segments;
        if body > bytes.len() {
            return false;
        }
        let page_bytes = bytes[table..body]
            .iter()
            .map(|&length| usize::from(length))
            .sum::<usize>();
        position = body + page_bytes;
    }
    false
}

fn assert_seeks_match(source: &[u8], expected: &Clip) {
    let encoded = encode("ogg", source).unwrap();
    let mut reader = PreparedAudioReader::new(&encoded).unwrap();
    let mut positions = BTreeSet::new();
    for index in 0..reader.container.packet_count {
        let start = reader.index_entry(index).unwrap().frame_start;
        let begin = start.saturating_sub(3);
        let end = (start + 3).min(reader.frames().saturating_sub(1));
        for frame in begin..=end {
            positions.insert(frame);
        }
    }
    for frame in positions {
        reader.seek(frame).unwrap();
        let samples = reader.read_frames(1).unwrap();
        let start = frame as usize * usize::from(expected.channels);
        let end = start + usize::from(expected.channels);
        assert_eq!(
            samples,
            expected.samples[start..end],
            "seek на кадр {frame}"
        );
    }
    reader.seek(reader.frames()).unwrap();
    assert!(reader.read_frames(1).unwrap().is_empty());
    reader.seek(0).unwrap();
    let first = reader.read_frames(64).unwrap();
    assert_eq!(
        first,
        expected.samples[..first.len()],
        "перемотка в начало после конца клипа"
    );
}

#[test]
fn wav_pcm_8_16_24_32_and_float_roundtrip_exactly() {
    let sources = [
        wav(1, 1, 8_000, 8, &[0, 128, 255, 37]),
        wav(1, 1, 8_000, 16, &[0, 0, 0, 64, 0, 128, 255, 127]),
        wav(1, 1, 8_000, 24, &[0, 0, 128, 255, 255, 127]),
        wav(
            1,
            1,
            8_000,
            32,
            &[0, 0, 0, 128, 0, 0, 0, 64, 255, 255, 255, 127],
        ),
        wav(3, 1, 8_000, 32, &[0, 0, 128, 62, 0, 0, 0, 191]),
    ];
    for source in sources {
        let expected = decode::decode_wav(&source).unwrap();
        let encoded = encode("WAV", &source).unwrap();
        assert!(encoded.starts_with(MAGIC));
        let actual = decode::decode("wav", &encoded, &live()).unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn pcm_reader_seeks_to_each_frame() {
    let source = wav(
        1,
        2,
        8_000,
        16,
        &[0, 0, 0, 64, 0, 128, 0, 192, 255, 127, 0, 128],
    );
    let expected = decode::decode_wav(&source).unwrap();
    let encoded = encode("wav", &source).unwrap();
    let mut reader = PreparedAudioReader::new(&encoded).unwrap();
    for frame in 0..reader.frames() {
        reader.seek(frame).unwrap();
        let start = frame as usize * usize::from(expected.channels);
        let end = start + usize::from(expected.channels);
        assert_eq!(reader.read_frames(1).unwrap(), expected.samples[start..end]);
    }
}

#[test]
fn out_of_range_pcm_seek_keeps_the_previous_position() {
    let source = wav(1, 1, 8_000, 16, &[0, 0, 0, 64, 0, 128]);
    let expected = decode::decode_wav(&source).unwrap();
    let encoded = encode("wav", &source).unwrap();
    let mut reader = PreparedAudioReader::new(&encoded).unwrap();
    reader.seek(1).unwrap();
    assert!(reader.seek(4).is_err());
    assert_eq!(reader.read_frames(1).unwrap(), expected.samples[1..2]);
}

#[test]
fn ogg_roundtrip_matches_the_existing_lewton_path_and_keeps_both_window_sizes() {
    let expected = decode::decode_ogg(OGG_FIXTURE, &live()).unwrap();
    let encoded = encode("ogg", OGG_FIXTURE).unwrap();
    let actual = decode::decode("WAV", &encoded, &live()).unwrap();
    assert_eq!(actual, expected);

    let mut packets = PacketReader::new(Cursor::new(OGG_FIXTURE));
    let ident_packet = packets.read_packet().unwrap().unwrap();
    let ident = header::read_header_ident(&ident_packet.data).unwrap();
    let comment = packets.read_packet().unwrap().unwrap();
    validate_comment_header(&comment.data).unwrap();
    let setup_packet = packets.read_packet().unwrap().unwrap();
    let setup = header::read_header_setup(
        &setup_packet.data,
        ident.audio_channels,
        (ident.blocksize_0, ident.blocksize_1),
    )
    .unwrap();
    assert_ne!(ident.blocksize_0, ident.blocksize_1);
    let counts: BTreeSet<_> = std::iter::from_fn(|| packets.read_packet().unwrap())
        .map(|packet| audio::get_decoded_sample_count(&ident, &setup, &packet.data).unwrap())
        .collect();
    assert!(
        counts.len() >= 2,
        "пакеты используют оба размера окна: {counts:?}"
    );
}

#[test]
fn stereo_prepared_limit_counts_samples_in_both_channels() {
    let frames = (MAX_CLIP_SAMPLES / 2 + 1) as u64;
    let samples = frames * 2;
    assert!(matches!(
        checked_sample_count(frames, 2),
        Err(DecodeError::TooLarge { samples: actual }) if actual == samples
    ));

    let mut header = vec![0; HEADER_BYTES];
    header[..8].copy_from_slice(MAGIC);
    header[8..12].copy_from_slice(&PREPARED_AUDIO_VERSION.to_le_bytes());
    header[12] = CODEC_PCM_I16;
    header[13] = 2;
    header[16..20].copy_from_slice(&48_000u32.to_le_bytes());
    header[20..28].copy_from_slice(&frames.to_le_bytes());
    assert!(matches!(
        parse_prepared_header(&header, HEADER_BYTES as u64),
        Err(DecodeError::TooLarge { samples: actual }) if actual == samples
    ));
}

#[test]
fn seeking_each_packet_boundary_matches_full_decode_and_resets_after_eof() {
    let expected = decode::decode_ogg(OGG_FIXTURE, &live()).unwrap();
    assert_seeks_match(OGG_FIXTURE, &expected);
}

#[test]
fn continued_ogg_packets_decode_and_seek_exactly() {
    let mut packets = source_packets(OGG_FIXTURE);
    let continued = rewrite_packets(packets.split_off(0), |index, data| {
        if index == 3 {
            data.resize(data.len() + 70_000, 0);
        }
    });
    assert!(has_continued_page(&continued));
    let expected = decode::decode_ogg(&continued, &live()).unwrap();
    assert_seeks_match(&continued, &expected);
}

#[test]
fn chained_multiplexed_and_unsupported_channel_ogg_are_rejected() {
    let mut chained = OGG_FIXTURE.to_vec();
    chained.extend_from_slice(OGG_FIXTURE);
    assert!(encode("ogg", &chained).is_err());

    let first_ident = source_packets(OGG_FIXTURE).remove(0).data;
    let mut multiplexed = Vec::new();
    {
        let mut writer = ogg::PacketWriter::new(&mut multiplexed);
        writer
            .write_packet(
                first_ident.clone().into_boxed_slice(),
                10,
                ogg::PacketWriteEndInfo::EndPage,
                0,
            )
            .unwrap();
        writer
            .write_packet(
                first_ident.into_boxed_slice(),
                20,
                ogg::PacketWriteEndInfo::EndPage,
                0,
            )
            .unwrap();
    }
    assert!(encode("ogg", &multiplexed).is_err());

    let packets = source_packets(OGG_FIXTURE);
    let wrong_channels = rewrite_packets(packets, |index, data| {
        if index == 0 {
            data[11] = 3;
        }
    });
    assert!(matches!(
        encode("ogg", &wrong_channels),
        Err(DecodeError::Unsupported(_))
    ));
}

#[test]
fn oversized_vorbis_codebook_is_rejected_before_lewton_allocates_its_table() {
    let setup = setup_with_huge_lookup();
    assert!(preflight_vorbis_setup(&setup).is_err());

    let source = rewrite_packets(source_packets(OGG_FIXTURE), |index, data| {
        if index == 2 {
            *data = setup.clone();
        }
    });
    let result = catch_unwind(AssertUnwindSafe(|| encode("ogg", &source)));
    assert!(result.is_ok(), "огромный lookup вызвал panic");
    assert!(result.unwrap().is_err());
}

#[test]
fn envelope_quantizes_silence_and_tone_to_half_decibels() {
    let mut samples = vec![0.5f32; 80];
    samples.extend([0.0f32; 80]);
    let source: Vec<u8> = samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    let clip = decode::decode_wav(&wav(3, 1, 8_000, 32, &source)).unwrap();
    assert_eq!(clip.envelope, [243, 0]);

    let encoded = encode("wav", &wav(3, 1, 8_000, 32, &source)).unwrap();
    let decoded = decode::decode("wav", &encoded, &live()).unwrap();
    assert_eq!(decoded.envelope, [243, 0]);
    assert_eq!(decoded.bytes(), decoded.samples.len() * 4 + 2);
}

#[test]
fn damaged_and_oversized_prepared_files_fail_without_panicking() {
    let source = wav(1, 1, 8_000, 16, &[0, 0, 255, 127]);
    let prepared = encode("wav", &source).unwrap();
    for cut in [0, 7, 8, 63, 64, prepared.len() - 1] {
        assert!(decode::decode("wav", &prepared[..cut], &live()).is_err());
    }

    let mut foreign_version = prepared.clone();
    foreign_version[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        decode::decode("wav", &foreign_version, &live()),
        Err(DecodeError::Unsupported(_))
    ));

    let mut trailing = prepared.clone();
    trailing.push(0);
    assert!(decode::decode("wav", &trailing, &live()).is_err());

    for (offset, value) in [
        (20, u64::MAX.to_le_bytes().to_vec()),
        (28, u64::MAX.to_le_bytes().to_vec()),
        (36, u32::MAX.to_le_bytes().to_vec()),
        (40, u32::MAX.to_le_bytes().to_vec()),
        (44, u64::MAX.to_le_bytes().to_vec()),
        (52, u32::MAX.to_le_bytes().to_vec()),
    ] {
        let mut damaged = prepared.clone();
        damaged[offset..offset + value.len()].copy_from_slice(&value);
        let result = catch_unwind(AssertUnwindSafe(|| {
            decode::decode("wav", &damaged, &live())
        }));
        assert!(
            result.is_ok(),
            "повреждение поля с offset={offset} вызвало panic"
        );
        assert!(result.unwrap().is_err(), "offset={offset}");
    }
}
