//! Локальные зонды и эталонная математика для отражённого луча.
use crate::{ObjectHandle, SceneError};
use engine_core::position::WorldPoint;
use glam::{Mat3, Mat4, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReflectionProbeComponent {
    Box {
        size: [f32; 3],
        #[serde(default)]
        blend_distance: f32,
    },
    Sphere {
        radius: f32,
        #[serde(default)]
        blend_distance: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReflectionProbeInstance {
    pub scene: u64,
    pub object: ObjectHandle,
    /// Центр в координатах кадра.
    pub center: Vec3,
    /// Точный мировой центр.
    pub position: WorldPoint,
    pub axes: Mat3,
    /// Для сферы каждая компонента равна мировому радиусу.
    pub half_extents: Vec3,
    pub sphere: bool,
    pub blend_distance: f32,
}

impl ReflectionProbeComponent {
    fn dimensions(self) -> (Vec3, f32) {
        match self {
            Self::Box {
                size,
                blend_distance,
            } => (Vec3::from_array(size), blend_distance),
            Self::Sphere {
                radius,
                blend_distance,
            } => (Vec3::splat(radius), blend_distance),
        }
    }
    pub(crate) fn validate(self) -> Result<(), &'static str> {
        let (size, blend) = self.dimensions();
        if !size.is_finite() || size.min_element() <= 0. {
            return Err("reflection_probe: размер должен быть конечным и положительным");
        }
        if !blend.is_finite() || blend < 0. {
            return Err("reflection_probe.blend_distance должен быть конечным и >= 0");
        }
        Ok(())
    }
    pub(crate) fn instance(
        self,
        object: ObjectHandle,
        model: Mat4,
        position: WorldPoint,
    ) -> Result<ReflectionProbeInstance, &'static str> {
        let [x, y, z] = [model.x_axis, model.y_axis, model.z_axis].map(|v| v.truncate());
        let scale = Vec3::new(x.length(), y.length(), z.length());
        if !model.is_finite() || !scale.is_finite() || scale.min_element() <= 0. {
            return Err("reflection_probe: вырожденное преобразование");
        }
        let [x, y, z] = [x / scale.x, y / scale.y, z / scale.z];
        const EPS: f32 = 1e-5;
        if [x.dot(y), x.dot(z), y.dot(z)].iter().any(|v| v.abs() > EPS) {
            return Err("reflection_probe: мировые оси не ортогональны");
        }
        let (size, blend_distance) = self.dimensions();
        let sphere = matches!(self, Self::Sphere { .. });
        let half_extents = if sphere {
            if scale.max_element() - scale.min_element() > EPS * scale.max_element() {
                return Err("reflection_probe: масштаб сферы должен быть равномерным");
            }
            size * scale.x
        } else {
            size * 0.5 * scale
        };
        if !half_extents.is_finite()
            || half_extents.min_element() <= 0.
            || blend_distance > half_extents.min_element()
        {
            return Err("reflection_probe: неверный мировой размер или переход шире полуразмера");
        }
        Ok(ReflectionProbeInstance {
            scene: 0,
            object,
            center: model.w_axis.truncate(),
            position,
            axes: Mat3::from_cols(x, y, z),
            half_extents,
            sphere,
            blend_distance,
        })
    }
}
pub(crate) fn validate_reflection_probe(
    source: &str,
    id: &str,
    probe: &ReflectionProbeComponent,
) -> Result<(), SceneError> {
    probe
        .validate()
        .map_err(|e| SceneError::new(source, Some(id), e))
}

impl ReflectionProbeInstance {
    pub fn weight(&self, point: Vec3) -> f32 {
        let delta = point - self.center;
        let depth = if self.sphere {
            self.half_extents.x - delta.length()
        } else {
            (self.half_extents - (self.axes.transpose() * delta).abs()).min_element()
        };
        if depth < 0. {
            0.
        } else if self.blend_distance == 0. {
            1.
        } else {
            (depth / self.blend_distance).min(1.)
        }
    }
    /// Направление выборки для точки внутри объёма.
    pub fn parallax_direction(&self, point: Vec3, ray: Vec3) -> Vec3 {
        let Some(dir) = ray.try_normalize() else {
            return ray;
        };
        let offset = point - self.center;
        let t = if self.sphere {
            let b = offset.dot(dir);
            let d = b * b + self.half_extents.x * self.half_extents.x - offset.length_squared();
            -b + d.sqrt()
        } else {
            let inverse = self.axes.transpose();
            let p = inverse * offset;
            let v = inverse * dir;
            // Изнутри нужен только дальний конец каждого интервала.
            let mut exit = f32::INFINITY;
            for i in 0..3 {
                if v[i] != 0. {
                    exit = exit.min((self.half_extents[i].copysign(v[i]) - p[i]) / v[i]);
                }
            }
            exit
        };
        if t.is_finite() && t > 0. {
            (offset + dir * t).normalize_or(ray)
        } else {
            ray
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ProbeBlend {
    pub local: [Option<(ObjectHandle, f32)>; 2],
    pub ibl: f32,
}

/// Вход содержит только готовые экземпляры текущего поколения сцены.
pub fn select_probes<'a>(
    point: Vec3,
    ready: impl IntoIterator<Item = &'a ReflectionProbeInstance>,
) -> ProbeBlend {
    let mut local: [Option<(ObjectHandle, f32)>; 2] = [None; 2];
    for probe in ready {
        let weight = probe.weight(point);
        if weight <= 0. {
            continue;
        }
        let mut candidate = (probe.object, weight);
        for slot in &mut local {
            let Some(current) = slot else {
                *slot = Some(candidate);
                break;
            };
            if candidate.1 > current.1
                || (candidate.1 == current.1 && candidate.0.to_abi() < current.0.to_abi())
            {
                std::mem::swap(current, &mut candidate);
            }
        }
    }
    let sum = local.iter().flatten().map(|(_, w)| w).sum::<f32>();
    for (_, weight) in local.iter_mut().flatten() {
        *weight /= sum.max(1.);
    }
    ProbeBlend {
        local,
        ibl: (1. - sum).max(0.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SceneDocument, World};
    const CAMERA: &str = "[[objects]]\nid='camera'\n[objects.camera]\n";
    const PROBE: &str = "[[objects]]\nid='probe'\n[objects.reflection_probe]\n";
    #[test]
    fn round_trip_and_inheritance() {
        let prefab = format!("{PROBE}shape='sphere'\nradius=2.0\nblend_distance=3.0");
        let doc = SceneDocument::parse_prefab("room", &prefab).unwrap();
        let copy = SceneDocument::parse_prefab("room", &doc.to_toml().unwrap()).unwrap();
        assert_eq!(
            copy.objects[0].reflection_probe,
            doc.objects[0].reflection_probe
        );
        let source = format!(
            "{CAMERA}[[objects]]\nid='room'\n[objects.transform]\nposition=[1.0,0.0,0.0]\nscale=[2.0,2.0,2.0]\n{}",
            prefab.replace("id='probe'", "id='probe'\nparent='room'")
        );
        let doc = SceneDocument::parse("test", &source).unwrap();
        let mut world =
            World::from_document(&SceneDocument::parse("test", &doc.to_toml().unwrap()).unwrap())
                .unwrap();
        let probe = world.build_frame().0.reflection_probes[0];
        assert_eq!(probe.center, Vec3::X);
        assert_eq!(probe.half_extents, Vec3::splat(4.));
        let room = world.handle("room").unwrap();
        world.set_active(room, false).unwrap();
        assert!(world.build_frame().0.reflection_probes.is_empty());
        world.set_active(room, true).unwrap();
        world.despawn_many(&[room]).unwrap();
        assert!(world.build_frame().0.reflection_probes.is_empty());
        assert!(SceneDocument::parse("test", &format!("{source}\n{prefab}")).is_err());
    }
    #[test]
    fn reload_changes_generation_even_when_handles_match() {
        let doc = SceneDocument::parse(
            "test",
            &format!("{CAMERA}{PROBE}shape='sphere'\nradius=1.0"),
        )
        .unwrap();
        let mut first = World::from_document(&doc).unwrap();
        let mut next = World::from_document(&doc).unwrap();
        let a = first.build_frame().0.reflection_probes[0];
        let b = next.build_frame().0.reflection_probes[0];
        assert_eq!(a.object, b.object);
        assert_ne!(a.scene, b.scene);
        let mut edit = World::from_document(&doc).unwrap();
        edit.retain_probe_scene(&first);
        assert_eq!(edit.build_frame().0.reflection_probes[0], a);

        first.replace_nonpersistent(next).unwrap();
        assert_eq!(first.build_frame().0.reflection_probes[0].scene, b.scene);
    }
    #[test]
    fn invalid_probes() {
        for fields in [
            "shape='sphere'\nradius=nan",
            "shape='box'\nsize=[0.0,1.0,1.0]",
            "shape='sphere'\nradius=1.0\nblend_distance=-1.0",
            "shape='sphere'\nradius=1.0\nsize=[1.0,1.0,1.0]",
        ] {
            assert!(SceneDocument::parse("test", &format!("{CAMERA}{PROBE}{fields}")).is_err());
        }
        let sphere = ReflectionProbeComponent::Sphere {
            radius: 1.,
            blend_distance: 0.,
        };
        let id = ObjectHandle::from_abi(1).unwrap();
        let scale = Mat4::from_scale(Vec3::new(1., 2., 1.));
        assert!(sphere.instance(id, scale, WorldPoint::default()).is_err());
        let cube = ReflectionProbeComponent::Box {
            size: [2.; 3],
            blend_distance: 1.,
        };
        for m in [
            Mat4::ZERO,
            scale * Mat4::from_rotation_z(0.4),
            Mat4::from_scale(Vec3::splat(0.5)),
        ] {
            assert!(cube.instance(id, m, WorldPoint::default()).is_err());
        }
    }
    #[test]
    fn strongest_ready_pair_and_global_remainder() {
        let probes = [3, 2, 1].map(|id| {
            ReflectionProbeComponent::Sphere {
                radius: 1.,
                blend_distance: 1.,
            }
            .instance(
                ObjectHandle::from_abi(id).unwrap(),
                Mat4::IDENTITY,
                WorldPoint::default(),
            )
            .unwrap()
        });
        for x in [0., 0.75, 1., 2.] {
            let p = Vec3::X * x;
            let blend = select_probes(p, &probes);
            assert_eq!(blend, select_probes(p, probes.iter().rev()));
            let total: f32 = blend.local.iter().flatten().map(|(_, w)| w).sum();
            assert_eq!(total + blend.ibl, 1.);
            if x < 1. {
                assert_eq!(blend.local[0].unwrap().0, probes[2].object);
                assert_eq!(blend.local[1].unwrap().0, probes[1].object);
            } else {
                assert_eq!(blend.ibl, 1.);
            }
        }
        assert_eq!(select_probes(Vec3::X * 0.75, &probes[..1]).ibl, 0.75);
    }
    #[test]
    fn positive_exit_and_translation() {
        for shape in [
            ReflectionProbeComponent::Box {
                size: [4., 2., 2.],
                blend_distance: 0.,
            },
            ReflectionProbeComponent::Sphere {
                radius: 1.,
                blend_distance: 0.,
            },
        ] {
            for center in [Vec3::ZERO, Vec3::splat(100.)] {
                let m = Mat4::from_translation(center)
                    * Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
                let probe = shape
                    .instance(ObjectHandle::from_abi(1).unwrap(), m, WorldPoint::default())
                    .unwrap();
                let expected = if probe.sphere {
                    Vec3::new(0.5, 0.75_f32.sqrt(), 0.)
                } else {
                    Vec3::new(0.5, 2., 0.).normalize()
                };
                assert!(
                    (probe.parallax_direction(center + Vec3::X * 0.5, Vec3::Y) - expected).length()
                        < 1e-5
                );
                assert_eq!(probe.weight(center), 1.);
                assert_eq!(probe.parallax_direction(center, Vec3::ZERO), Vec3::ZERO);
                if probe.sphere {
                    assert_eq!(probe.weight(center + Vec3::X), 1.);
                    assert_eq!(probe.parallax_direction(center + Vec3::X, Vec3::Y), Vec3::Y);
                }
            }
        }
    }
}
