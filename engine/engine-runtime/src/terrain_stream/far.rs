//! Проверка производных данных при подготовке сцены. Выполняется в загрузчике сцены.
use crate::prefabs::LoadError;
use engine_files::VirtualPath;
use engine_resources::ResourceHandle;
use engine_terrain::{ChunkCoord, TerrainChunk, TerrainDesc, TerrainFar, TerrainFarBuilder};
use std::collections::BTreeMap;

pub(super) struct Files {
    pub far: TerrainFar,
    pub paths: BTreeMap<ChunkCoord, String>,
}

pub(super) fn load(
    resources: &ResourceHandle,
    manifest: &VirtualPath,
    desc: &TerrainDesc,
    interrupted: &dyn Fn() -> bool,
    rebuild: bool,
) -> Result<Files, LoadError> {
    let mut paths = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    for &coord in &desc.chunks {
        if interrupted() {
            return Err(LoadError::Interrupted);
        }
        let path = TerrainDesc::chunk_path(manifest, coord)
            .map_err(|e| LoadError::Failed(e.to_string()))?;
        let path = format!("/{}", path.as_str());
        let stat = resources
            .stat(&path)
            .and_then(|r| r.wait())
            .map_err(|e| LoadError::Failed(format!("{path}: {e}")))?;
        sizes.insert(coord, stat.size);
        paths.insert(coord, path);
    }
    let path = TerrainDesc::far_path(manifest).map_err(|e| LoadError::Failed(e.to_string()))?;
    let path = format!("/{}", path.as_str());
    let read = |name: &str| {
        resources
            .read_all(name)
            .and_then(|r| r.wait())
            .map_err(|e| format!("{name}: {e}"))
    };
    let cached = if rebuild {
        Err(format!("{path}: stale initial chunk hash"))
    } else {
        read(&path).and_then(|bytes| TerrainFar::decode(&bytes).map_err(|e| format!("{path}: {e}")))
    };
    if interrupted() {
        return Err(LoadError::Interrupted);
    }
    let far = resolve(desc, &sizes, cached, resources.is_packed(), |coord| {
        if interrupted() {
            return Err(LoadError::Interrupted);
        }
        read(&paths[&coord]).map_err(LoadError::Failed)
    })
    .map_err(|e| match e {
        LoadError::Failed(message) => LoadError::Failed(format!("{path}: {message}")),
        other => other,
    })?;
    Ok(Files { far, paths })
}

fn resolve(
    desc: &TerrainDesc,
    sizes: &BTreeMap<ChunkCoord, u64>,
    cached: Result<TerrainFar, String>,
    packed: bool,
    mut read: impl FnMut(ChunkCoord) -> Result<Vec<u8>, LoadError>,
) -> Result<TerrainFar, LoadError> {
    let reason = match cached {
        Ok(far) if far.is_current(desc, |coord| sizes.get(&coord).copied()) => return Ok(far),
        Ok(_) => "дальние данные не соответствуют тирейну".to_owned(),
        Err(reason) => reason,
    };
    if packed {
        return Err(LoadError::Failed(reason));
    }
    log::warn!(
        "[terrain] {reason}. Строим дальние данные заново. Сохраните тирейн в редакторе для ускорения запуска."
    );
    let mut builder = TerrainFarBuilder::new(desc);
    for &coord in &desc.chunks {
        let bytes = read(coord)?;
        TerrainChunk::decode(&bytes, coord)
            .and_then(|chunk| builder.add(&chunk, bytes.len() as u64))
            .map_err(|e| LoadError::Failed(format!("{coord}: {e}")))?;
    }
    builder
        .finish()
        .map_err(|e| LoadError::Failed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_terrain::TerrainLayer;

    #[test]
    fn changed_length_rebuilds_every_record_only_in_loose_projects() {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "/ground.png")]);
        desc.chunks = vec![ChunkCoord::new(-1, 0), ChunkCoord::new(0, 0)];
        let mut builder = TerrainFarBuilder::new(&desc);
        let mut files = BTreeMap::new();
        let mut sizes = BTreeMap::new();
        for &coord in &desc.chunks {
            let mut chunk = TerrainChunk::new(coord, 0).unwrap();
            chunk.set_height_q(4, 4, 100).unwrap();
            let bytes = chunk.encode().unwrap();
            let len = bytes.len() as u64;
            builder
                .add(
                    &TerrainChunk::new(coord, 0).unwrap(),
                    len + u64::from(coord.x == 0),
                )
                .unwrap();
            sizes.insert(coord, len);
            files.insert(coord, bytes);
        }
        let old = builder.finish().unwrap();
        for invalid in [
            Ok(old.clone()),
            Err("missing".into()),
            Err("corrupt".into()),
        ] {
            assert!(resolve(&desc, &sizes, invalid, true, |_| panic!()).is_err());
        }
        let rebuilt = resolve(&desc, &sizes, Ok(old), false, |c| {
            Ok(files.remove(&c).unwrap())
        })
        .unwrap();
        assert!(files.is_empty());
        assert!(
            rebuilt
                .chunks()
                .iter()
                .all(|c| c.height_range_q() == [0, 100])
        );
        for packed in [false, true] {
            assert!(resolve(&desc, &sizes, Ok(rebuilt.clone()), packed, |_| panic!()).is_ok());
        }
    }
}
