//! A crown owns its falling card mesh. The card reuses the crown material.
use crate::{
    MaterialId, MeshId, RenderError, Renderer, TerrainFrame, Vertex, terrain_foliage::Instance,
};
use engine_core::position::ViewOrigin;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub rate: f32,
    pub lifetime: f32,
    pub size: f32,
    pub atlas: bool,
    pub collisions: bool,
}
pub struct Source {
    pub settings: Settings,
    pub card: MeshId,
    pub points: Vec<[f32; 3]>,
}

fn card(vertices: &[Vertex], atlas: bool) -> [Vertex; 4] {
    let mut color = [0.; 3];
    for vertex in vertices {
        for (sum, value) in color.iter_mut().zip(vertex.color) {
            *sum += value;
        }
    }
    let color = color.map(|v| v / vertices.len() as f32);
    let span = if atlas { 0.5 } else { 1. };
    [[0., 0.], [1., 0.], [1., 1.], [0., 1.]].map(|[u, v]| Vertex {
        position: [u - 0.5, 0.5 - v, 0.],
        normal: [0., 0., 1.],
        uv: [u * span, v * span],
        color,
        tangent: [1., 0., 0., 1.],
    })
}

impl Renderer {
    pub fn leaf_source(&self, id: MeshId) -> Option<&Source> {
        self.meshes.get(id.0)?.as_ref()?.leaves.as_deref()
    }
    pub fn attach_leaves(
        &mut self,
        id: MeshId,
        vertices: &[Vertex],
        settings: Settings,
    ) -> Result<(), RenderError> {
        if vertices.is_empty()
            || !self
                .meshes
                .get(id.0)
                .and_then(Option::as_ref)
                .is_some_and(|m| m.tree.is_some() && m.leaves.is_none())
        {
            return Err(RenderError::InvalidMesh("expected a fresh crown mesh"));
        }
        let card = self.create_mesh(&card(vertices, settings.atlas), &[0, 2, 1, 0, 3, 2])?;
        let points = vertices
            .iter()
            .step_by(vertices.len().div_ceil(128))
            .map(|v| v.position)
            .collect();
        self.meshes[id.0].as_mut().unwrap().leaves = Some(Box::new(Source {
            settings,
            card,
            points,
        }));
        Ok(())
    }

    /// Leaf-shedding instances near `eye`. Their positions are relative to the terrain origin and
    /// never depend on the view.
    pub fn terrain_leaf_sources(
        &self,
        frame: TerrainFrame,
        origin: ViewOrigin,
        eye: [f32; 3],
        mut visit: impl FnMut(MeshId, Option<MaterialId>, Instance, f32),
    ) {
        let Ok(resource) = self.terrain_resource(frame.id) else {
            return;
        };
        let Some(offset) = frame.origin.relative_to(origin) else {
            return;
        };
        let eye: [f32; 3] =
            std::array::from_fn(|axis| (f64::from(eye[axis]) - offset[axis]) as f32);
        let width = resource.cell_size * 256.;
        for (&coord, chunk) in &resource.chunks {
            if chunk.leaf_sources.is_empty()
                || [0, 2].into_iter().zip(coord).any(|(axis, c)| {
                    let local = eye[axis] - c as f32 * width;
                    local < -40. || local > width + 40.
                })
            {
                continue;
            }
            for inst in chunk.leaf_sources.iter().copied() {
                let distance = (inst.position[0] - eye[0]).hypot(inst.position[2] - eye[2]);
                if distance > 40. {
                    continue;
                }
                let Some(ty) = resource
                    .foliage_types
                    .iter()
                    .find(|t| u32::from(t.id) == inst.type_id)
                else {
                    continue;
                };
                if distance > ty.max_distance {
                    continue;
                }
                for &(mesh, material) in &ty.mesh_parts {
                    if let Some(id) = mesh
                        && self.leaf_source(id).is_some()
                    {
                        visit(id, material, inst, ty.align_to_normal);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cards_use_one_atlas_cell_or_full_png() {
        let v = Vertex {
            position: [0.; 3],
            normal: [0.; 3],
            uv: [0.; 2],
            color: [0.3; 3],
            tangent: [0.; 4],
        };
        assert_eq!(card(&[v], true)[2].uv, [0.5; 2]);
        assert_eq!(card(&[v], false)[2].uv, [1.; 2]);
        assert_eq!(card(&[v], true)[0].color, v.color);
    }
}
