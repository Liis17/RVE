use super::*;
use crate::decode::{Clip, decode_ogg, decode_wav};
use std::sync::Mutex;

const OGG_FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/tone_mono_22050.ogg");
/// Стерео Ogg из трёх аудиостраниц: обрыв можно поставить на границе страницы после первого долива.
const PAGED_OGG_FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/tone_stereo_22050_2s.ogg");
const CONTINUED_OGG_FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/prepared_modes.ogg");

struct SpecOgg {
    samples: Vec<f32>,
    sample_rate: u32,
    channels: u16,
    raw_frames: u64,
    first_page_frames: u64,
    first_page_granule: u64,
    first_page_is_final: bool,
    final_granule: u64,
}

fn decode_ogg_per_vorbis_spec(bytes: &[u8]) -> SpecOgg {
    let mut packets = ogg::PacketReader::new(std::io::Cursor::new(bytes));
    let ident_packet = packets.read_packet().unwrap().unwrap();
    let ident = lewton::header::read_header_ident(&ident_packet.data).unwrap();
    let _comment = packets.read_packet().unwrap().unwrap();
    let setup_packet = packets.read_packet().unwrap().unwrap();
    let setup = lewton::header::read_header_setup(
        &setup_packet.data,
        ident.audio_channels,
        (ident.blocksize_0, ident.blocksize_1),
    )
    .unwrap();
    let channels = u16::from(ident.audio_channels);
    let mut previous = lewton::audio::PreviousWindowRight::new();
    let mut samples = Vec::new();
    let mut raw_frames = 0u64;
    let mut first_page_frames = 0u64;
    let mut first_page = None;
    let mut final_granule = None;
    while let Some(packet) = packets.read_packet().unwrap() {
        let decoded = lewton::audio::read_audio_packet_generic::<Vec<Vec<f32>>>(
            &ident,
            &setup,
            &packet.data,
            &mut previous,
        )
        .unwrap();
        let packet_frames = decoded.first().map_or(0, Vec::len) as u64;
        for frame in 0..packet_frames as usize {
            for channel in &decoded {
                samples.push(channel[frame]);
            }
        }
        raw_frames += packet_frames;
        if first_page.is_none() {
            first_page_frames += packet_frames;
            if packet.last_in_page() {
                first_page = Some((packet.absgp_page(), packet.last_in_stream()));
            }
        }
        if packet.last_in_stream() {
            final_granule = Some(packet.absgp_page());
        }
    }
    let (first_page_granule, first_page_is_final) = first_page.unwrap();
    let final_granule = final_granule.unwrap();
    let (start, end) = if first_page_is_final {
        (0, final_granule)
    } else if first_page_granule <= first_page_frames {
        let start = first_page_frames - first_page_granule;
        (start, final_granule + start)
    } else {
        (0, final_granule - (first_page_granule - first_page_frames))
    };
    samples.truncate(end as usize * usize::from(channels));
    samples.drain(..start as usize * usize::from(channels));
    SpecOgg {
        samples,
        sample_rate: ident.audio_sample_rate,
        channels,
        raw_frames,
        first_page_frames,
        first_page_granule,
        first_page_is_final,
        final_granule,
    }
}

/// Источник в памяти; `fail_after` ломает чтения начиная с указанного номера, `reads` считает их.
struct Memory {
    bytes: Arc<Vec<u8>>,
    reads: Arc<Mutex<Vec<Range<u64>>>>,
    fail_after: Option<usize>,
}

impl ByteSource for Memory {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read(&mut self, range: Range<u64>) -> Result<Vec<u8>, String> {
        let mut reads = self.reads.lock().unwrap();
        if self.fail_after.is_some_and(|limit| reads.len() >= limit) {
            return Err("диск недоступен".into());
        }
        reads.push(range.clone());
        Ok(self.bytes[range.start as usize..range.end as usize].to_vec())
    }
}

fn memory(bytes: Vec<u8>) -> Box<dyn ByteSource> {
    Box::new(Memory {
        bytes: Arc::new(bytes),
        reads: Arc::default(),
        fail_after: None,
    })
}

/// Файл с обрывом: заявляет `size` байт, а отдаёт только `data`. `stalls` первых чтений
/// возвращают пустой ответ, `max_read` ограничивает ответ одного чтения.
struct Truncated {
    size: u64,
    data: Vec<u8>,
    stalls: usize,
    max_read: u64,
}

impl ByteSource for Truncated {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&mut self, range: Range<u64>) -> Result<Vec<u8>, String> {
        if self.stalls > 0 {
            self.stalls -= 1;
            return Ok(Vec::new());
        }
        let available = self.data.len() as u64;
        let start = range.start.min(available);
        let end = range
            .end
            .min(available)
            .min(start.saturating_add(self.max_read));
        Ok(self.data[start as usize..end as usize].to_vec())
    }
}

fn truncated(size: usize, data: Vec<u8>) -> Box<dyn ByteSource> {
    Box::new(Truncated {
        size: size as u64,
        data,
        stalls: 0,
        max_read: u64::MAX,
    })
}

/// Концы Ogg-страниц: заголовок с таблицей сегментов и тело страницы.
fn ogg_page_ends(bytes: &[u8]) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        assert_eq!(&bytes[position..position + 4], b"OggS");
        let segments = usize::from(bytes[position + 26]);
        let body: usize = bytes[position + 27..position + 27 + segments]
            .iter()
            .map(|&length| usize::from(length))
            .sum();
        position += 27 + segments + body;
        ends.push(position);
    }
    ends
}

