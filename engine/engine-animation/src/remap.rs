//! Перенос палитры skinning на скелет другой модели (уровня LOD) по именам костей.

use crate::skeleton::Skeleton;
use engine_assets::ModelSkeleton;
use glam::Mat4;
use std::collections::HashMap;

/// Перевод палитры базовой модели в палитру модели уровня LOD с тем же скелетом.
///
/// Палитра базовой модели хранит `world(node) · inverse_bind_base`, поэтому мировая матрица
/// кости восстанавливается умножением на обратную inverse bind. Кость уровня ищется среди костей
/// базовой модели по имени узла; порядок и число костей уровня могут отличаться.
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteRemap {
    base_joint_count: usize,
    /// Для каждой кости уровня: индекс кости базовой палитры и поправка
    /// `inverse(inverse_bind_base) · inverse_bind_lod`.
    joints: Vec<(usize, Mat4)>,
}

impl PaletteRemap {
    /// Строит перевод; `None`, если у уровня нет костей, кость уровня не найдена среди костей
    /// базовой модели или inverse bind базовой кости вырождена.
    pub fn new(base: &ModelSkeleton, lod: &ModelSkeleton) -> Option<Self> {
        Self::build(
            base.joints.len(),
            lod,
            |index| {
                base.nodes
                    .get(base.joints[index].node)
                    .map(|node| node.name.as_str())
            },
            |index| Mat4::from_cols_array_2d(&base.joints[index].inverse_bind),
        )
    }

    /// A newly spawned mesh can bind to an already running parent without reloading its model.
    pub(crate) fn from_skeleton(base: &Skeleton, target: &ModelSkeleton) -> Option<Self> {
        if target.joints.iter().any(|joint| {
            let determinant = Mat4::from_cols_array_2d(&joint.inverse_bind).determinant();
            !determinant.is_finite() || determinant == 0.0
        }) {
            return None;
        }
        Self::build(
            base.joints().len(),
            target,
            |index| {
                base.nodes()
                    .get(base.joints()[index].node)
                    .map(|node| node.name.as_str())
            },
            |index| base.joints()[index].inverse_bind,
        )
    }

