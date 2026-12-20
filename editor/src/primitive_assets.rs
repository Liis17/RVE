//! Примитивы Hierarchy создают обычные проектные FBX-ресурсы. Редактор, player и
//! упаковщик видят один и тот же стабильный путь и используют обычный импорт модели.
use crate::assets_fs::AssetsDir;
use engine_files::VirtualPath;
use glam::Vec3;
use std::{
    f32::consts::{FRAC_PI_2, PI, TAU},
    io::ErrorKind,
};

const FOLDER: &str = "RVE Primitives";
const SIGNATURE: &str = "; RVE editor primitive v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Primitive {
    Cube,
    Pyramid,
    Sphere,
    Capsule,
}

impl Primitive {
    pub const ALL: [Self; 4] = [Self::Cube, Self::Pyramid, Self::Sphere, Self::Capsule];
    pub fn name(self) -> &'static str {
        match self {
            Self::Cube => "Cube",
            Self::Pyramid => "Pyramid",
            Self::Sphere => "Sphere",
            Self::Capsule => "Capsule",
        }
    }

    fn geometry(self) -> (Vec<Vec3>, Vec<[usize; 3]>) {
        let q = |x, y, z| Vec3::new(x, y, z) * 0.5;
        let floor = vec![
            q(-1., -1., -1.),
            q(1., -1., -1.),
            q(1., -1., 1.),
            q(-1., -1., 1.),
        ];
        let base = [[0, 1, 2], [0, 2, 3]];
        let (vertices, mut triangles) = match self {
            Self::Cube => {
                let mut vertices = floor;
                vertices.extend(vertices.clone().into_iter().map(|v| v + Vec3::Y));
                let mut indices = base.to_vec();
                indices.extend([[4, 7, 6], [4, 6, 5]]);
                for a in 0..4 {
                    let n = (a + 1) % 4;
                    indices.extend([[a, n, n + 4], [a, n + 4, a + 4]]);
                }
                (vertices, indices)
            }
            Self::Pyramid => {
                let mut vertices = floor;
                vertices.push(q(0., 1., 0.));
                let mut triangles = base.to_vec();
                triangles.extend((0..4).map(|i| [i, (i + 1) % 4, 4]));
                (vertices, triangles)
            }
            Self::Sphere | Self::Capsule => {
                const RING: usize = 24;
                const BANDS: usize = 12;
                let capsule = self == Self::Capsule;
                let half = if capsule { 0.5 } else { 0.0 };
                let mut vertices = vec![Vec3::new(0., -0.5 - half, 0.)];
                for i in 1..BANDS {
                    let angle = -FRAC_PI_2 + PI * i as f32 / BANDS as f32;
                    let (sin, cos) = angle.sin_cos();
                    let offset = if i * 2 < BANDS { -half } else { half };
                    for offset in [
                        Some(if i * 2 == BANDS { -half } else { offset }),
                        (capsule && i * 2 == BANDS).then_some(half),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        vertices.extend((0..RING).map(|j| {
                            let (s, c) = (TAU * j as f32 / RING as f32).sin_cos();
                            Vec3::new(0.5 * cos * c, 0.5 * sin + offset, 0.5 * cos * s)
                        }));
                    }
                }
                let pole = vertices.len();
                vertices.push(Vec3::new(0., 0.5 + half, 0.));
                let mut indices = Vec::new();
                for j in 0..RING {
                    let n = (j + 1) % RING;
                    indices.push([0, 1 + j, 1 + n]);
                    for ring in (1..pole - RING).step_by(RING) {
                        indices.extend([
                            [ring + j, ring + n, ring + RING + n],
                            [ring + j, ring + RING + n, ring + RING + j],
                        ]);
                    }
                    indices.push([pole, pole - RING + j, pole - RING + n]);
                }
                (vertices, indices)
            }
        };
        for tri in &mut triangles {
            let [a, b, c] = tri.map(|i| vertices[i]);
            if (b - a).cross(c - a).dot(a + b + c) < 0.0 {
                tri.swap(1, 2);
            }
        }
        (vertices, triangles)
    }

    fn fbx(self) -> String {
        let (verts, tris) = self.geometry();
        let csv = |values: Vec<f32>| {
            values
                .into_iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        let points = csv(verts.iter().flat_map(|v| v.to_array()).collect());
        let polygon = tris
            .iter()
            .map(|[a, b, c]| format!("{a},{b},{}", -(*c as isize) - 1))
            .collect::<Vec<_>>()
            .join(",");
        let (mut normal, mut uvs) = (Vec::new(), Vec::new());
        for tri in &tris {
            let [a, b, c] = tri.map(|i| verts[i]);
            let flat = (b - a).cross(c - a).normalize();
            let lathe = matches!(self, Self::Sphere | Self::Capsule);
            let seam = |v: Vec3| v.z.atan2(v.x) / TAU + 0.5;
            let nonpole: Vec<_> = [a, b, c]
                .into_iter()
                .filter(|v| v.x.abs() + v.z.abs() > 0.0001)
                .map(seam)
                .collect();
            let wraps = nonpole.iter().any(|u| *u < 0.25) && nonpole.iter().any(|u| *u > 0.75);
            let fix = |u: f32| if wraps && u < 0.25 { u + 1.0 } else { u };
            for v in [a, b, c] {
                if lathe {
                    let center = if self == Self::Capsule {
                        v.y.clamp(-0.5, 0.5)
                    } else {
                        0.0
                    };
                    normal.extend((v - Vec3::Y * center).normalize().to_array());
                    let u = if v.x.abs() + v.z.abs() < 0.0001 {
                        nonpole.iter().map(|u| fix(*u)).sum::<f32>() / nonpole.len() as f32
                    } else {
                        fix(seam(v))
                    };
                    uvs.extend([
                        u,
                        v.y / (if self == Self::Capsule { 2.0 } else { 1.0 }) + 0.5,
                    ]);
                } else {
                    normal.extend(flat.to_array());
                    let uv = if flat.y.abs() >= flat.x.abs().max(flat.z.abs()) {
                        (v.x, v.z)
                    } else if flat.x.abs() > flat.z.abs() {
                        (v.z, v.y)
                    } else {
                        (v.x, v.y)
                    };
                    uvs.extend([uv.0 + 0.5, uv.1 + 0.5]);
                }
            }
        }
        let (count, ncount, ucount, pcount) =
            (verts.len() * 3, normal.len(), uvs.len(), tris.len() * 3);
        let normals = csv(normal);
        let uv = csv(uvs);
        let name = self.name();
        format!(
            r#"; FBX 7.4.0 project file
{SIGNATURE}
FBXHeaderExtension: {{
 FBXHeaderVersion: 1003
 FBXVersion: 7400
}}
GlobalSettings: {{
 Version: 1000
 Properties70: {{
  P: "UpAxis", "int", "Integer", "",1
  P: "UpAxisSign", "int", "Integer", "",1
  P: "FrontAxis", "int", "Integer", "",2
  P: "FrontAxisSign", "int", "Integer", "",1
  P: "CoordAxis", "int", "Integer", "",0
  P: "CoordAxisSign", "int", "Integer", "",1
  P: "UnitScaleFactor", "double", "Number", "",100
 }}
}}
Objects: {{
 Geometry: 1000, "Geometry::{name}", "Mesh" {{
  Vertices: *{count} {{ a: {points} }}
  PolygonVertexIndex: *{pcount} {{ a: {polygon} }}
  GeometryVersion: 124
  LayerElementNormal: 0 {{
   Version: 101
   MappingInformationType: "ByPolygonVertex"
   ReferenceInformationType: "Direct"
   Normals: *{ncount} {{ a: {normals} }}
  }}
  LayerElementUV: 0 {{
   Version: 101
   Name: "UVMap"
   MappingInformationType: "ByPolygonVertex"
   ReferenceInformationType: "Direct"
   UV: *{ucount} {{ a: {uv} }}
  }}
  Layer: 0 {{
   Version: 100
   LayerElement: {{
    Type: "LayerElementNormal"
    TypedIndex: 0
   }}
   LayerElement: {{
    Type: "LayerElementUV"
    TypedIndex: 0
   }}
  }}
 }}
 Model: 2000, "Model::{name}", "Mesh" {{ Version: 232 }}
}}
Connections: {{
 C: "OO",1000,2000
 C: "OO",2000,0
}}
"#
        )
    }
}