fn ogg_with_first_audio_page_granule(bytes: &[u8], granule: u64) -> Vec<u8> {
    let mut reader = ogg::PacketReader::new(std::io::Cursor::new(bytes));
    let packets: Vec<_> = std::iter::from_fn(|| reader.read_packet().unwrap()).collect();
    let mut output = Vec::new();
    let mut changed = false;
    {
        let mut writer = ogg::PacketWriter::new(&mut output);
        for (index, packet) in packets.into_iter().enumerate() {
            let serial = packet.stream_serial();
            let last_in_stream = packet.last_in_stream();
            let last_in_page = packet.last_in_page();
            let page_granule = if !changed && index >= 3 && last_in_page {
                changed = true;
                granule
            } else {
                packet.absgp_page()
            };
            let end = if last_in_stream {
                ogg::PacketWriteEndInfo::EndStream
            } else if last_in_page {
                ogg::PacketWriteEndInfo::EndPage
            } else {
                ogg::PacketWriteEndInfo::NormalPacket
            };
            writer
                .write_packet(packet.data.into_boxed_slice(), serial, end, page_granule)
                .unwrap();
        }
    }
    assert!(changed, "fixture has an audio page");
    output
}

#[test]
fn ogg_page_index_reads_headers_in_buffered_ranges() {
    let bytes = PAGED_OGG_FIXTURE;
    let reads = Arc::new(Mutex::new(Vec::new()));
    let mut source = Memory {
        bytes: Arc::new(bytes.to_vec()),
        reads: Arc::clone(&reads),
        fail_after: None,
    };

    scan_ogg_packet_locations(&mut source).unwrap();

    let reads = reads.lock().unwrap();
    assert!(reads.len() < ogg_page_ends(bytes).len());
    assert!(
        reads
            .iter()
            .all(|range| range.end - range.start <= READ_CHUNK_BYTES)
    );
    assert_eq!(reads.first().map(|range| range.start), Some(0));
}

fn assert_ogg_matches_spec(bytes: &[u8], frames: u64) {
    let reference = decode_ogg_per_vorbis_spec(bytes);
    assert_eq!(
        reference.samples.len() / usize::from(reference.channels),
        frames as usize
    );

    let decoded = decode_ogg(bytes, &AtomicBool::new(false)).unwrap();
    assert_eq!(decoded.frames() as u64, frames);
    assert_eq!(decoded.samples, reference.samples);

    let metadata = probe_metadata("music/granule.ogg", memory(bytes.to_vec())).unwrap();
    assert_eq!(metadata.frames, frames);
    assert_eq!(
        stream_from(bytes, "music/granule.ogg", 0, false),
        clip_frames(&decoded, decoded.frames())
    );
}

#[test]
fn vorbis_nonzero_initial_trim_keeps_the_final_granule_length() {
    let original = decode_ogg_per_vorbis_spec(PAGED_OGG_FIXTURE);
    assert!(!original.first_page_is_final);
    let trim = 128;
    let first_granule = original.first_page_frames - trim;
    let bytes = ogg_with_first_audio_page_granule(PAGED_OGG_FIXTURE, first_granule);
    let reference = decode_ogg_per_vorbis_spec(&bytes);

    assert_eq!(
        reference.first_page_frames - reference.first_page_granule,
        trim
    );
    assert_eq!(
        reference.samples.len() / usize::from(reference.channels),
        reference.final_granule as usize
    );
    assert_ogg_matches_spec(&bytes, reference.final_granule);
}

#[test]
fn vorbis_first_granule_after_page_output_is_a_valid_nonzero_start() {
    let original = decode_ogg_per_vorbis_spec(PAGED_OGG_FIXTURE);
    assert!(!original.first_page_is_final);
    let offset = 128;
    let first_granule = original.first_page_frames + offset;
    let bytes = ogg_with_first_audio_page_granule(PAGED_OGG_FIXTURE, first_granule);
    let reference = decode_ogg_per_vorbis_spec(&bytes);
    let frames = reference.final_granule - offset;

    assert_eq!(
        reference.first_page_granule - reference.first_page_frames,
        offset
    );
    assert_eq!(
        reference.samples.len() / usize::from(reference.channels),
        frames as usize
    );
    assert_ogg_matches_spec(&bytes, frames);
}

#[test]
fn opening_an_ogg_stream_indexes_packet_sizes_without_decoding_audio() {
    prepared::reset_vorbis_packet_decode_count();

    let stream = OggStream::open(memory(PAGED_OGG_FIXTURE.to_vec())).unwrap();

    assert_eq!(prepared::vorbis_packet_decode_count(), 0);
    drop(stream);
}

#[test]
fn stream_loop_seeks_an_open_ogg_without_reopening_the_source() {
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let open_count = Arc::clone(&opens);
    let open: OpenSource = Box::new(move |_path: &str| {
        open_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(memory(PAGED_OGG_FIXTURE.to_vec()))
    });
    let (jobs_tx, jobs_rx) = flume::unbounded();
    let (events_tx, events_rx) = flume::unbounded();
    let voice = VoiceId::from_raw(1).unwrap();
    jobs_tx
        .send(StreamJob::Open {
            playback_id: PlaybackId(1),
            voice,
            path: "music/tone.ogg".into(),
            looping: true,
            start_frame: 0,
        })
        .unwrap();
    jobs_tx
        .send(StreamJob::Seek {
            previous_playback_id: PlaybackId(1),
            playback_id: PlaybackId(2),
            voice,
            path: "music/tone.ogg".into(),
            start_frame: 20_000,
        })
        .unwrap();
    drop(jobs_tx);

    stream_loop(jobs_rx, events_tx, open, &AtomicBool::new(false));

    assert_eq!(opens.load(std::sync::atomic::Ordering::Relaxed), 1);
    let reference = decode_ogg_per_vorbis_spec(PAGED_OGG_FIXTURE);
    let mut events = events_rx.try_iter();
    let mut first = match events.next().unwrap() {
        StreamEvent::Ready {
            playback_id: PlaybackId(1),
            reader,
            ..
        } => reader,
        _ => panic!("ожидался Ready первой попытки"),
    };
    assert!(
        matches!(first.pull(), Pull::Frame(frame) if frame == [reference.samples[0], reference.samples[1]])
    );

    let mut sought = match events.next().unwrap() {
        StreamEvent::Ready {
            playback_id: PlaybackId(2),
            reader,
            ..
        } => reader,
        _ => panic!("ожидался Ready после Seek"),
    };
    let sample = 20_000 * usize::from(reference.channels);
    let expected = [reference.samples[sample], reference.samples[sample + 1]];
    assert!(matches!(sought.pull(), Pull::Frame(frame) if frame == expected));
    assert!(events.next().is_none());
}

