use super::*;
use crate::terrain_stream::state::{ChunkRead, ChunkReader};
use engine_render::TerrainChunkFormat;
use engine_resources::ResourceError;
use engine_scene_render::{
    TerrainImage, TerrainLayerImages, terrain_layer_maps, terrain_render_desc,
};
use engine_terrain::{TerrainChunk, TerrainLayer};
use std::sync::mpsc;

fn at(x: i32) -> ChunkCoord {
    ChunkCoord::new(x, 0)
}

fn fixture(count: i32) -> (TerrainState, Arc<TerrainChunkFormat>) {
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "/ground.png")]);
    desc.chunks = (0..count).map(at).collect();
    let layers = terrain_layer_maps(&[TerrainLayerImages {
        albedo: TerrainImage {
            size: [1, 1],
            rgba: &[255; 4],
        },
        normal: None,
        height: None,
    }])
    .unwrap();
    let mut buffers = Vec::new();
    let render = terrain_render_desc(&desc, &layers, 1, &mut buffers).unwrap();
    let format = Arc::new(TerrainChunkFormat::new(&render));
    let source = TerrainSource {
        path: "world.rveterrain".into(),
        area: StreamArea::new(&desc, 1.0),
        capacity: 1,
        hashes: desc
            .chunks
            .iter()
            .map(|&c| (c, TerrainChunk::new(c, 0).unwrap().content_hash()))
            .collect(),
        files: desc.chunks.iter().map(|&c| (c, c.x.to_string())).collect(),
        desc,
        collides: false,
    };
    (TerrainState::new(Arc::new(source)), format)
}

struct Gate(mpsc::Sender<()>, mpsc::Sender<()>);
impl ChunkReader for Gate {
    fn read(&self, _: &str) -> Result<ChunkRead, ResourceError> {
        let entered = self.0.clone();
        let cancelled = self.1.clone();
        Ok(Box::pin(async move {
            struct Cancel(mpsc::Sender<()>);
            impl Drop for Cancel {
                fn drop(&mut self) {
                    self.0.send(()).unwrap();
                }
            }
            let _cancel = Cancel(cancelled);
            entered.send(()).unwrap();
            std::future::pending().await
        }))
    }
}

#[test]
fn shutdown_cancels_a_read_without_opening_the_gate() {
    let (state, format) = fixture(1);
    let (entered, waiting) = mpsc::channel();
    let (cancelled, dropped) = mpsc::channel();
    let active = Active {
        state,
        format,
        reader: Arc::new(Gate(entered, cancelled)),
    };
    let shared = Arc::new(Shared::default());
    let key = TerrainResourceKey {
        owner: 1,
        path: "world.rveterrain".into(),
    };
    *shared.interest.lock().unwrap() = Some(Interest {
        origins: HashMap::from([(key.path.clone(), vec![[0.0; 3]])]),
        ..Default::default()
    });
    let input = shared.clone();
    let handle = thread::spawn(move || run(input, HashMap::from([(key, active)])));
    let worker = Worker {
        shared,
        thread: Some(handle),
        owner: 1,
    };
    waiting.recv().unwrap();
    drop(worker);
    dropped.recv().unwrap();
}

struct Reader {
    stale: bool,
    fail: bool,
}
impl ChunkReader for Reader {
    fn read(&self, path: &str) -> Result<ChunkRead, ResourceError> {
        if self.fail {
            return Err(ResourceError::Cancelled);
        }
        let mut chunk = TerrainChunk::new(at(path.parse().unwrap()), 0).unwrap();
        if self.stale {
            chunk.set_height_q(8, 8, 42).unwrap();
        }
        Ok(Box::pin(std::future::ready(Ok(chunk.encode().unwrap()))))
    }
}

fn move_to(state: &mut TerrainState, x: i32) {
    state.update(
        Vec3::new(x as f32 * 256.0 + 128.0, 0.0, 128.0),
        &[[0.0; 3]],
        Some(&[]),
    );
}

fn load(state: &mut TerrainState, reader: &Reader) {
    assert!(state.start_reads(reader).is_empty());
    assert!(
        state
            .poll_reads(&mut Context::from_waker(Waker::noop()), |_| {})
            .is_empty()
    );
}

#[test]
fn failed_or_stale_chunk_stays_far_without_retry() {
    for fail in [true, false] {
        let (mut state, format) = fixture(1);
        move_to(&mut state, 0);
        let reader = Reader { stale: !fail, fail };
        if fail {
            assert_eq!(state.start_reads(&reader).len(), 1);
        } else {
            load(&mut state, &reader);
            assert!(state.decode_next().unwrap().unwrap_err().stale);
        }
        assert_eq!(state.counts().failed, 1);
        assert!(state.next_full(&format).is_none());
        assert!(state.start_reads(&reader).is_empty());
        assert!(state.is_loaded());
    }
}

#[test]
fn teleport_discards_old_reads_and_a_long_route_keeps_one_neighbor_ring() {
    let (mut state, format) = fixture(32);
    let reader = Reader {
        stale: false,
        fail: false,
    };
    move_to(&mut state, 0);
    load(&mut state, &reader);
    for x in (0..32).rev() {
        move_to(&mut state, x);
        let surplus = state.surplus_full(Vec3::ZERO, &[[0.0; 3]]);
        if x < 31 {
            assert_eq!(surplus, [at(x + 1)]);
        }
        for coord in surplus {
            state.set_full(coord, None);
        }
        load(&mut state, &reader);
        while let Some(result) = state.decode_next() {
            result.unwrap();
        }
        assert!(state.is_loaded());
        assert!(state.counts().decoded <= 3);
        let prepared = state.next_full(&format).unwrap().unwrap();
        assert_eq!(prepared.coord(), [x, 0]);
        state.set_full(at(x), Some(FullChunk::Published));
        assert_eq!(state.counts().full, 1);
    }
}

#[test]
fn stale_scene_cannot_publish_and_a_busy_pool_retries_once_per_frame() {
    let output = Output::default();
    let key = TerrainResourceKey {
        owner: 4,
        path: "world.rveterrain".into(),
    };
    let old = TerrainResourceKey {
        owner: 3,
        path: key.path.clone(),
    };
    let mut resources = HashMap::from([(old, 17)]);
    let (mut state, format) = fixture(1);
    move_to(&mut state, 0);
    load(
        &mut state,
        &Reader {
            stale: false,
            fail: false,
        },
    );
    state.decode_next().unwrap().unwrap();
    *output.group.lock().unwrap() = Publication::Ready(Group {
        key: key.clone(),
        coords: vec![at(0)],
        add: vec![state.next_full(&format).unwrap().unwrap()],
    });
    output
        .publish_with(&resources, |_, _| panic!("stale id"))
        .unwrap();
    resources.insert(key.clone(), 18);
    output.publish_with(&resources, |_, _| Ok(false)).unwrap();
    let mut published = Vec::new();
    output
        .publish_with(&resources, |id, group| {
            assert_eq!(id, 18);
            published.append(&mut group.add);
            Ok(true)
        })
        .unwrap();
    assert_eq!(published.len(), 1);
    output
        .publish_with(&resources, |_, _| panic!("duplicate"))
        .unwrap();
    assert!(
        matches!(&*output.group.lock().unwrap(),Publication::Done(owner,coords,true) if *owner==key && coords==&[at(0)])
    );
}
