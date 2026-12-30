//! Server variant of terrain_digest_with. Only compact shape descriptors
//! survive validation. The wire format and lexicographic byte order are v1.
use super::*;

const BLOCK: usize = 1 << 23;
type Record = ([u8; 48], [u8; 19]);

struct Placement {
    origin: ExactPosition,
    attributes: [u8; 19],
}

struct Run<'a> {
    start: u64,
    offset: DVec3,
    placements: &'a [Placement],
}

pub fn streamed_terrain_digest(
    world: &World,
    cache: &ShapeCache,
    field: impl Fn(&str, ChunkCoord) -> Option<TerrainFieldInfo>,
    interrupted: &dyn Fn() -> bool,
) -> Result<Option<[u8; 32]>, String> {
    compute(world, cache, field, interrupted, BLOCK)
}

pub(super) fn compute(
    world: &World,
    cache: &ShapeCache,
    field: impl Fn(&str, ChunkCoord) -> Option<TerrainFieldInfo>,
    interrupted: &dyn Fn() -> bool,
    block: usize,
) -> Result<Option<[u8; 32]>, String> {
    let check = || {
        if interrupted() {
            Err("terrain digest interrupted".to_owned())
        } else {
            Ok(())
        }
    };
    let mut paths = BTreeMap::<String, Vec<Placement>>::new();
    for object in world.objects().iter().filter(|o| o.terrain.is_some()) {
        check()?;
        let Some((_, t)) = terrain_template(world, object, cache).map_err(|e| e.to_string())?
        else {
            continue;
        };
        let path = object.terrain.as_ref().unwrap().terrain.as_str();
        let m = t
            .material
            .unwrap_or_else(|| PhysicsMaterial::from_friction_restitution(0.5, 0.));
        let mut attributes = [0; 19];
        for (dst, v) in attributes.as_chunks_mut::<4>().0.iter_mut().zip([
            m.static_friction,
            m.dynamic_friction,
            m.bounciness,
        ]) {
            dst.copy_from_slice(&(v + 0.).to_le_bytes());
        }
        attributes[12] = m.friction_combine as u8;
        attributes[13] = m.bounce_combine as u8;
        attributes[14..18].copy_from_slice(&t.layer.to_le_bytes());
        attributes[18] = u8::from(world.active_in_hierarchy(object.handle) == Some(true));
        paths.entry(path.to_owned()).or_default().push(Placement {
            origin: t.origin,
            attributes,
        });
    }
    let mut groups = BTreeMap::<_, (u64, Vec<Run>)>::new();
    for (path, placements) in &paths {
        let mut add = |hash, offset| {
            let (count, runs) = groups.entry(hash).or_default();
            runs.push(Run {
                start: *count,
                offset,
                placements,
            });
            *count += placements.len() as u64;
        };
        match &cache.terrains[path] {
            CachedTerrain::Full(chunks) => {
                for chunk in chunks {
                    check()?;
                    add(chunk.field.content_hash(), chunk.offset);
                }
            }
            CachedTerrain::Streamed(index) => {
                for &(coord, _) in index.iter() {
                    check()?;
                    let info = field(path, coord)
                        .ok_or_else(|| format!("/{path}: missing field {coord:?}"))?;
                    add(info.hash, info.offset);
                }
            }
        }
    }
    if groups.is_empty() {
        return Ok(None);
    }
    let mut hasher = blake3::Hasher::new_derive_key("RVE terrain physics digest v1");
    let mut ids = Vec::new();
    for (hash, (count, runs)) in groups {
        let key = |id: u64| -> (Record, u64) {
            let run = &runs[runs.partition_point(|r| r.start <= id) - 1];
            let p = &run.placements[(id - run.start) as usize];
            (
                (p.origin.translated(run.offset).digest_bytes(), p.attributes),
                id,
            )
        };
        let mut last = None;
        let mut left = count;
        ids.clear();
        // Geometric Vec growth between differently sized hash groups
        // could otherwise exceed two blocks even if len stays below the cap.
        ids.reserve_exact((block * 2).min(count as usize));
        while left != 0 {
            ids.clear();
            // Keep the next block in one scan. The ordinal disambiguates
            // repeats at a block boundary and is never fed to BLAKE3.
            for id in 0..count {
                if id % 4096 == 0 {
                    check()?;
                }
                if last.is_some_and(|k| key(id) <= k) {
                    continue;
                }
                ids.push(id);
                if ids.len() == 2 * block {
                    ids.select_nth_unstable_by_key(block, |&i| key(i));
                    ids.truncate(block);
                }
            }
            if ids.len() > block {
                ids.select_nth_unstable_by_key(block, |&i| key(i));
                ids.truncate(block);
            }
            check()?;
            sort_block(&mut ids, &key, &check)?;
            for (i, &id) in ids.iter().enumerate() {
                if i % 4096 == 0 {
                    check()?;
                }
                let k = key(id);
                let ((position, attributes), _) = k;
                hasher.update(&hash);
                hasher.update(&position);
                hasher.update(&attributes);
                last = Some(k);
            }
            left -= ids.len() as u64;
        }
    }
    Ok(Some(*hasher.finalize().as_bytes()))
}

// Partition large blocks before sorting their halves. This gives quit
// checkpoints between partitions without allocating a second sort buffer.
fn sort_block(
    ids: &mut [u64],
    key: &impl Fn(u64) -> (Record, u64),
    check: &impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    check()?;
    if ids.len() <= 32768 {
        ids.sort_unstable_by_key(|&id| key(id));
    } else {
        let (left, _, right) = ids.select_nth_unstable_by_key(ids.len() / 2, |&id| key(id));
        sort_block(left, key, check)?;
        sort_block(right, key, check)?;
    }
    Ok(())
}