#[test]
fn seek_survives_a_probe_ahead_of_it_after_the_old_reader_is_dropped() {
    let bytes = Arc::new(PAGED_OGG_FIXTURE.to_vec());
    let open_bytes = Arc::clone(&bytes);
    let open: OpenSource = Box::new(move |_path: &str| {
        Ok(Box::new(Memory {
            bytes: Arc::clone(&open_bytes),
            reads: Arc::default(),
            fail_after: None,
        }) as Box<dyn ByteSource>)
    });
    let (jobs_tx, jobs_rx) = flume::unbounded();
    let (events_tx, events_rx) = flume::unbounded();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let worker = std::thread::spawn(move || {
        stream_loop(jobs_rx, events_tx, open, &worker_cancel);
    });
    let voice = VoiceId::from_raw(1).unwrap();
    let path = "music/tone.ogg";
    jobs_tx
        .send(StreamJob::Open {
            playback_id: PlaybackId(1),
            voice,
            path: path.into(),
            looping: true,
            start_frame: 0,
        })
        .unwrap();
    let reader = match events_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        StreamEvent::Ready {
            playback_id: PlaybackId(1),
            reader,
            ..
        } => reader,
        _ => panic!("ожидался Ready исходного стрима"),
    };
    drop(reader);

    jobs_tx
        .send(StreamJob::Probe {
            playback_id: PlaybackId(2),
            voice: VoiceId::from_raw(2).unwrap(),
            path: path.into(),
        })
        .unwrap();
    jobs_tx
        .send(StreamJob::Seek {
            previous_playback_id: PlaybackId(1),
            playback_id: PlaybackId(3),
            voice,
            path: path.into(),
            start_frame: 20_000,
        })
        .unwrap();

    assert!(matches!(
        events_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        StreamEvent::Probed {
            playback_id: PlaybackId(2),
            ..
        }
    ));
    let mut sought = match events_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        StreamEvent::Ready {
            playback_id: PlaybackId(3),
            reader,
            ..
        } => reader,
        _ => panic!("ожидался Ready после Seek"),
    };
    assert!(matches!(sought.pull(), Pull::Frame(_)));
    drop(jobs_tx);
    drop(sought);
    worker.join().unwrap();
}

fn ogg_with_continued_packet_and_following_packet() -> Vec<u8> {
    let mut reader = ogg::PacketReader::new(std::io::Cursor::new(CONTINUED_OGG_FIXTURE));
    let packets: Vec<_> = std::iter::from_fn(|| reader.read_packet().unwrap()).collect();
    let target = (3..packets.len())
        .find(|&index| !packets[index].last_in_page() && !packets[index].last_in_stream())
        .expect("fixture has an audio packet followed on its page");
    let mut output = Vec::new();
    {
        let mut writer = ogg::PacketWriter::new(&mut output);
        for (index, packet) in packets.into_iter().enumerate() {
            let serial = packet.stream_serial();
            let last_in_stream = packet.last_in_stream();
            let last_in_page = packet.last_in_page();
            let granule = packet.absgp_page();
            let end = if last_in_stream {
                ogg::PacketWriteEndInfo::EndStream
            } else if last_in_page {
                ogg::PacketWriteEndInfo::EndPage
            } else {
                ogg::PacketWriteEndInfo::NormalPacket
            };
            let mut data = packet.data;
            if index == target {
                data.resize(data.len() + 70_000, 0);
            }
            writer
                .write_packet(data.into_boxed_slice(), serial, end, granule)
                .unwrap();
        }
    }
    output
}

fn continuation_page_with_following_packet(bytes: &[u8]) -> Option<u64> {
    let mut position = 0;
    while position + 27 <= bytes.len() {
        let segments = usize::from(bytes[position + 26]);
        let table_start = position + 27;
        let body_start = table_start + segments;
        if body_start > bytes.len() {
            return None;
        }
        if bytes[position + 5] & 1 != 0 {
            let mut packet_open = true;
            let mut continued_packet_ended = false;
            for &length in &bytes[table_start..body_start] {
                if !packet_open {
                    if continued_packet_ended {
                        return Some(position as u64);
                    }
                    packet_open = true;
                }
                if length < 255 {
                    packet_open = false;
                    continued_packet_ended = true;
                }
            }
        }
        let body_bytes = bytes[table_start..body_start]
            .iter()
            .map(|&length| usize::from(length))
            .sum::<usize>();
        position = body_start + body_bytes;
    }
    None
}

/// 16-битный стерео WAV: левый канал — номер кадра, правый — с обратным знаком.
fn stereo_wav(frames: usize, rate: u32) -> Vec<u8> {
    let data_len = (frames * 4) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + 12 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    // Неизвестный chunk перед fmt: разбор заголовка должен его пропустить.
    out.extend_from_slice(b"LIST");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(b"INFO");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..frames {
        let value = (frame % 30_000) as i16;
        out.extend_from_slice(&value.to_le_bytes());
        out.extend_from_slice(&(-value).to_le_bytes());
    }
    out
}

