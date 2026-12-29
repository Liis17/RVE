//! Rendering-only model/prefab preview. No object is inserted into the editor scene.

use crate::project::{OpenProject, read_resource_text};
use engine_files::VirtualPath;
use engine_scene::{
    MeshRenderer, PrefabInstance, SceneAsset, SceneDocument, SceneError, SceneFrame, SceneObject,
    ScenePosition, SceneTransform, World, WorldPoint,
};
use glam::Vec3;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacementPreview {
    pub path: String,
    pub position: WorldPoint,
}

/// Позиция нового объекта: части сохраняются, если `f32` не передаёт точку без потерь.
pub(crate) fn scene_position(point: WorldPoint) -> ScenePosition {
    match point {
        WorldPoint::Exact(position) => position.into(),
        WorldPoint::Meters(meters) => meters.into(),
    }
}

pub(super) struct PlacementGeometry {
    pub world: World,
    pub frame: SceneFrame,
}

impl PlacementGeometry {
    fn build(
        path: VirtualPath,
        load: &mut dyn FnMut(&VirtualPath) -> Result<SceneDocument, SceneError>,
    ) -> Result<Self, String> {
        // Expand at the same identity root transform used by Scene's create_from_asset.
        // A prefab-kind wrapper has no extra camera to conflict with cameras in the asset.
        let mut document =
            SceneDocument::parse_prefab("placement preview", "[[objects]]\nid='previewObject'\n")
                .map_err(|error| error.to_string())?;
        document.assets.push(SceneAsset {
            path: path.clone(),
            auto_character: false,
            archive: None,
            max_instances: None,
        });
        if path.as_str().to_ascii_lowercase().ends_with(".rveprefab") {
            document.objects.clear();
            document.instances.push(PrefabInstance {
                id: "previewObject".to_owned(),
                name: None,
                parent: None,
                prefab: path,
                transform: Some(SceneTransform::default()),
                overrides: Vec::new(),
            });
            document = engine_scene::prefab::expand(&document, load)
                .map_err(|error| error.to_string())?
                .document;
        } else {
            document.objects[0] = SceneObject {
                id: "previewObject".to_owned(),
                mesh_renderer: Some(MeshRenderer {
                    model: path,
                    texture: None,
                    material: None,
                    materials: Vec::new(),
                }),
                ..SceneObject::default()
            };
        }
        // World needs one camera. If absent, give the root a scratch camera; the preview
        // only submits frame.meshes, never its camera, light, terrain or particles.
        if document
            .objects
            .iter()
            .all(|object| object.camera.is_none())
            && let Some(root) = document
                .objects
                .iter_mut()
                .find(|object| object.parent.is_none())
        {
            root.camera = Some(Default::default());
        }
        let mut world = World::from_document(&document).map_err(|error| error.to_string())?;
        let (frame, _) = world.build_frame();
        Ok(Self { world, frame })
    }

    pub fn bounds(
        &self,
        model_bounds: impl Fn(&str) -> Option<([f32; 3], [f32; 3])>,
    ) -> Option<[Vec3; 2]> {
        let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for instance in &self.frame.meshes {
            let Some(mesh) = self
                .world
                .object(instance.object)
                .and_then(|object| object.mesh_renderer.as_ref())
            else {
                continue;
            };
            let Some((low, high)) = model_bounds(mesh.model.as_str()) else {
                continue;
            };
            for i in 0..8 {
                let local = Vec3::new(
                    if i & 1 == 0 { low[0] } else { high[0] },
                    if i & 2 == 0 { low[1] } else { high[1] },
                    if i & 4 == 0 { low[2] } else { high[2] },
                );
                let point = instance.model.transform_point3(local);
                min = min.min(point);
                max = max.max(point);
            }
        }
        (min.is_finite() && max.is_finite()).then_some([min, max])
    }
}

enum PlacementLoad {
    Pending(mpsc::Receiver<Result<PlacementGeometry, String>>),
    Ready(Rc<PlacementGeometry>),
    Unavailable,
}

#[derive(Default)]
pub(super) struct PlacementCache {
    key: Option<(PathBuf, String)>,
    loaded: Option<PlacementLoad>,
    pub active: Option<(PlacementPreview, Rc<PlacementGeometry>)>,
}

