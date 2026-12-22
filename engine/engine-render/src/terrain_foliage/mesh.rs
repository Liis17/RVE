//! Resolve static model parts before scatter/cull preparation.
use crate::*;
pub(crate) fn supported(skinned: bool, alpha: AlphaMode, custom: bool) -> bool {
    !skinned && alpha != AlphaMode::Blend && !custom
}
/// A terrain may outlive resources which were valid when its parts were resolved.
pub(crate) fn draw_part<'a, M, T>(
    meshes: &'a [Option<M>],
    materials: &'a [Option<T>],
    mesh: Option<MeshId>,
    material: Option<MaterialId>,
) -> Result<(&'a M, &'a T), RenderError> {
    let mesh = mesh
        .and_then(|id| meshes.get(id.0))
        .and_then(Option::as_ref)
        .ok_or(RenderError::InvalidState("foliage mesh no longer exists"))?;
    let material = material
        .and_then(|id| materials.get(id.0))
        .and_then(Option::as_ref)
        .ok_or(RenderError::InvalidState(
            "foliage material no longer exists",
        ))?;
    Ok((mesh, material))
}

pub(crate) fn resolve(renderer: &Renderer, types: &mut [super::FoliageType]) -> Vec<[u32; 4]> {
    resolve_with(types, |mesh, material| {
        let mesh = renderer.meshes.get(mesh.0)?.as_ref()?;
        let material = renderer.materials.get(material.0)?.as_ref()?;
        supported(
            mesh.skin.is_some(),
            material.alpha_mode,
            material.shader.is_some(),
        )
        .then_some((mesh.index_count, mesh.bounds?))
    })
}
fn resolve_with(
    types: &mut [super::FoliageType],
    mut lookup: impl FnMut(MeshId, MaterialId) -> Option<(u32, LocalBounds)>,
) -> Vec<[u32; 4]> {
    // Keep the first 256 commands reserved for cards, preserving their type-id offsets.
    let mut parts = vec![[0; 4]; 256];
    for ty in types {
        parts[ty.id as usize][3] = ty.id as u32;
        if ty.kind == Some(super::FoliageKind::Card) {
            parts[ty.id as usize][0] = 12;
        }
        if ty.kind != Some(super::FoliageKind::Mesh) {
            continue;
        }
        let resolved: Option<Vec<_>> = ty
            .mesh_parts
            .iter()
            .map(|(mesh, material)| lookup((*mesh)?, (*material)?))
            .collect();
        let Some(resolved) = resolved.filter(|v| !v.is_empty()) else {
            log::warn!(
                "Skipping unsupported or unresolved foliage mesh type {}",
                ty.id
            );
            ty.kind = None;
            continue;
        };
        ty.local_bounds = bounds(resolved.iter().map(|(_, b)| *b));
        for (count, _) in resolved {
            parts.push([count, 0, 0, ty.id as u32]);
        }
    }
    parts
}
fn bounds(values: impl Iterator<Item = LocalBounds>) -> [[f32; 3]; 2] {
    let mut out = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
    for b in values {
        for (i, _) in b.min.iter().enumerate() {
            out[0][i] = out[0][i].min(b.min[i]);
            out[1][i] = out[1][i].max(b.max[i]);
        }
    }
    out
}
#[cfg(test)]
mod tests {
    #[test]
    fn drawing_resolved_parts_rejects_deleted_resources_without_panicking() {
        let mut meshes = vec![Some(12)];
        let mut materials = vec![Some(34)];
        assert_eq!(
            draw_part(&meshes, &materials, Some(MeshId(0)), Some(MaterialId(0))).unwrap(),
            (&12, &34)
        );
        meshes[0] = None;
        assert!(matches!(
            draw_part(&meshes, &materials, Some(MeshId(0)), Some(MaterialId(0))),
            Err(RenderError::InvalidState(_))
        ));
        meshes[0] = Some(12);
        materials[0] = None;
        assert!(matches!(
            draw_part(&meshes, &materials, Some(MeshId(0)), Some(MaterialId(0))),
            Err(RenderError::InvalidState(_))
        ));
        assert!(draw_part(&meshes, &materials, Some(MeshId(99)), Some(MaterialId(0))).is_err());
        assert!(draw_part(&meshes, &materials, Some(MeshId(0)), Some(MaterialId(99))).is_err());
        assert!(draw_part(&meshes, &materials, None, None).is_err());
    }