fn drain(reader: &mut StreamReader) -> Vec<Frame> {
    std::iter::from_fn(|| match reader.pull() {
        Pull::Frame(frame) => Some(frame),
        Pull::Underrun | Pull::End => None,
    })
    .collect()
}

fn clip_frames(clip: &crate::decode::Clip, frames: usize) -> Vec<Frame> {
    match clip.channels {
        1 => clip
            .samples
            .iter()
            .take(frames)
            .map(|&sample| [sample, sample])
            .collect(),
        2 => clip
            .samples
            .as_chunks::<2>()
            .0
            .iter()
            .take(frames)
            .map(|samples| [samples[0], samples[1]])
            .collect(),
        channels => panic!("неожиданное число каналов {channels}"),
    }
}

fn stream_from(bytes: &[u8], path: &str, start_frame: u64, looping: bool) -> Vec<Frame> {
    stream_from_open_source(&mut opener(bytes.to_vec()), path, start_frame, looping)
}

fn stream_from_open_source(
    open: &mut OpenSource,
    path: &str,
    start_frame: u64,
    looping: bool,
) -> Vec<Frame> {
    let job = StreamJob::Open {
        playback_id: PlaybackId(1),
        voice: VoiceId::from_raw(1).unwrap(),
        path: path.into(),
        looping,
        start_frame,
    };
    let (mut active, mut reader) = open_stream(open, &job).unwrap();
    let mut frames = Vec::new();
    loop {
        frames.extend(drain(&mut reader));
        match reader.pull() {
            Pull::End => break,
            Pull::Underrun => active.fill().unwrap(),
            Pull::Frame(frame) => frames.push(frame),
        }
    }
    frames
}

fn selected_offsets(packet_starts: impl IntoIterator<Item = u64>, frames: u64) -> Vec<u64> {
    let mut starts: Vec<_> = packet_starts
        .into_iter()
        .filter(|&start| start < frames)
        .collect();
    starts.sort_unstable();
    starts.dedup();
    let mut offsets = vec![0, frames - 1];
    if let Some(&middle) = starts.get(starts.len() / 2) {
        offsets.push(middle);
    }
    if let Some(&last) = starts.last() {
        offsets.push(last);
    }
    offsets.sort_unstable();
    offsets.dedup();
    offsets
}

fn job(path: &str, looping: bool) -> StreamJob {
    StreamJob::Open {
        playback_id: PlaybackId(1),
        voice: VoiceId::from_raw(1).unwrap(),
        path: path.into(),
        looping,
        start_frame: 0,
    }
}

fn opener(bytes: Vec<u8>) -> OpenSource {
    let bytes = Arc::new(bytes);
    Box::new(move |_path: &str| {
        Ok(Box::new(Memory {
            bytes: Arc::clone(&bytes),
            reads: Arc::default(),
            fail_after: None,
        }) as Box<dyn ByteSource>)
    })
}

#[test]
fn wav_stream_yields_the_same_frames_as_a_full_decode_and_then_ends() {
    let bytes = stereo_wav(20_000, 22_050);
    let clip = decode_wav(&bytes).unwrap();
    let (mut active, mut reader) =
        open_stream(&mut opener(bytes), &job("music/theme.wav", false)).unwrap();
    assert_eq!((reader.sample_rate, reader.channels), (22_050, 2));

    let mut frames = Vec::new();
    loop {
        frames.extend(drain(&mut reader));
        if reader.pull() == Pull::End {
            break;
        }
        active.fill().unwrap();
    }
    let expected: Vec<Frame> = clip.samples.as_chunks::<2>().0.to_vec();
    assert_eq!(frames, expected);
}

