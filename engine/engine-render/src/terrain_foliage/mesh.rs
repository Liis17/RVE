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
        .then_some(Part {
            index_count: mesh.index_count,
            bounds: mesh.bounds?,
            tree: tree_stream(material, mesh).is_some(),
        })
    })
}
/// Whether any resolved type needs the tree pipelines.
pub(crate) fn has_tree_parts(renderer: &Renderer, types: &[super::FoliageType]) -> bool {
    types
        .iter()
        .filter(|ty| ty.kind == Some(super::FoliageKind::Mesh))
        .flat_map(|ty| &ty.mesh_parts)
        .any(|(mesh, material)| {
            draw_part(&renderer.meshes, &renderer.materials, *mesh, *material)
                .is_ok_and(|(mesh, material)| tree_stream(material, mesh).is_some())
        })
}
#[derive(Clone, Copy)]
struct Part {
    index_count: u32,
    bounds: LocalBounds,
    /// Drawn by the tree shader, see `tree_stream`.
    tree: bool,
}
fn resolve_with(
    types: &mut [super::FoliageType],
    mut lookup: impl FnMut(MeshId, MaterialId) -> Option<Part>,
) -> Vec<[u32; 4]> {
    // Keep the first 256 commands reserved for cards, preserving their type-id offsets.
    let mut parts = vec![[0; 4]; 256];
    for ty in types {
        parts[ty.id as usize][3] = ty.id as u32;
        let billboard = ty
            .billboard
            .filter(|_| ty.billboard_distance < ty.max_distance)
            .and_then(|(mesh, material)| lookup(mesh, material));
        if billboard.is_none() || ty.kind != Some(super::FoliageKind::Mesh) {
            ty.billboard = None;
            ty.billboard_distance = 0.0;
        }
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
            ty.billboard = None;
            ty.billboard_distance = 0.0;
            continue;
        };
        let shadow: Option<Vec<_>> = ty
            .shadow_parts
            .iter()
            .map(|&(mesh, material)| lookup(mesh, material).filter(|part| part.tree))
            .collect();
        let shadow = shadow
            .filter(|_| ty.billboard.is_some())
            .unwrap_or_else(|| {
                ty.shadow_parts.clear();
                Vec::new()
            });
        ty.local_bounds = bounds(resolved.iter().chain(&shadow).map(|part| part.bounds));
        // Tree bounds already contain the bend of the tree itself, which replaces the type bend.
        if resolved.iter().all(|part| part.tree) {
            ty.wind_bend = 0.0;
        }
        for part in resolved.into_iter().chain(shadow) {
            parts.push([part.index_count, 0, 0, ty.id as u32]);
        }
        if ty.billboard_distance > 0.0 {
            let range = super::cull::FAR_RANGE as u32 + ty.id as u32;
            parts.push([billboard.unwrap().index_count, 0, 0, range]);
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
        let parts = resolve_with(&mut types, |mesh, _| {
            Some(part(12 + mesh.0 as u32 * 6, b, false))
        });
        assert_eq!(&parts[256..], &[[12, 0, 0, 7], [18, 0, 0, 7]]);
        assert_eq!(types[0].local_bounds, [b.min, b.max]);
        for missing in [(None, Some(MaterialId(0))), (Some(MeshId(0)), None)] {
            let mut types = [ty.clone()];
            types[0].mesh_parts[1] = missing;
            assert_eq!(
                resolve_with(&mut types, |_, _| Some(part(12, b, false))).len(),
                256
            );
            assert_eq!(types[0].kind, None);
        }
    }
    #[test]
    fn a_billboard_is_the_last_part_and_an_unusable_one_leaves_the_mesh_at_any_distance() {
        let mut ty = super::super::tests::ty(7);
        ty.kind = Some(super::super::FoliageKind::Mesh);
        ty.mesh_parts = vec![(Some(MeshId(0)), Some(MaterialId(0)))];
        ty.billboard_distance = 60.;
        ty.billboard = Some((MeshId(1), MaterialId(1)));
        let b = LocalBounds {
            min: [-1.; 3],
            max: [1.; 3],
        };
        let resolve = |mut ty: super::super::FoliageType, last: usize| {
            let parts = resolve_with(std::slice::from_mut(&mut ty), |mesh, _| {
                (mesh.0 <= last).then(|| part(12 + mesh.0 as u32 * 6, b, false))
            });
            (parts[256..].to_vec(), ty.billboard_distance)
        };
        let far = super::super::cull::FAR_RANGE as u32 + 7;
        assert_eq!(
            resolve(ty.clone(), 1),
            (vec![[12, 0, 0, 7], [18, 0, 0, far]], 60.)
        );
        let mesh_only = (vec![[12, 0, 0, 7]], 0.);
        assert_eq!(resolve(ty.clone(), 0), mesh_only);
        let mut covered = ty.clone();
        covered.max_distance = 60.;
        assert_eq!(resolve(covered, 1), mesh_only);
        ty.billboard = None;
        assert_eq!(resolve(ty, 1), mesh_only);
    }
    #[test]
    fn shadow_parts_need_a_billboard_and_tree_surfaces() {
        let mut ty = super::super::tests::ty(7);
        ty.kind = Some(super::super::FoliageKind::Mesh);
        ty.mesh_parts = vec![(Some(MeshId(0)), Some(MaterialId(0)))];
        ty.billboard_distance = 60.;
        ty.billboard = Some((MeshId(1), MaterialId(1)));
        ty.shadow_parts = vec![(MeshId(2), MaterialId(0))];
        let bounds = |x: f32| LocalBounds {
            min: [-x; 3],
            max: [x; 3],
        };
        let resolve = |mut ty: super::super::FoliageType, tree: bool| {
            let parts = resolve_with(std::slice::from_mut(&mut ty), |mesh, _| {
                let side = 1. + mesh.0 as f32;
                Some(part(12 + mesh.0 as u32 * 6, bounds(side), tree))
            });
            (parts[256..].to_vec(), ty)
        };
        let far = super::super::cull::FAR_RANGE as u32 + 7;
        let (parts, resolved) = resolve(ty.clone(), true);
        assert_eq!(parts, [[12, 0, 0, 7], [24, 0, 0, 7], [18, 0, 0, far]]);
        assert_eq!(resolved.local_bounds, [[-3.; 3], [3.; 3]]);
        let (parts, resolved) = resolve(ty.clone(), false);
        assert_eq!(parts, [[12, 0, 0, 7], [18, 0, 0, far]]);
        assert!(resolved.shadow_parts.is_empty());
        ty.billboard = None;
        let (parts, resolved) = resolve(ty, true);
        assert_eq!(parts, [[12, 0, 0, 7]]);
        assert!(resolved.shadow_parts.is_empty());
    }
    fn part(index_count: u32, bounds: LocalBounds, tree: bool) -> Part {
        Part {
            index_count,
            bounds,
            tree,
        }
    }
    #[test]
    fn tree_types_are_culled_by_their_own_bend_instead_of_the_type_bend() {
        let vertices = [[0., 0., 0.], [1., 8., 0.]].map(|position| Vertex {
            position,
            ..Vertex::default()
        });
        let stream = [
            TreeVertex::default(),
            TreeVertex {
                bend: 2.,
                flutter: 0.5,
                phase: 0.,
            },
        ];
        let moving = crate::tree::wind_bounds(&vertices, &stream).unwrap();
        let storm = Wind {
            strength: 50.,
            gust_strength: 1.,
            ..Wind::default()
        };
        let mut ty = super::super::tests::ty(7);
        ty.kind = Some(super::super::FoliageKind::Mesh);
        ty.mesh_parts = vec![(Some(MeshId(0)), Some(MaterialId(0))); 2];
        ty.scale = [1., 1.5];
        let resolved = |trees: [bool; 2]| {
            let mut types = [ty.clone()];
            let mut trees = trees.into_iter();
            resolve_with(&mut types, |_, _| {
                Some(part(12, moving, trees.next().unwrap()))
            });
            types[0].clone()
        };
        let tree = resolved([true; 2]);
        assert_eq!(tree.local_bounds, [moving.min, moving.max]);
        assert_eq!(tree.wind_bend, 0.);
        let radius = super::super::radius(&tree, storm);
        assert_eq!(radius, super::super::radius(&tree, Wind::default()));
        // The farthest vertex with its full bend stays inside at the largest scale.
        assert!(radius >= 1.5 * ((1f32 + 2.5).powi(2) + (8f32 + 2.5).powi(2)).sqrt());
        // A static part still needs the bend of the type.
        for trees in [[false, true], [false, false]] {
            assert_eq!(resolved(trees).wind_bend, ty.wind_bend);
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
                    Some(Part {
                        index_count: 36,
                        bounds: LocalBounds {
                            min: [-1.; 3],
                            max: [1.; 3],
                        },
                        tree: false,
                    })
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
