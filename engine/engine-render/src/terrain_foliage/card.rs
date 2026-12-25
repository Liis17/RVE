//! Card draw shader ABI shared by scene and shadow recording.
use super::FoliageType;
/// Set 3: candidates, pass list, card types and GPU cull ranges.
pub const STORAGE_BINDINGS: [u32; 4] = [0, 1, 2, 3];
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PushConstants {
    /// Cascade/local layer for shadow variants; zero for the main view.
    pub pass_index: u32,
    pub type_id: u32,
    /// Index of the GPU cull range; indirect first_instance must be zero.
    pub list_offset: u32,
    /// Record in the shared material table; only the bindless shaders read it.
    pub material_index: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TypeGpu {
    /// Width (of a mesh: radius around its vertical axis), height, align_to_normal, wind_bend.
    pub shape: [f32; 4],
    /// Max distance, fade distance, alpha cutoff, gust frequency.
    pub distance_cutoff: [f32; 4],
    /// Direction x/z, strength, gust amplitude.
    pub wind: [f32; 4],
    /// Advected noise phase x/z, local minimum y, inverse local height.
    pub wind_shape: [f32; 4],
    pub previous_wind: [f32; 4],
    /// Previous phase x/z, gust frequency, billboard distance.
    pub previous_time: [f32; 4],
}
impl From<&FoliageType> for TypeGpu {
    fn from(t: &FoliageType) -> Self {
        Self {
            shape: [
                if t.kind == Some(super::FoliageKind::Mesh) {
                    let side = |axis: usize| {
                        t.local_bounds[0][axis]
                            .abs()
                            .max(t.local_bounds[1][axis].abs())
                    };
                    side(0).max(side(2)).max(1e-3)
                } else {
                    t.width
                },
                t.height,
                t.align_to_normal,
                t.wind_bend,
            ],
            wind: [0.; 4],
            previous_wind: [0.; 4],
            previous_time: [0.; 4],
            wind_shape: [
                0.,
                0.,
                t.local_bounds[0][1],
                if t.local_bounds[1][1] > t.local_bounds[0][1] {
                    1. / (t.local_bounds[1][1] - t.local_bounds[0][1])
                } else {
                    0.
                },
            ],
            distance_cutoff: [
                t.max_distance,
                t.fade_distance,
                if t.kind == Some(super::FoliageKind::Mesh) {
                    0.0
                } else {
                    t.alpha_cutoff
                },
                0.0,
            ],
        }
    }
}
/// Shared two crossed quads, based at y=0. Vertex layout: position xyz, uv.
pub const VERTICES: [[f32; 5]; 8] = [
    [-0.5, 0., 0., 0., 1.],
    [0.5, 0., 0., 1., 1.],
    [0.5, 1., 0., 1., 0.],
    [-0.5, 1., 0., 0., 0.],
    [0., 0., -0.5, 0., 1.],
    [0., 0., 0.5, 1., 1.],
    [0., 1., 0.5, 1., 0.],
    [0., 1., -0.5, 0., 0.],
];
pub const INDICES: [u32; 12] = [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;
    #[test]
    fn draw_shader_layout() {
        assert_eq!(STORAGE_BINDINGS, [0, 1, 2, 3]);
        assert_eq!(size_of::<PushConstants>(), 16);
        assert_eq!(offset_of!(PushConstants, type_id), 4);
        assert_eq!(offset_of!(PushConstants, list_offset), 8);
        assert_eq!(offset_of!(PushConstants, material_index), 12);
        assert_eq!(size_of::<TypeGpu>(), 96);
        assert_eq!(offset_of!(TypeGpu, wind_shape), 48);
        assert_eq!(offset_of!(TypeGpu, previous_wind), 64);
        assert_eq!(offset_of!(TypeGpu, previous_time), 80);
        assert_eq!(offset_of!(TypeGpu, distance_cutoff), 16);
        assert_eq!(size_of::<[f32; 5]>(), 20);
    }
    #[test]
    fn a_mesh_passes_the_radius_of_its_crown_as_width() {
        let mut ty = super::super::tests::ty(3);
        ty.width = 7.;
        ty.local_bounds = [[-1., 0., -4.], [3., 9., 2.]];
        assert_eq!(TypeGpu::from(&ty).shape[0], 7.);
        ty.kind = Some(super::super::FoliageKind::Mesh);
        assert_eq!(TypeGpu::from(&ty).shape[0], 4.);
        ty.local_bounds = [[0.; 3], [0., 9., 0.]];
        assert!(TypeGpu::from(&ty).shape[0] > 0.);
    }
    #[test]
    fn crossed_quads_have_nonzero_area_and_full_uv_coverage() {
        for tri in INDICES.as_chunks::<3>().0 {
            let a = VERTICES[tri[0] as usize];
            let b = VERTICES[tri[1] as usize];
            let c = VERTICES[tri[2] as usize];
            let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                ab[1] * ac[2] - ab[2] * ac[1],
                ab[2] * ac[0] - ab[0] * ac[2],
                ab[0] * ac[1] - ab[1] * ac[0],
            ];
            assert_eq!(cross.iter().map(|v| v * v).sum::<f32>(), 1.0);
        }
        for quad in VERTICES.as_chunks::<4>().0 {
            assert_eq!(quad.iter().filter(|v| v[1] == 0.0).count(), 2);
            for uv in [[0., 0.], [0., 1.], [1., 0.], [1., 1.]] {
                assert!(quad.iter().any(|v| v[3..] == uv));
            }
        }
    }
}