#[test]
fn raw_wav_and_ogg_in_a_pak_play_through_resource_streaming() {
    use engine_pak::{ArchiveWriter, WriterOptions};
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use std::fs;
    use std::sync::atomic::AtomicU64;

    static NEXT_PAK: AtomicU64 = AtomicU64::new(0);

    let root = std::env::temp_dir().join(format!(
        "rve-audio-stream-pak-{}-{}",
        std::process::id(),
        NEXT_PAK.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();

    let wav = stereo_wav(5000, 22_050);
    let ogg = PAGED_OGG_FIXTURE;
    assert!(!prepared::is_prepared_audio(&wav));
    assert!(!prepared::is_prepared_audio(ogg));

    let mut writer = ArchiveWriter::new(
        fs::File::create(root.join("base.rvepak")).unwrap(),
        WriterOptions::default(),
    )
    .unwrap();
    writer
        .add_local(
            engine_files::VirtualPath::parse("/music/theme.wav").unwrap(),
            wav.as_slice(),
            None,
        )
        .unwrap();
    writer
        .add_local(
            engine_files::VirtualPath::parse("/music/theme.ogg").unwrap(),
            ogg,
            None,
        )
        .unwrap();
    writer.finish().unwrap();

    let mut resources = ResourceSystem::start(ResourceConfig {
        root: root.clone(),
        source_mode: SourceMode::Auto,
        worker_count: 1,
        ..ResourceConfig::default()
    })
    .unwrap();
    let handle = resources.handle();
    let mut open = crate::stream_source(Some(handle));

    let expected_wav = decode_wav(&wav).unwrap();
    assert_eq!(
        stream_from_open_source(&mut open, "music/theme.wav", 0, false),
        clip_frames(&expected_wav, expected_wav.frames())
    );
    let expected_ogg = decode_ogg(ogg, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        stream_from_open_source(&mut open, "music/theme.ogg", 0, false),
        clip_frames(&expected_ogg, expected_ogg.frames())
    );

    resources.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ring_holds_only_about_half_a_second_not_the_whole_clip() {
    let rate = 48_000;
    let (_active, mut reader) = open_stream(
        &mut opener(stereo_wav(rate as usize * 10, rate)),
        &job("music/long.wav", false),
    )
    .unwrap();
    let buffered = drain(&mut reader).len();
    assert_eq!(buffered, (rate as f32 * BUFFER_SECONDS) as usize);
    assert_eq!(
        reader.pull(),
        Pull::Underrun,
        "стрим не закончился, а ждёт долива"
    );
}

#[test]
fn wav_header_is_read_in_small_ranges_instead_of_the_whole_file() {
    let bytes = stereo_wav(48_000 * 4, 48_000);
    let len = bytes.len() as u64;
    let reads = Arc::new(Mutex::new(Vec::new()));
    let source = Box::new(Memory {
        bytes: Arc::new(bytes),
        reads: Arc::clone(&reads),
        fail_after: None,
    });
    let mut decoder = WavStream::open(source).unwrap();
    let mut out = Vec::new();
    assert!(decoder.decode(&mut out).unwrap());
    let reads = reads.lock().unwrap();
    assert!(
        reads
            .iter()
            .all(|range| range.end - range.start <= READ_CHUNK_BYTES),
        "{reads:?}"
    );
    assert!(
        reads
            .iter()
            .map(|range| range.end - range.start)
            .sum::<u64>()
            < len / 4
    );
}

#[test]
fn looping_stream_wraps_to_the_start_without_ending() {
    let bytes = stereo_wav(100, 22_050);
    let (mut active, mut reader) =
        open_stream(&mut opener(bytes), &job("ambient/wind.wav", true)).unwrap();
    let first = drain(&mut reader);
    assert!(first.len() > 100, "кольцо заполнено несколькими проходами");
    assert_eq!(first[0], first[100], "после конца клип начинается заново");
    active.fill().unwrap();
    assert!(matches!(reader.pull(), Pull::Frame(_)));
}

#[test]
fn empty_looping_clip_ends_instead_of_spinning() {
    let bytes = stereo_wav(0, 22_050);
    let (_active, mut reader) =
        open_stream(&mut opener(bytes), &job("ambient/empty.wav", true)).unwrap();
    assert_eq!(reader.pull(), Pull::End);
}

#[test]
fn ogg_stream_matches_a_full_decode_and_rewinds_when_looping() {
    let clip = decode_ogg(OGG_FIXTURE, &AtomicBool::new(false)).unwrap();
    let reference = decode_ogg_per_vorbis_spec(OGG_FIXTURE);
    let metadata = probe_metadata("music/tone.ogg", memory(OGG_FIXTURE.to_vec())).unwrap();
    let (mut active, mut reader) = open_stream(
        &mut opener(OGG_FIXTURE.to_vec()),
        &job("music/tone.ogg", false),
    )
    .unwrap();
    assert_eq!((reader.sample_rate, reader.channels), (22_050, 1));
    let mut frames = Vec::new();
    loop {
        frames.extend(drain(&mut reader));
        if reader.pull() == Pull::End {
            break;
        }
        active.fill().unwrap();
    }
    assert_eq!(reference.raw_frames, 11_136);
    assert_eq!(reference.final_granule, 11_025);
    assert!(reference.first_page_is_final);
    assert_eq!(clip.sample_rate, reference.sample_rate);
    assert_eq!(clip.channels, reference.channels);
    assert_eq!(clip.samples, reference.samples);
    let reference_frames = reference.samples.len() / usize::from(reference.channels);
    assert_eq!(clip.frames(), 11_025);
    assert_eq!(metadata.frames, reference_frames as u64);
    let expected: Vec<Frame> = reference
        .samples
        .iter()
        .map(|&value| [value, value])
        .collect();
    assert_eq!(frames, expected);

    let prepared = prepared::encode("ogg", OGG_FIXTURE).unwrap();
    assert_eq!(
        prepared::decode(&prepared).unwrap().samples,
        reference.samples
    );

    let mut decoder = OggStream::open(memory(OGG_FIXTURE.to_vec())).unwrap();
    let mut first = Vec::new();
    while decoder.decode(&mut first).unwrap() {}
    decoder.rewind().unwrap();
    let mut second = Vec::new();
    while decoder.decode(&mut second).unwrap() {}
    assert_eq!(first, second);
}

#[test]
fn stream_offsets_match_full_decode_for_wav_source_ogg_and_prepared_audio() {
    let wav = stereo_wav(5000, 22_050);
    let wav_clip = decode_wav(&wav).unwrap();
    let wav_frames = clip_frames(&wav_clip, wav_clip.frames());
    for offset in [0, 1, 37, wav_frames.len() as u64 - 1] {
        assert_eq!(
            stream_from(&wav, "music/offset.wav", offset, false),
            wav_frames[offset as usize..],
            "WAV offset {offset}"
        );
    }

    let ogg = PAGED_OGG_FIXTURE;
    let ogg_clip = decode_ogg(ogg, &AtomicBool::new(false)).unwrap();
    let ogg_reference = decode_ogg_per_vorbis_spec(ogg);
    let ogg_metadata = probe_metadata("music/offset.ogg", memory(ogg.to_vec())).unwrap();
    assert_eq!(
        ogg_reference.first_page_frames,
        ogg_reference.first_page_granule
    );
    assert!(!ogg_reference.first_page_is_final);
    assert_eq!(ogg_reference.final_granule, 44_160);
    assert_eq!(ogg_metadata.frames, 44_160);
    assert_eq!(ogg_clip.samples, ogg_reference.samples);
    let ogg_frames = clip_frames(
        &Clip {
            sample_rate: ogg_reference.sample_rate,
            channels: ogg_reference.channels,
            samples: ogg_reference.samples.clone(),
            envelope: Vec::new(),
        },
        ogg_reference.samples.len() / usize::from(ogg_reference.channels),
    );
    let ogg_index = OggStream::open(memory(ogg.to_vec())).unwrap().index;
    let offsets = selected_offsets(
        ogg_index.iter().map(|entry| entry.frame_start),
        ogg_metadata.frames,
    );
    let page_boundary = ogg_index
        .windows(2)
        .find(|pair| pair[0].location.page_offset != pair[1].location.page_offset)
        .map(|pair| pair[1].frame_start)
        .filter(|&frame| frame < ogg_metadata.frames)
        .expect("fixture has an audio packet starting on a later page");
    let mut offsets = offsets;
    offsets.push(page_boundary);
    offsets.sort_unstable();
    offsets.dedup();
    for offset in offsets {
        assert_eq!(
            stream_from(ogg, "music/offset.ogg", offset, false),
            ogg_frames[offset as usize..],
            "source Ogg offset {offset}"
        );
    }

    let prepared_wav = prepared::encode("wav", &wav).unwrap();
    let prepared_wav_clip = prepared::decode(&prepared_wav).unwrap();
    let prepared_wav_frames = clip_frames(&prepared_wav_clip, prepared_wav_clip.frames());
    for offset in [0, 1, 37, prepared_wav_frames.len() as u64 - 1] {
        assert_eq!(
            stream_from(&prepared_wav, "music/offset.rvaudio", offset, false),
            prepared_wav_frames[offset as usize..],
            "prepared PCM offset {offset}"
        );
    }

    let prepared_ogg = prepared::encode("ogg", ogg).unwrap();
    let prepared_ogg_clip = prepared::decode(&prepared_ogg).unwrap();
    let prepared_ogg_frames = clip_frames(&prepared_ogg_clip, prepared_ogg_clip.frames());
    let header =
        prepared::parse_prepared_header(&prepared_ogg[..64], prepared_ogg.len() as u64).unwrap();
    let packet_starts = (0..header.packet_count).map(|index| {
        let start = header.index_start as usize + index * 20;
        prepared::parse_packet_index_entry(&prepared_ogg[start..start + 20])
            .unwrap()
            .frame_start
    });
    for offset in selected_offsets(packet_starts, header.frames) {
        assert_eq!(
            stream_from(&prepared_ogg, "music/offset.rvaudio", offset, false),
            prepared_ogg_frames[offset as usize..],
            "prepared Vorbis offset {offset}"
        );
    }
}

#[test]
fn raw_ogg_seek_targets_a_packet_after_a_continuation_on_the_same_page() {
    let bytes = ogg_with_continued_packet_and_following_packet();
    let continued_page = continuation_page_with_following_packet(&bytes)
        .expect("continued page has another packet after the continued one");
    let mut source_reader = ogg::PacketReader::new(std::io::Cursor::new(&bytes));
    let source_packets: Vec<_> =
        std::iter::from_fn(|| source_reader.read_packet().unwrap()).collect();
    let metadata = probe_metadata("music/continued.ogg", memory(bytes.clone())).unwrap();
    let expected_clip = decode_ogg(&bytes, &AtomicBool::new(false)).unwrap();
    assert_eq!(metadata.frames, expected_clip.frames() as u64);
    let expected = clip_frames(&expected_clip, expected_clip.frames());
    let stream = OggStream::open(memory(bytes.clone())).unwrap();
    let mut stream = stream;
    for index in 0..stream.index.len() {
        let actual = {
            let mut packets = OggPackets {
                reader: &mut stream.reader,
                serial: stream.serial,
                index: &stream.index,
            };
            packets.packet_data(index).unwrap()
        };
        let entry = stream.index[index].location;
        assert_eq!(
            actual,
            source_packets[index + 3].data,
            "packet index {index}, page {}, skip {}, len {}, expected len {}",
            entry.page_offset,
            entry.skip_packets,
            actual.len(),
            source_packets[index + 3].data.len()
        );
    }
    let packet = stream
        .index
        .iter()
        .find(|entry| {
            entry.location.page_offset == continued_page && entry.frame_start < metadata.frames
        })
        .expect("target follows a continued packet on the same page");
    let start_frame = packet.frame_start;
    assert_eq!(
        stream_from(&bytes, "music/continued.ogg", start_frame, false),
        expected[start_frame as usize..]
    );
}

#[test]
fn stream_offset_loop_wraps_to_frame_zero() {
    let bytes = stereo_wav(100, 22_050);
    let frames = clip_frames(&decode_wav(&bytes).unwrap(), 100);
    let job = StreamJob::Open {
        playback_id: PlaybackId(1),
        voice: VoiceId::from_raw(1).unwrap(),
        path: "music/offset-loop.wav".into(),
        looping: true,
        start_frame: 37,
    };
    let (_active, mut reader) = open_stream(&mut opener(bytes), &job).unwrap();
    let first: Vec<_> = (0..64)
        .map(|_| match reader.pull() {
            Pull::Frame(frame) => frame,
            state => panic!("ожидался кадр, получено {state:?}"),
        })
        .collect();
    assert_eq!(first[..63], frames[37..]);
    assert_eq!(first[63], frames[0]);

    let ogg = PAGED_OGG_FIXTURE;
    let metadata = probe_metadata("music/offset-loop.ogg", memory(ogg.to_vec())).unwrap();
    let expected_clip = decode_ogg(ogg, &AtomicBool::new(false)).unwrap();
    assert_eq!(metadata.frames, expected_clip.frames() as u64);
    let expected = clip_frames(&expected_clip, expected_clip.frames());
    let start_frame = metadata.frames - 17;
    let job = StreamJob::Open {
        playback_id: PlaybackId(2),
        voice: VoiceId::from_raw(2).unwrap(),
        path: "music/offset-loop.ogg".into(),
        looping: true,
        start_frame,
    };
    let (_active, mut reader) = open_stream(&mut opener(ogg.to_vec()), &job).unwrap();
    let first: Vec<_> = (0..18)
        .map(|_| match reader.pull() {
            Pull::Frame(frame) => frame,
            state => panic!("ожидался кадр, получено {state:?}"),
        })
        .collect();
    assert_eq!(&first[..17], &expected[start_frame as usize..]);
    assert_eq!(first[17], expected[0]);
}

#[test]
fn metadata_probe_reports_frames_rate_and_channels_without_opening_a_ring() {
    let wav = stereo_wav(1234, 44_100);
    let wav_metadata = probe_metadata("music/metadata.wav", memory(wav.clone())).unwrap();
    assert_eq!(
        wav_metadata,
        StreamMetadata {
            frames: 1234,
            sample_rate: 44_100,
            channels: 2,
            envelope: vec![u8::MAX],
        }
    );

    let ogg_metadata = probe_metadata("music/metadata.ogg", memory(OGG_FIXTURE.to_vec())).unwrap();
    assert_eq!(
        ogg_metadata,
        StreamMetadata {
            frames: 11_025,
            sample_rate: 22_050,
            channels: 1,
            envelope: vec![u8::MAX],
        }
    );

    let prepared_pcm = prepared::encode("wav", &wav).unwrap();
    let pcm_clip = prepared::decode(&prepared_pcm).unwrap();
    let pcm_metadata =
        probe_metadata("music/metadata.rvaudio", memory(prepared_pcm.clone())).unwrap();
    assert_eq!(
        pcm_metadata,
        StreamMetadata {
            frames: 1234,
            sample_rate: 44_100,
            channels: 2,
            envelope: pcm_clip.envelope,
        }
    );
    let prepared_vorbis = prepared::encode("ogg", OGG_FIXTURE).unwrap();
    let vorbis_clip = prepared::decode(&prepared_vorbis).unwrap();
    let vorbis_metadata =
        probe_metadata("music/metadata.rvaudio", memory(prepared_vorbis)).unwrap();
    assert_eq!(
        vorbis_metadata,
        StreamMetadata {
            frames: vorbis_clip.frames() as u64,
            sample_rate: vorbis_clip.sample_rate,
            channels: vorbis_clip.channels,
            envelope: vorbis_clip.envelope,
        }
    );

    let (jobs_tx, jobs_rx) = flume::unbounded();
    let (events_tx, events_rx) = flume::unbounded();
    let bytes = Arc::new(wav);
    let open: OpenSource = Box::new(move |_path: &str| {
        Ok(Box::new(Memory {
            bytes: Arc::clone(&bytes),
            reads: Arc::default(),
            fail_after: None,
        }) as Box<dyn ByteSource>)
    });
    jobs_tx
        .send(StreamJob::Probe {
            playback_id: PlaybackId(9),
            voice: VoiceId::from_raw(9).unwrap(),
            path: "music/metadata.wav".into(),
        })
        .unwrap();
    drop(jobs_tx);
    stream_loop(jobs_rx, events_tx, open, &AtomicBool::new(false));
    let events: Vec<_> = events_rx.try_iter().collect();
    assert!(matches!(
        events.as_slice(),
        [StreamEvent::Probed {
            playback_id: PlaybackId(9),
            metadata: StreamMetadata { frames: 1234, .. },
            ..
        }]
    ));
}

#[test]
fn malformed_metadata_sources_return_errors_without_panicking() {
    let invalid = [
        ("broken.wav", b"RIFF".to_vec()),
        ("broken.ogg", OGG_FIXTURE[..100].to_vec()),
        ("broken.rvaudio", b"RVEAUDIO".to_vec()),
    ];
    for (path, bytes) in invalid {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            probe_metadata(path, memory(bytes))
        }));
        assert!(result.is_ok(), "{path} panicked");
        assert!(result.unwrap().is_err(), "{path} unexpectedly probed");
    }
}

