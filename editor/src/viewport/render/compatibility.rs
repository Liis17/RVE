//! A legacy GPU window for an old scene whose normal views cannot fit the
//! hierarchy. Keep a single bounded producer across all compatibility paths.
use super::*;
use crate::terrain_edit::pages::Pages;
use engine_render::TerrainUploadGuard;
use std::thread::JoinHandle;

type Batch = Result<Vec<TerrainChunkBuffers>, String>;

pub(super) struct Reader {
    key: TerrainKey,
    guard: TerrainUploadGuard,
    batches: Option<flume::Receiver<Batch>>,
    worker: Option<JoinHandle<()>>,
    stalls: usize,
}

fn invalid(error: impl ToString) -> RenderError {
    RenderError::InvalidTerrain(error.to_string())
}

// A local stroke fits in one atomic legacy publication. Recreate on topology,
// layout or larger changes. No manifest walk is needed for a local delta.
pub(super) fn patch<Id>(
    entry: &EditorTerrain,
    visible: Option<&GpuTerrain<Id>>,
) -> Option<BTreeSet<ChunkCoord>> {
    let data = entry.pages()?;
    let old = visible?;
    if old.placements.streamed()
        || entry.manifest_render_dirty()
        || old.chunks.len() != data.desc().chunks.len()
        || entry.changed_chunks().is_empty()
        || entry.changed_chunks().len() > 16
    {
        return None;
    }
    let mut changed = BTreeSet::new();
    for &coord in entry.changed_chunks() {
        if !old.chunks.contains(&coord) || !data.contains(coord) {
            return None;
        }
        changed.insert(coord);
        changed.extend(data.area.neighbors(coord));
    }
    let free = (old.capacity as usize).saturating_sub(old.chunks.len());
    (changed.len() <= free.min(16)).then_some(changed)
}

fn read_chunk(
    data: &Pages,
    coord: ChunkCoord,
    guard: &TerrainUploadGuard,
) -> Result<TerrainChunkBuffers, String> {
    let mut chunks = BTreeMap::new();
    for c in std::iter::once(coord).chain(data.area.neighbors(coord)) {
        if !guard.current() {
            return Err("terrain upload cancelled".into());
        }
        chunks.insert(c, data.read(c)?);
    }
    let halo = chunks
        .iter()
        .map(|(&c, chunk)| (c, chunk.as_ref()))
        .collect::<BTreeMap<_, _>>();
    data.desc()
        .validate_seams(&halo)
        .map_err(|e| format!("terrain {coord}: {e}"))?;
    engine_scene_render::terrain_chunk_data_from(data.desc(), coord, |c| halo.get(&c).copied())
}

impl Reader {
    fn spawn(
        key: TerrainKey,
        data: Arc<Pages>,
        coords: Vec<ChunkCoord>,
        patch: bool,
    ) -> Result<Self, RenderError> {
        let (send, batches) = flume::bounded(1);
        let guard = TerrainUploadGuard::default();
        let cancel = guard.clone();
        let worker = std::thread::Builder::new()
            .name("rve-terrain-legacy".into())
            .spawn(move || {
                // One published group per frame. Only a local update needs
                // all sixteen pages together, including the diagonal halos.
                for group in coords.chunks(if patch { 16 } else { 4 }) {
                    let result: Batch = group
                        .iter()
                        .map(|&c| read_chunk(&data, c, &cancel))
                        .collect();
                    let failed = result.is_err();
                    if !cancel.current() || send.send(result).is_err() || failed {
                        break;
                    }
                }
            })
            .map_err(invalid)?;
        Ok(Self {
            key,
            guard,
            batches: Some(batches),
            worker: Some(worker),
            stalls: 0,
        })
    }

    pub fn cancel(&mut self, key: TerrainKey) {
        if self.key == key {
            self.guard.invalidate();
            self.batches.take();
        }
    }

    pub fn busy(reader: &mut Option<Self>, key: TerrainKey) -> bool {
        if reader.as_ref().is_some_and(|r| {
            r.batches.is_none() && r.worker.as_ref().is_some_and(JoinHandle::is_finished)
        }) {
            reader.take();
        }
        reader
            .as_ref()
            .is_some_and(|r| r.key != key || r.batches.is_none())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.cancel(self.key);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn advance<P: TerrainResourcePublisher>(
    publisher: &mut P,
    resources: &mut TerrainResources<P::Id>,
    key: TerrainKey,
    entry: &EditorTerrain,
    id: P::Id,
) -> Result<(), RenderError> {
    let upload = resources.uploads.get_mut(&key).unwrap();
    let reader = &mut resources.reader;
    if reader.is_none() {
        *reader = Some(Reader::spawn(
            key,
            entry.pages().unwrap().clone(),
            upload.remaining.iter().copied().collect(),
            upload.patch,
        )?);
        return Ok(());
    }
    let job = reader.as_mut().unwrap();
    debug_assert!(job.key == key && job.guard.current() && upload.revision == entry.revision());
    if upload.patch && publisher.free_slots(id)? < upload.remaining.len() {
        job.stalls += 1;
        if job.stalls > 120 {
            return Err(invalid(
                "legacy terrain slots unavailable. Retry after GPU retirement",
            ));
        }
        return Ok(());
    }
    let result = job.batches.as_ref().unwrap().try_recv();
    let buffers = match result {
        Ok(batch) => batch.map_err(invalid)?,
        Err(flume::TryRecvError::Empty) => return Ok(()),
        Err(flume::TryRecvError::Disconnected) => {
            return Err(invalid("legacy terrain worker stopped"));
        }
    };
    let start = Instant::now();
    publisher.publish(id, &[], &buffers)?;
    upload.max_batch = upload.max_batch.max(start.elapsed());
    for buffer in buffers {
        upload
            .remaining
            .remove(&ChunkCoord::new(buffer.coord[0], buffer.coord[1]));
    }
    if upload.remaining.is_empty() {
        reader.take();
    }
    Ok(())
}
