use super::{AssetError, ModelLod, ModelSkin, ModelVertex, check_cancel};
use std::{path::Path, sync::atomic::AtomicBool};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    levels: Vec<Target>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    screen_size: f32,
    ratio: f32,
    max_error: f32,
}

type Part<'a> = (&'a [ModelVertex], &'a [u32], Option<&'a ModelSkin>);

pub(super) fn generate<'a>(
    bytes: &[u8],
    path: &Path,
    meshes: impl Iterator<Item = Part<'a>>,
    cancel: &AtomicBool,
) -> Result<Vec<ModelLod>, AssetError> {
    let invalid = |reason: String| AssetError::Decode {
        path: path.to_owned(),
        message: format!(".lod.toml: {reason}"),
    };
    let settings: Settings =
        toml::from_str(std::str::from_utf8(bytes).map_err(|e| invalid(e.to_string()))?)
            .map_err(|e| invalid(e.to_string()))?;
    if !(1..=8).contains(&settings.levels.len()) {
        return Err(invalid("expected 1..8 levels".into()));
    }
    let meshes = meshes.collect::<Vec<_>>();
    let mut previous = meshes.iter().map(|m| m.1.len()).sum::<usize>();
    let mut threshold = f32::INFINITY;
    let mut ratio = 1.;
    let mut lods = Vec::new();
    for target in settings.levels {
        if !(target.screen_size > 0.
            && target.screen_size < threshold
            && target.ratio > 0.
            && target.ratio < ratio
            && (0.0..=1.).contains(&target.max_error))
        {
            return Err(invalid(
                "expected decreasing positive screen_size and ratio < 1, max_error in 0..=1".into(),
            ));
        }
        threshold = target.screen_size;
        ratio = target.ratio;
        let mut parts = Vec::new();
        let mut size = 0;
        for &(vertices, indices, skin) in &meshes {
            check_cancel(cancel, path)?;
            let goal = 3 * ((indices.len() / 3) as f32 * ratio).floor().max(1.) as usize;
            let mut part = if goal >= indices.len() {
                indices.to_vec()
            } else {
                simplify(vertices, indices, skin, goal, target.max_error)
            };
            if part.is_empty() {
                part = indices.to_vec();
            }
            if part.len() > goal {
                warn(format_args!(
                    "{} LOD {threshold}: {} triangles, target {}",
                    path.display(),
                    part.len() / 3,
                    goal / 3
                ));
            }
            size += part.len();
            parts.push(part);
        }
        if size < previous {
            lods.push(ModelLod {
                screen_size: threshold,
                parts,
            });
            previous = size;
        } else {
            warn(format_args!(
                "{} LOD {threshold}: no reduction",
                path.display()
            ));
        }
    }
    Ok(lods)
}

// The standalone release builder does not install a log backend.
fn warn(message: std::fmt::Arguments<'_>) {
    if log::log_enabled!(log::Level::Warn) {
        log::warn!("{message}");
    } else {
        eprintln!("warning: {message}");
    }
}

impl meshopt::DecodePosition for ModelVertex {
    fn decode_position(&self) -> [f32; 3] {
        self.position
    }
}

fn simplify(
    vertices: &[ModelVertex],
    indices: &[u32],
    skin: Option<&ModelSkin>,
    goal: usize,
    error: f32,
) -> Vec<u32> {
    let mut attributes = Vec::with_capacity(vertices.len() * 9);
    let mut locks = vec![false; vertices.len()];
    for (i, v) in vertices.iter().enumerate() {
        attributes.extend(v.normal);
        attributes.extend(v.uv);
        if let Some(s) = skin {
            attributes.extend(s.weights[i]);
        }
    }
    // Weight channels are comparable only within the same joint set.
    if let Some(s) = skin {
        for tri in indices.as_chunks::<3>().0 {
            if tri
                .iter()
                .any(|&i| s.joints[i as usize] != s.joints[tri[0] as usize])
            {
                for &i in tri {
                    locks[i as usize] = true;
                }
            }
        }
    }
    let weights = &[0.5, 0.5, 0.5, 1., 1., 1., 1., 1., 1.][..if skin.is_some() { 9 } else { 5 }];
    meshopt::simplify_with_attributes_and_locks_decoder(
        indices,
        vertices,
        &attributes,
        weights,
        std::mem::size_of_val(weights),
        &locks,
        goal,
        error,
        meshopt::SimplifyOptions::empty(),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_a_skinned_grid_deterministically_without_dropping_a_material() {
        let vertices = (0..81)
            .map(|i| ModelVertex {
                position: [(i % 9) as f32, (i / 9) as f32, 0.],
                normal: [0., 0., 1.],
                uv: [(i % 9) as f32 / 8., (i / 9) as f32 / 8.],
                tangent: [1., 0., 0., 1.],
            })
            .collect::<Vec<_>>();
        let indices = (0..72)
            .filter(|i| i % 9 != 8)
            .flat_map(|i| [i, i + 1, i + 9, i + 1, i + 10, i + 9])
            .collect::<Vec<_>>();
        let skin = ModelSkin {
            joints: vec![[0; 4]; 81],
            weights: vec![[1., 0., 0., 0.]; 81],
        };
        let parts: [Part; 2] = [
            (&vertices, &indices, Some(&skin)),
            (&vertices, &indices[..3], Some(&skin)),
        ];
        let run = |bytes: &[u8]| {
            generate(
                bytes,
                Path::new("grid.glb"),
                parts.into_iter(),
                &AtomicBool::new(false),
            )
        };
        // First two targets round to the same count. Only the first threshold survives.
        let settings = br#"levels=[
            {screen_size=0.4,ratio=0.501,max_error=1.0},
            {screen_size=0.3,ratio=0.5,max_error=1.0},
            {screen_size=0.1,ratio=0.2,max_error=1.0}
        ]"#;
        let lods = run(settings).unwrap();
        assert_eq!(lods, run(settings).unwrap());
        assert_eq!(
            lods.iter().map(|l| l.screen_size).collect::<Vec<_>>(),
            [0.4, 0.1]
        );
        assert!(lods[0].parts[0].len() < indices.len());
        assert_eq!(lods[0].parts[1], indices[..3]);
        assert!(
            lods[0].parts[0]
                .iter()
                .all(|&i| (i as usize) < skin.weights.len())
        );
        for invalid in [
            "levels=[]",
            "levels=[{screen_size=nan,ratio=0.5,max_error=0.1}]",
            "levels=[{screen_size=0.5,ratio=1.0,max_error=0.1}]",
            "levels=[{screen_size=0.1,ratio=0.5,max_error=0.1},{screen_size=0.2,ratio=0.2,max_error=0.5}]",
        ] {
            assert!(run(invalid.as_bytes()).is_err());
        }
    }
}