#[test]
fn unreadable_or_corrupt_files_fail_to_open() {
    let mut failing: OpenSource = Box::new(|_path: &str| Err("нет файла".to_owned()));
    assert!(open_stream(&mut failing, &job("music/missing.wav", false)).is_err());
    let corrupt = open_stream(&mut opener(b"not a wav".to_vec()), &job("a.wav", false));
    assert!(corrupt.is_err());
    let unsupported = open_stream(&mut opener(stereo_wav(10, 22_050)), &job("a.mp3", false));
    assert!(matches!(unsupported, Err(message) if message.contains("mp3")));
}

#[test]
fn read_error_mid_stream_is_reported_and_the_voice_drains_then_ends() {
    let rate = 22_050;
    let bytes = Arc::new(stereo_wav(rate as usize * 4, rate));
    // Заголовок и первый диапазон проходят; следующая порция чтения завершается ошибкой.
    let mut open: OpenSource = Box::new(move |_path: &str| {
        Ok(Box::new(Memory {
            bytes: Arc::clone(&bytes),
            reads: Arc::default(),
            fail_after: Some(5),
        }) as Box<dyn ByteSource>)
    });
    let (active, mut reader) = open_stream(&mut open, &job("music/broken.wav", false)).unwrap();
    let (events_tx, events_rx) = flume::unbounded();
    let mut streams = vec![active];
    let buffered = drain(&mut reader).len();
    assert!(buffered > 0);
    refill(&mut streams, &events_tx);
    assert!(matches!(
        events_rx.try_recv(),
        Ok(StreamEvent::Broken { path, .. }) if path == "music/broken.wav"
    ));
    drain(&mut reader);
    assert_eq!(reader.pull(), Pull::End);
}

