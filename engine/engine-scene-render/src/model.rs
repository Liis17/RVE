//! Перевод частей модели `engine-assets` в меши и материалы renderer.

use engine_assets::{ModelAlphaMode, ModelMaterial, ModelMesh, ModelTreeKind};
use engine_render::{AlphaMode, MeshId, RenderError, Renderer, TreeSurface, TreeVertex, Vertex};

/// Вершины части модели; у дерева цвет вершины берётся из его данных, у остальных он белый.
pub fn model_vertices(mesh: &ModelMesh) -> Vec<Vertex> {
    let tree = mesh.tree.as_deref().unwrap_or_default();
    mesh.vertices
        .iter()
        .enumerate()
        .map(|(index, vertex)| Vertex {
            position: vertex.position,
            normal: vertex.normal,
            uv: vertex.uv,
            color: tree.get(index).map_or([1.0; 3], |tree| tree.color),
            tangent: vertex.tangent,
        })
        .collect()
}

/// Данные ветра части дерева; `None` у остальных моделей.
pub fn model_tree_vertices(mesh: &ModelMesh) -> Option<Vec<TreeVertex>> {
    Some(
        mesh.tree
            .as_ref()?
            .iter()
            .map(|vertex| TreeVertex {
                bend: vertex.bend,
                flutter: vertex.flutter,
                phase: vertex.phase,
            })
            .collect(),
    )
}

/// Создаёт меш части без скиннинга: дерево получает данные ветра.
pub fn create_model_mesh(renderer: &mut Renderer, mesh: &ModelMesh) -> Result<MeshId, RenderError> {
    let vertices = model_vertices(mesh);
    match model_tree_vertices(mesh) {
        Some(tree) => {
            let id = renderer.create_tree_mesh(&vertices, &tree, &mesh.indices)?;
            if let Some(fall) = mesh.material.tree.and_then(|surface| surface.fall)
                && let Err(error) = renderer.attach_leaves(
                    id,
                    &vertices,
                    engine_render::leaves::Settings {
                        rate: fall.rate,
                        lifetime: fall.lifetime,
                        collisions: fall.collisions,
                        size: fall.size,
                        atlas: fall.atlas,
                    },
                )
            {
                renderer.destroy_mesh(id)?;
                return Err(error);
            }
            Ok(id)
        }
        None => renderer.create_mesh(&vertices, &mesh.indices),
    }
}

/// Поверхность шейдера деревьев. Она описывает меш, а не вид: назначенный на часть Lit-материал
/// сохраняет её, иначе эта часть перестала бы качаться вместе с остальными.
pub fn model_tree_surface(material: &ModelMaterial) -> Option<TreeSurface> {
    material.tree.map(|tree| TreeSurface {
        leaves: tree.kind == ModelTreeKind::Leaves,
        pixelated: tree.pixelated,
        translucency: tree.translucency,
    })
}

pub fn model_alpha_mode(mode: ModelAlphaMode) -> AlphaMode {
    match mode {
        ModelAlphaMode::Opaque => AlphaMode::Opaque,
        ModelAlphaMode::Blend => AlphaMode::Blend,
        ModelAlphaMode::Mask { cutoff } => AlphaMode::Mask { cutoff },
    }
}

/// Upload a scene part with one shared vertex stream for all embedded levels.
pub fn create_scene_part(
    renderer: &mut Renderer,
    model: &engine_assets::Model,
    part: usize,
    animated: bool,
) -> Result<MeshId, RenderError> {
    let mesh = &model.meshes[part];
    let skin = mesh
        .skin
        .as_ref()
        .zip(model.skeleton.as_ref())
        .filter(|_| animated);
    if model.lods.is_empty() && skin.is_none() {
        return create_model_mesh(renderer, mesh);
    }
    let lods = model
        .lods
        .iter()
        .map(|lod| lod.parts[part].as_slice())
        .collect::<Vec<_>>();
    let weights = skin.map(|(skin, skeleton)| {
        let vertices = skin
            .joints
            .iter()
            .zip(&skin.weights)
            .map(|(joints, weights)| engine_render::SkinVertex {
                joints: *joints,
                weights: *weights,
            })
            .collect::<Vec<_>>();
        (vertices, skeleton.joints.len() as u32)
    });
    renderer.create_mesh_with_lods(
        &model_vertices(mesh),
        &mesh.indices,
        weights.as_ref().map(|(v, n)| (v.as_slice(), *n)),
        &lods,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::{ModelTreeSurface, ModelTreeVertex, ModelVertex};

    #[test]
    fn tree_parts_keep_vertex_colors_wind_and_mask() {
        let vertex = ModelVertex {
            position: [1.0, 2.0, 3.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.25, 0.5],
            tangent: [1.0, 0.0, 0.0, 1.0],
        };
        let mut mesh = ModelMesh {
            vertices: vec![vertex; 3],
            indices: vec![0, 1, 2],
            material: ModelMaterial::default(),
            skin: None,
            tree: None,
        };
        assert!(
            model_vertices(&mesh)
                .iter()
                .all(|vertex| vertex.color == [1.0; 3])
        );
        assert_eq!(model_tree_vertices(&mesh), None);
        assert_eq!(model_tree_surface(&mesh.material), None);

        mesh.tree = Some(vec![
            ModelTreeVertex {
                color: [0.1, 0.4, 0.2],
                bend: 0.3,
                flutter: 0.05,
                phase: 0.7,
            };
            3
        ]);
        mesh.material.tree = Some(ModelTreeSurface {
            fall: None,
            kind: ModelTreeKind::Leaves,
            pixelated: true,
            translucency: 0.4,
        });
        let vertices = model_vertices(&mesh);
        assert_eq!(vertices[2].color, [0.1, 0.4, 0.2]);
        assert_eq!(vertices[2].position, vertex.position);
        assert_eq!(
            model_tree_vertices(&mesh).unwrap()[1],
            TreeVertex {
                bend: 0.3,
                flutter: 0.05,
                phase: 0.7,
            }
        );
        assert_eq!(
            model_tree_surface(&mesh.material),
            Some(TreeSurface {
                leaves: true,
                pixelated: true,
                translucency: 0.4,
            })
        );
        assert_eq!(
            model_alpha_mode(ModelAlphaMode::Mask { cutoff: 0.3 }),
            AlphaMode::Mask { cutoff: 0.3 }
        );
    }
}