    fn build<'a>(
        base_joint_count: usize,
        lod: &ModelSkeleton,
        joint_name: impl Fn(usize) -> Option<&'a str>,
        inverse_bind: impl Fn(usize) -> Mat4,
    ) -> Option<Self> {
        if lod.joints.is_empty() {
            return None;
        }
        // Duplicate names resolve to the first joint in palette order, not node order.
        let mut by_name = HashMap::with_capacity(base_joint_count);
        for index in 0..base_joint_count {
            if let Some(name) = joint_name(index) {
                by_name.entry(name).or_insert(index);
            }
        }
        let joints = lod
            .joints
            .iter()
            .map(|joint| {
                let name = &lod.nodes.get(joint.node)?.name;
                let &index = by_name.get(name.as_str())?;
                let base_inverse_bind = inverse_bind(index);
                let determinant = base_inverse_bind.determinant();
                // A small uniform scale also has a small determinant, even for a well-conditioned rig.
                if !determinant.is_finite() || determinant == 0.0 {
                    return None;
                }
                let correction =
                    base_inverse_bind.inverse() * Mat4::from_cols_array_2d(&joint.inverse_bind);
                correction.is_finite().then_some((index, correction))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            base_joint_count,
            joints,
        })
    }

    /// Число костей палитры уровня.
    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    pub(crate) fn source_joint(&self, joint: usize) -> Option<usize> {
        self.joints.get(joint).map(|&(index, _)| index)
    }

    /// Пишет палитру уровня в `out`; `false` и пустой `out`, если длина базовой палитры не
    /// совпадает со скелетом, по которому построен перевод.
    pub fn apply(&self, base: &[[[f32; 4]; 4]], out: &mut Vec<[[f32; 4]; 4]>) -> bool {
        out.clear();
        if base.len() != self.base_joint_count {
            return false;
        }
        out.extend(self.joints.iter().map(|(index, correction)| {
            (Mat4::from_cols_array_2d(&base[*index]) * *correction).to_cols_array_2d()
        }));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::PaletteRemap;
    use engine_assets::{ModelInheritMode, ModelJoint, ModelNode, ModelSkeleton, ModelTransform};
    use glam::{Mat4, Vec3};

    fn node(name: &str) -> ModelNode {
        ModelNode {
            name: name.to_owned(),
            parent: None,
            inherit_mode: ModelInheritMode::Normal,
            inherit_scale_node: None,
            rest: ModelTransform {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
        }
    }

    fn skeleton(names: &[&str], joints: &[(usize, Mat4)]) -> ModelSkeleton {
        ModelSkeleton {
            nodes: names.iter().map(|name| node(name)).collect(),
            joints: joints
                .iter()
                .map(|(node, inverse_bind)| ModelJoint {
                    node: *node,
                    inverse_bind: inverse_bind.to_cols_array_2d(),
                })
                .collect(),
        }
    }

    #[test]
    fn lod_palette_follows_base_bones_by_name_with_own_inverse_bind() {
        let base = skeleton(
            &["root", "spine", "arm"],
            &[
                (1, Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0))),
                (2, Mat4::from_translation(Vec3::new(0.0, -2.0, 0.0))),
            ],
        );
        // Уровень хранит только руку, в другом порядке узлов и со своей inverse bind.
        let lod = skeleton(
            &["arm", "root"],
            &[(0, Mat4::from_translation(Vec3::new(-3.0, 0.0, 0.0)))],
        );
        let remap = PaletteRemap::new(&base, &lod).unwrap();
        assert_eq!(remap.joint_count(), 1);
        let arm_world = Mat4::from_translation(Vec3::new(5.0, 2.0, 0.0));
        let base_palette = [
            Mat4::IDENTITY.to_cols_array_2d(),
            (arm_world * Mat4::from_translation(Vec3::new(0.0, -2.0, 0.0))).to_cols_array_2d(),
        ];
        let mut out = Vec::new();
        assert!(remap.apply(&base_palette, &mut out));
        let expected = arm_world * Mat4::from_translation(Vec3::new(-3.0, 0.0, 0.0));
        assert!(Mat4::from_cols_array_2d(&out[0]).abs_diff_eq(expected, 1e-5));

        assert!(!remap.apply(&base_palette[..1], &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn duplicate_joint_names_use_the_first_palette_entry_for_lod_and_inherited_pose() {
        let base = skeleton(
            &["arm", "arm", "root"],
            &[(2, Mat4::IDENTITY), (1, Mat4::IDENTITY), (0, Mat4::ZERO)],
        );
        let target = skeleton(&["arm"], &[(0, Mat4::IDENTITY)]);
        for remap in [
            PaletteRemap::new(&base, &target),
            PaletteRemap::from_skeleton(&crate::Skeleton::from_model(&base), &target),
        ] {
            assert_eq!(remap.unwrap().source_joint(0), Some(1));
        }
    }

    #[test]
    fn small_uniform_scale_is_invertible_for_lod_and_inherited_pose() {
        let rig = skeleton(&["root"], &[(0, Mat4::from_scale(Vec3::splat(0.001)))]);
        let pose = Mat4::from_translation(Vec3::Y).to_cols_array_2d();
        for remap in [
            PaletteRemap::new(&rig, &rig),
            PaletteRemap::from_skeleton(&crate::Skeleton::from_model(&rig), &rig),
        ] {
            let mut out = Vec::new();
            assert!(remap.unwrap().apply(&[pose], &mut out));
            assert!(
                Mat4::from_cols_array_2d(&out[0])
                    .abs_diff_eq(Mat4::from_cols_array_2d(&pose), 1e-5)
            );
        }
    }

    #[test]
    fn unknown_bone_degenerate_bind_or_boneless_level_cannot_be_remapped() {
        let base = skeleton(&["spine"], &[(0, Mat4::IDENTITY)]);
        let unknown = skeleton(&["tail"], &[(0, Mat4::IDENTITY)]);
        assert!(PaletteRemap::new(&base, &unknown).is_none());
        assert!(PaletteRemap::new(&base, &skeleton(&["spine"], &[])).is_none());
        let degenerate = skeleton(&["spine"], &[(0, Mat4::ZERO)]);
        let lod = skeleton(&["spine"], &[(0, Mat4::IDENTITY)]);
        assert!(PaletteRemap::new(&degenerate, &lod).is_none());
    }
}