#[test]
fn refill_drops_streams_whose_reader_is_gone() {
    let (active, reader) = open_stream(
        &mut opener(stereo_wav(48_000, 48_000)),
        &job("music/theme.wav", true),
    )
    .unwrap();
    let (events_tx, _events_rx) = flume::unbounded();
    let mut streams = vec![active];
    refill(&mut streams, &events_tx);
    assert_eq!(streams.len(), 1);
    drop(reader);
    refill(&mut streams, &events_tx);
    assert!(streams.is_empty());
}

#[test]
fn stream_loop_reports_ready_and_failed_opens_and_exits_when_jobs_close() {
    let (jobs_tx, jobs_rx) = flume::unbounded();
    let (events_tx, events_rx) = flume::unbounded();
    let bytes = Arc::new(stereo_wav(1000, 22_050));
    let open: OpenSource = Box::new(move |path: &str| {
        if path.contains("missing") {
            return Err("нет файла".into());
        }
        Ok(Box::new(Memory {
            bytes: Arc::clone(&bytes),
            reads: Arc::default(),
            fail_after: None,
        }) as Box<dyn ByteSource>)
    });
    jobs_tx.send(job("music/theme.wav", false)).unwrap();
    jobs_tx
        .send(StreamJob::Open {
            playback_id: PlaybackId(2),
            voice: VoiceId::from_raw(2).unwrap(),
            path: "music/missing.wav".into(),
            looping: false,
            start_frame: 0,
        })
        .unwrap();
    drop(jobs_tx);
    stream_loop(jobs_rx, events_tx, open, &AtomicBool::new(false));
    let events: Vec<StreamEvent> = events_rx.try_iter().collect();
    assert!(matches!(&events[0], StreamEvent::Ready { voice, .. } if voice.get() == 1));
    assert!(matches!(
        &events[1],
        StreamEvent::OpenFailed { voice, message, .. } if voice.get() == 2 && message.contains("нет файла")
    ));
}