impl PlacementCache {
    pub fn sync(&mut self, project: &OpenProject, request: Option<&PlacementPreview>) {
        self.active = None;
        let Some(request) = request else {
            // Keep the last parsed geometry while the same drag goes outside Scene.
            return;
        };
        let key_matches = self
            .key
            .as_ref()
            .is_some_and(|(root, path)| root == &project.root && path == &request.path);
        if !key_matches {
            self.key = Some((project.root.clone(), request.path.clone()));
            self.loaded = VirtualPath::parse(&request.path).ok().map(|path| {
                if path.as_str().to_ascii_lowercase().ends_with(".rveprefab") {
                    let resources = project.resource_handle();
                    let (tx, rx) = mpsc::channel();
                    if std::thread::Builder::new()
                        .name("rve-placement-prefab".to_owned())
                        .spawn(move || {
                            let mut load = |path: &VirtualPath| {
                                let label = format!("/{}", path.as_str());
                                let source =
                                    read_resource_text(&resources, &label).map_err(|message| {
                                        SceneError {
                                            source: label.clone(),
                                            object_id: None,
                                            message,
                                        }
                                    })?;
                                SceneDocument::parse_prefab(label, &source)
                            };
                            let _ = tx.send(PlacementGeometry::build(path, &mut load));
                        })
                        .is_ok()
                    {
                        PlacementLoad::Pending(rx)
                    } else {
                        PlacementLoad::Unavailable
                    }
                } else {
                    PlacementGeometry::build(path, &mut |_| {
                        unreachable!("FBX does not load a prefab")
                    })
                    .map_or(PlacementLoad::Unavailable, |value| {
                        PlacementLoad::Ready(Rc::new(value))
                    })
                }
            });
        }
        if let Some(PlacementLoad::Pending(rx)) = &self.loaded {
            match rx.try_recv() {
                Ok(Ok(geometry)) => self.loaded = Some(PlacementLoad::Ready(Rc::new(geometry))),
                Err(mpsc::TryRecvError::Empty) => {}
                _ => self.loaded = Some(PlacementLoad::Unavailable),
            }
        }
        if let Some(PlacementLoad::Ready(geometry)) = &self.loaded {
            self.active = Some((request.clone(), Rc::clone(geometry)));
        }
    }
}

/// A wire box separates the ghost from geometry already present, including when its
/// assigned custom surface cannot be alpha-blended without changing its appearance.
pub(crate) fn draw_bounds(
    painter: &egui::Painter,
    rect: egui::Rect,
    view_projection: glam::Mat4,
    position: Vec3,
    [min, max]: [Vec3; 2],
) {
    let corners = std::array::from_fn::<_, 8, _>(|i| {
        let corner = Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        ) + position;
        let [u, v] = super::camera::project_point(view_projection, corner)?;
        Some(rect.min + egui::vec2(u * rect.width(), v * rect.height()))
    });
    let stroke = egui::Stroke::new(1.5, egui::Color32::from_rgb(250, 190, 86));
    let clipped = painter.with_clip_rect(rect);
    for i in 0..corners.len() {
        for mask in [1, 2, 4] {
            if i & mask == 0
                && let (Some(a), Some(b)) = (corners[i], corners[i | mask])
            {
                clipped.line_segment([a, b], stroke);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_assets() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/demo-game/Assets")
    }

    #[test]
    fn real_nested_prefab_and_fbx_keep_their_pivot_and_preview_bounds() {
        let root = demo_assets();
        let assets = engine_assets::Assets::new(&root);
        let load_model = |path: &str| {
            assets
                .load_model(path)
                .ok()
                .and_then(|model| model.bounds())
        };
        let mut load = |path: &VirtualPath| {
            let source = std::fs::read_to_string(root.join(path.as_str())).expect("sample prefab");
            SceneDocument::parse_prefab(path.as_str(), &source)
        };
        let preview = PlacementGeometry::build(
            VirtualPath::parse("prefabs/orbit.rveprefab").unwrap(),
            &mut load,
        )
        .unwrap();
        assert_eq!(preview.frame.meshes.len(), 1);
        let child = &preview.frame.meshes[0];
        assert_eq!(child.model.w_axis.truncate(), Vec3::new(1.7, 0.0, 0.0));
        let [min, max] = preview
            .bounds(load_model)
            .expect("FBX imports with visible bounds");
        assert!(max.x > min.x && min.x > 1.0);
        assert!(max.y > 0.0 && min.y < 0.0);
        let model = PlacementGeometry::build(
            VirtualPath::parse("models/shared-cube.fbx").unwrap(),
            &mut |_| panic!("standalone FBX must not read a prefab"),
        )
        .unwrap();
        assert_eq!(model.frame.meshes[0].model, glam::Mat4::IDENTITY);
        assert_eq!(
            model.bounds(load_model),
            load_model("models/shared-cube.fbx").map(|(min, max)| [min.into(), max.into()])
        );
    }

    #[test]
    fn prefab_with_active_camera_preserves_only_the_active_meshes_for_placement() {
        let source = r#"
[[assets]]
path = "/models/example.fbx"
[[assets]]
path = "/materials/preview.rvemat"

[[objects]]
id = "root"
[objects.transform]
position = [7.0, 4.0, 2.0]
[objects.camera]
active = true

[[objects]]
id = "visible"
parent = "root"
[objects.transform]
position = [0.0, 0.0, 2.0]
[objects.mesh_renderer]
model = "/models/example.fbx"
materials = ["/materials/preview.rvemat"]

[[objects]]
id = "hidden"
parent = "root"
active = false
[objects.mesh_renderer]
model = "/models/example.fbx"
"#;
        let path = VirtualPath::parse("prefabs/camera.rveprefab").unwrap();
        let preview = PlacementGeometry::build(path, &mut |path| {
            SceneDocument::parse_prefab(path.as_str(), source)
        })
        .unwrap();
        assert_eq!(preview.frame.meshes.len(), 1);
        let child = &preview.frame.meshes[0];
        assert_eq!(child.model.w_axis.truncate(), Vec3::new(0.0, 0.0, 2.0));
        let mesh = preview
            .world
            .object(child.object)
            .unwrap()
            .mesh_renderer
            .as_ref()
            .unwrap();
        assert_eq!(
            mesh.materials[0].as_ref().unwrap().as_str(),
            "materials/preview.rvemat"
        );
    }
}
