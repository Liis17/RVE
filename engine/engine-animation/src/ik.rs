//! Коррекции в координатах модели или родителя после смешивания клипов.
use crate::{Pose, Skeleton};
use glam::{Quat, Vec3};

pub(crate) enum Correction {
    Foot { target: Vec3, yaw: f32, weight: f32 },
    Offset(Vec3),
    LocalOffset(Vec3),
}

fn orientation(sk: &Skeleton, pose: Option<&Pose>, mut index: Option<usize>) -> Quat {
    let mut q = Quat::IDENTITY;
    while let Some(i) = index {
        let node = &sk.nodes()[i];
        q = pose.map_or(node.rest.rotation, |p| p.transforms[i].rotation) * q;
        index = node.parent;
    }
    q.normalize()
}

impl Correction {
    pub fn apply(&self, sk: &Skeleton, pose: &mut Pose, end: usize) {
        let nodes = sk.nodes();
        match *self {
            Self::LocalOffset(v) => {
                let rotation = &mut pose.transforms[end].rotation;
                *rotation = (Quat::from_scaled_axis(v) * *rotation).normalize();
            }
            Self::Offset(v) => {
                let parent = orientation(sk, Some(pose), nodes[end].parent);
                let delta = Quat::from_scaled_axis(v);
                pose.transforms[end].rotation =
                    (parent.inverse() * delta * parent * pose.transforms[end].rotation).normalize();
            }
            Self::Foot {
                target,
                yaw,
                weight,
            } => {
                let Some(mid) = nodes[end].parent else { return };
                let Some(root) = nodes[mid].parent else {
                    return;
                };
                let world = pose.world_matrices(sk);
                let a = world[root].w_axis.truncate();
                let b = world[mid].w_axis.truncate();
                let c = world[end].w_axis.truncate();
                let turn = Quat::from_rotation_y(yaw);
                let Some((upper, lower)) = solve(a, b, c, target, turn * Vec3::Z) else {
                    return;
                };
                let parent = orientation(sk, Some(pose), nodes[root].parent);
                let thigh = Quat::from_rotation_arc((b - a).normalize(), upper)
                    * parent
                    * pose.transforms[root].rotation;
                let shin = Quat::from_rotation_arc((c - b).normalize(), lower)
                    * parent
                    * pose.transforms[root].rotation
                    * pose.transforms[mid].rotation;
                let foot = turn * orientation(sk, None, Some(end));
                for (i, q) in [
                    (root, parent.inverse() * thigh),
                    (mid, thigh.inverse() * shin),
                    (end, shin.inverse() * foot),
                ] {
                    let r = &mut pose.transforms[i].rotation;
                    *r = r.slerp(q.normalize(), weight).normalize();
                }
            }
        }
    }
}

// Теорема косинусов в плоскости ноги. Длины берутся из текущей позы.
fn solve(a: Vec3, b: Vec3, c: Vec3, target: Vec3, pole: Vec3) -> Option<(Vec3, Vec3)> {
    let u = a.distance(b);
    let v = b.distance(c);
    let length = a.distance(target);
    if u.min(v) < 1e-5 || !length.is_finite() || length < 1e-5 {
        return None;
    }
    let dir = (target - a) / length;
    let bend = (pole - dir * dir.dot(pole))
        .try_normalize()
        .unwrap_or_else(|| dir.any_orthonormal_vector());
    let reach = length.clamp((u - v).abs() + 1e-6, u + v - 1e-6);
    let x = (u * u - v * v + reach * reach) / (2. * reach);
    let knee = dir * x + bend * (u * u - x * x).max(0.).sqrt();
    Some((knee.normalize(), (dir * reach - knee).normalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn step_and_unreachable_target() {
        let a = Vec3::Y;
        let b = a * 0.5;
        for height in [0., 0.18, 0.36, -1.] {
            let (u, v) = solve(a, b, Vec3::ZERO, Vec3::Y * height, Vec3::Z).unwrap();
            assert!((a + (u + v) * 0.5 - Vec3::Y * height.max(0.)).length() < 0.0001);
            assert!(u.z >= 0.);
        }
        assert!(solve(a, a, b, b, Vec3::Z).is_none());
    }
}