#[test]
fn source_reader_reports_truncation_inside_the_declared_size() {
    let mut reader = SourceReader::new(truncated(100, vec![7; 40]));
    let mut bytes = Vec::new();
    let error = reader.read_to_end(&mut bytes).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(bytes.len(), 40, "данные до обрыва отданы");
    let message = error.to_string();
    assert!(
        message.contains("позиция 40") && message.contains("ожидалось 100"),
        "{message}"
    );
}

#[test]
fn source_reader_ends_quietly_only_at_the_declared_size() {
    let mut whole = SourceReader::new(truncated(40, vec![7; 40]));
    let mut bytes = Vec::new();
    assert_eq!(whole.read_to_end(&mut bytes).unwrap(), 40);
    assert_eq!(whole.read(&mut [0u8; 8]).unwrap(), 0);

    let mut cut = SourceReader::new(truncated(100, vec![7; 40]));
    assert_eq!(
        cut.read(&mut []).unwrap(),
        0,
        "пустой вывод не читает источник и не считается обрывом"
    );
}

#[test]
fn source_reader_treats_a_short_non_empty_read_as_partial() {
    let data: Vec<u8> = (0..=255).collect();
    let source = Box::new(Truncated {
        size: 256,
        data: data.clone(),
        stalls: 0,
        max_read: 7,
    });
    let mut reader = SourceReader::new(source);
    let mut bytes = Vec::new();
    assert_eq!(reader.read_to_end(&mut bytes).unwrap(), 256);
    assert_eq!(bytes, data);
}

#[test]
fn source_reader_asks_the_source_again_after_an_empty_answer() {
    let data: Vec<u8> = (0..100).collect();
    let source = Box::new(Truncated {
        size: 100,
        data: data.clone(),
        stalls: 1,
        max_read: 100,
    });
    let mut reader = SourceReader::new(source);
    let mut bytes = Vec::new();
    assert_eq!(
        reader.read_to_end(&mut bytes).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(reader.read_to_end(&mut bytes).unwrap(), 100);
    assert_eq!(
        bytes, data,
        "пустой ответ не запоминается как прочитанный диапазон"
    );
}

/// Индексирование Ogg проверяет все страницы до ответа `Ready`.
#[test]
fn stream_loop_rejects_an_ogg_cut_on_a_page_boundary_before_ready() {
    let full = PAGED_OGG_FIXTURE;
    // Обрезаем после одной из аудиостраниц, сохраняя заявленный полный размер.
    let cut = ogg_page_ends(full)[2];
    assert!(cut < full.len(), "оборван не весь файл");
    let open: OpenSource =
        Box::new(move |_path: &str| Ok(truncated(full.len(), full[..cut].to_vec())));

    let (jobs_tx, jobs_rx) = flume::unbounded();
    let (events_tx, events_rx) = flume::unbounded();
    jobs_tx.send(job("music/tone.ogg", false)).unwrap();
    drop(jobs_tx);
    stream_loop(jobs_rx, events_tx, open, &AtomicBool::new(false));
    let event = events_rx.try_recv();
    assert!(
        matches!(
            &event,
            Ok(StreamEvent::OpenFailed { path, .. }) if path == "music/tone.ogg"
        ),
        "обрыв до окончания индекса должен дать OpenFailed"
    );
}