    use super::*;
    #[test]
    fn rejects_unsupported_mesh_materials() {
        assert!(supported(false, AlphaMode::Opaque, false));
        assert!(supported(false, AlphaMode::Mask { cutoff: 0.5 }, false));
        assert!(!supported(true, AlphaMode::Opaque, false));
        assert!(!supported(false, AlphaMode::Blend, false));
        assert!(!supported(false, AlphaMode::Opaque, true));
    }
    #[test]
    fn resolves_real_parts_and_rejects_missing_bindings_atomically() {
        let mut ty = super::super::tests::ty(7);
        ty.kind = Some(super::super::FoliageKind::Mesh);
        ty.mesh_parts = vec![
            (Some(MeshId(0)), Some(MaterialId(0))),
            (Some(MeshId(1)), Some(MaterialId(1))),
        ];
        let b = LocalBounds {
            min: [-2., -1., -3.],
            max: [4., 3., 2.],
        };
        let mut types = [ty.clone()];
        let parts = resolve_with(&mut types, |mesh, _| Some((12 + mesh.0 as u32 * 6, b)));
        assert_eq!(&parts[256..], &[[12, 0, 0, 7], [18, 0, 0, 7]]);
        assert_eq!(types[0].local_bounds, [b.min, b.max]);
        for missing in [(None, Some(MaterialId(0))), (Some(MeshId(0)), None)] {
            let mut types = [ty.clone()];
            types[0].mesh_parts[1] = missing;
            assert_eq!(resolve_with(&mut types, |_, _| Some((12, b))).len(), 256);
            assert_eq!(types[0].kind, None);
        }
    }
    #[test]
    fn model_bounds_cover_all_parts() {
        assert_eq!(
            bounds(
                [
                    LocalBounds {
                        min: [-2., 0., -1.],
                        max: [1., 3., 1.]
                    },
                    LocalBounds {
                        min: [0., -1., -3.],
                        max: [4., 2., 2.]
                    }
                ]
                .into_iter()
            ),
            [[-2., -1., -3.], [4., 3., 2.]]
        );
    }
}

#[cfg(test)]
mod draw_tests {
    use super::*;
    use crate::terrain_foliage::card_gpu::{Pass, draw_route};
    #[test]
    fn mesh_parts_share_main_list_and_only_casters_enter_shadow_lists() {
        for count in [0, 1, 3] {
            for caster in [false, true] {
                let mut ty = crate::terrain_foliage::tests::ty(7);
                ty.kind = Some(crate::terrain_foliage::FoliageKind::Mesh);
                ty.mesh_parts = vec![(Some(MeshId(0)), Some(MaterialId(0))); count];
                let parts = resolve_with(&mut [ty], |_, _| {
                    Some((
                        36,
                        LocalBounds {
                            min: [-1.; 3],
                            max: [1.; 3],
                        },
                    ))
                });
                for (pass, early, expected) in [
                    (Pass::Prepass, true, count),
                    (Pass::Prepass, false, 0),
                    (Pass::Opaque, false, count),
                    (Pass::Sun, true, if caster { count } else { 0 }),
                    (Pass::Local, true, if caster { count } else { 0 }),
                ] {
                    let commands = parts[256..]
                        .iter()
                        .filter(|_| draw_route(pass, early, caster, 0, 4, 8).is_some())
                        .count();
                    assert_eq!(commands, expected);
                }
            }
        }
    }
}
