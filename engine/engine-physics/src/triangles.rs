use crate::{Aabb, HeightField, TriMesh};
use glam::Vec3;

pub(crate) enum Triangles<'a> {
    Mesh(&'a TriMesh),
    HeightField(&'a HeightField),
}

impl Triangles<'_> {
    pub(crate) fn query_aabb(&self, bounds: Aabb) -> Vec<u32> {
        match self {
            Self::Mesh(mesh) => mesh.query_aabb(bounds),
            Self::HeightField(field) => field.query_aabb(bounds),
        }
    }

    pub(crate) fn triangle(&self, id: u32) -> [Vec3; 3] {
        match self {
            Self::Mesh(mesh) => mesh.triangles()[id as usize].map(|i| mesh.vertices()[i as usize]),
            Self::HeightField(field) => field.triangle(id),
        }
    }
}