pub fn ensure_asset(assets: &AssetsDir, kind: Primitive) -> Result<VirtualPath, String> {
    if let Err(error) = assets.create_folder("", FOLDER)
        && error.kind() != ErrorKind::AlreadyExists
    {
        return Err(error.to_string());
    }
    let name = format!("{}.fbx", kind.name());
    let path = format!("{FOLDER}/{name}");
    let contents = kind.fbx();
    if let Err(error) = assets.create_file(FOLDER, &name, &contents) {
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(error.to_string());
        }
        let file = assets.resolve(&path).map_err(|e| e.to_string())?;
        let existing = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        if !existing.lines().any(|line| line == SIGNATURE) {
            return Err(format!("{path}: путь занят другим ресурсом"));
        }
    }
    VirtualPath::parse(&path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builtin_geometry_imports_and_converts_with_visible_bounds() {
        let root = std::env::temp_dir().join(format!("rve-primitive-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let dir = AssetsDir::new(root.clone());
        let assets = engine_assets::Assets::new(&root);
        for primitive in Primitive::ALL {
            let path = ensure_asset(&dir, primitive).unwrap();
            let (vertices, triangles) = primitive.geometry();
            assert!(!vertices.is_empty() && !triangles.is_empty());
            assert!(triangles.into_iter().all(|t| {
                let [a, b, c] = t.map(|i| vertices[i]);
                (b - a).cross(c - a).length_squared() > 1e-10
            }));
            assert!(
                assets.load_model(path.as_str()).is_ok(),
                "{:?}",
                assets.load_model(path.as_str()).err()
            );
            assert!(!assets.convert_model(path.as_str()).unwrap().is_empty());
            assert_eq!(ensure_asset(&dir, primitive).unwrap(), path);
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
