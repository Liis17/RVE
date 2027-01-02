//! Проектор в меню создания, меню компонентов и Inspector.

use super::*;
use crate::asset_refs::PathRemap;
use crate::scene_edit::{Component, ComponentKind, objects_from_clipboard, objects_to_clipboard};
use engine_scene::{ProjectorComponent, ProjectorShape};

const IMAGE: &str = "img/a.png";

fn png(path: &str) -> crate::assets_fs::AssetEntry {
    crate::assets_fs::AssetEntry {
        name: path.to_owned(),
        path: path.to_owned(),
        is_dir: false,
        children: Vec::new(),
    }
}

fn projector(h: &Harness, id: &str) -> Option<ProjectorComponent> {
    h.scene().object(id).unwrap().projector.clone()
}

fn image(h: &Harness, id: &str) -> Option<String> {
    let image = projector(h, id)?.image?;
    Some(image.as_str().to_owned())
}

fn declared(scene: &EditorScene, path: &str) -> bool {
    let mut assets = scene.document().assets.iter();
    assets.any(|asset| asset.path.as_str() == path)
}

/// Сцена с выделенным проектором; `image` уже выбрана.
fn with_projector(image: Option<&str>) -> (Harness, String) {
    let mut h = Harness::new();
    h.state.asset_tree = vec![png(IMAGE), png("img/photo.jpg")];
    let scene = h.scene_mut();
    let id = scene.create_object(&NewObject::Projector, None).unwrap();
    if let Some(path) = image {
        let value = ProjectorComponent {
            shape: ProjectorShape::Rect,
            image: Some(VirtualPath::parse(path).unwrap()),
            ..Default::default()
        };
        scene
            .set_component(&id, Component::Projector(value))
            .unwrap();
    }
    (h, id)
}

/// Щелчок по надписи на строке `label` правее её самой, то есть по значению поля.
fn click_value(h: &mut Harness, label: &str) {
    let at = position_of(&inspector_frame(h, Vec::new()), label);
    inspector_click(h, at + vec2(110.0, 0.0));
}

#[test]
fn hierarchy_and_toolbar_menus_create_a_shadowed_projector_in_one_undo_step() {
    fn hierarchy_panel(ui: &mut egui::Ui, state: &mut EditorState) {
        hierarchy::show(ui, state);
    }
    fn toolbar_panel(ui: &mut egui::Ui, state: &mut EditorState) {
        toolbar::show(ui, state, &mut default_layout());
    }
    let click = |h: &mut Harness, label: &str, panel: Panel| {
        let labels = h.labels(Vec::new(), panel);
        let found = labels.iter().find(|(text, _)| text == label);
        let at = found.unwrap_or_else(|| panic!("{label}: {labels:?}")).1;
        h.click(at.center(), panel);
        h.panel(Vec::new(), panel);
    };
    let check = |h: &mut Harness| {
        let id = h.scene().selection().unwrap().to_owned();
        let object = h.scene().object(&id).unwrap().clone();
        assert_eq!(object.projector, Some(ProjectorComponent::default()));
        assert!(object.spot_light.unwrap().shadows);
        assert!(h.scene_mut().undo());
        assert!(h.scene().object(&id).is_none());
        assert!(!h.scene_mut().undo());
    };

    let mut h = Harness::new();
    let fixture = ProjectFixture::new("");
    h.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    click(&mut h, "GameObject", toolbar_panel);
    click(&mut h, "Projector", toolbar_panel);
    check(&mut h);

    let mut h = Harness::new();
    h.panel(Vec::new(), hierarchy_panel);
    let empty = pos2(400.0, 500.0);
    h.panel(vec![Event::PointerMoved(empty)], hierarchy_panel);
    for pressed in [true, false] {
        let event = button(empty, PointerButton::Secondary, pressed);
        h.panel(vec![event], hierarchy_panel);
    }
    click(&mut h, "Lights", hierarchy_panel);
    click(&mut h, "Projector", hierarchy_panel);
    check(&mut h);
}

#[test]
fn adding_the_component_brings_a_missing_light_and_keeps_an_existing_one() {
    let mut h = Harness::new();
    let scene = h.scene_mut();
    let id = scene.create_object(&NewObject::Empty, None).unwrap();
    let add = Component::Projector(ProjectorComponent::default());
    scene.set_component(&id, add.clone()).unwrap();
    assert!(scene.object(&id).unwrap().spot_light.unwrap().shadows);
    assert!(scene.undo());
    let object = scene.object(&id).unwrap();
    assert!(object.spot_light.is_none() && object.projector.is_none());

    let lamp = scene.create_object(&NewObject::SpotLight, None).unwrap();
    let light = scene.object(&lamp).unwrap().spot_light;
    scene.set_component(&lamp, add).unwrap();
    assert_eq!(scene.object(&lamp).unwrap().spot_light, light);
    scene.remove_spot_light(&lamp).unwrap();
    assert!(projector(&h, &lamp).is_none());
    assert!(h.scene_mut().undo());
    assert!(projector(&h, &lamp).is_some());
}

#[test]
fn inspector_picks_drops_and_clears_the_image_and_changes_the_shape() {
    let (mut h, id) = with_projector(None);
    click_value(&mut h, "Image");
    let texts = inspector_frame(&mut h, Vec::new());
    assert!(texts.iter().all(|(text, _)| !text.ends_with(".jpg")));
    inspector_click(&mut h, position_of(&texts, IMAGE));
    assert_eq!(image(&h, &id).as_deref(), Some(IMAGE));
    assert!(declared(h.scene(), IMAGE));
    assert!(h.scene_mut().undo());
    assert_eq!(image(&h, &id), None);
    assert!(h.scene_mut().redo());

    // Перетаскивание: PNG принимается, другой формат отклоняется без правки сцены.
    let field = position_of(&inspector_frame(&mut h, Vec::new()), IMAGE);
    drop_payload(&mut h, field, AssetDrag("img/b.png".to_owned()));
    assert_eq!(image(&h, &id).as_deref(), Some("img/b.png"));
    assert!(declared(h.scene(), "img/b.png"));
    drop_payload(&mut h, field, AssetDrag("img/photo.jpg".to_owned()));
    assert_eq!(image(&h, &id).as_deref(), Some("img/b.png"));

    // Пустая строка списка стоит над первой картинкой.
    inspector_frame(&mut h, Vec::new());
    inspector_click(&mut h, field);
    let first = position_of(&inspector_frame(&mut h, Vec::new()), IMAGE);
    inspector_click(&mut h, first - vec2(0.0, 20.0));
    assert_eq!(projector(&h, &id), Some(ProjectorComponent::default()));
    assert!(h.scene_mut().undo());
    assert_eq!(image(&h, &id).as_deref(), Some("img/b.png"));

    let shape = position_of(&inspector_frame(&mut h, Vec::new()), "Cone");
    inspector_click(&mut h, shape);
    let rect = position_of(&inspector_frame(&mut h, Vec::new()), "Rect");
    inspector_click(&mut h, rect);
    let value = projector(&h, &id).unwrap();
    assert_eq!(value.shape, ProjectorShape::Rect);
    assert!(value.image.is_some());
    assert!(h.scene_mut().undo());
    assert_eq!(projector(&h, &id).unwrap().shape, ProjectorShape::Cone);
}

#[test]
fn copied_projector_keeps_its_image_through_paste_and_rename() {
    let (mut h, id) = with_projector(Some(IMAGE));
    let source = h.scene().object(&id).unwrap().clone();
    let copied = Component::read(&source, ComponentKind::Projector).unwrap();
    let scene = h.scene_mut();
    let target = scene.create_object(&NewObject::Empty, None).unwrap();
    scene.set_component(&target, copied).unwrap();
    assert_eq!(scene.object(&target).unwrap().projector, source.projector);

    let text = objects_to_clipboard(std::slice::from_ref(&source)).unwrap();
    let objects = objects_from_clipboard(&text).unwrap().unwrap();
    let mut other = EditorScene::new_untitled().unwrap();
    let pasted = other.insert_copies(objects).unwrap();
    let pasted = other.object(&pasted[0]).unwrap();
    assert_eq!(pasted.projector, source.projector);
    assert!(declared(&other, IMAGE));
    let duplicate = scene.duplicate_object(&id).unwrap();

    let remap = PathRemap::new("img", "slides");
    assert!(scene.remap_asset_paths(&remap, false).unwrap());
    for id in [&id, &target, &duplicate] {
        assert_eq!(image(&h, id).as_deref(), Some("slides/a.png"));
    }
    assert!(declared(h.scene(), "slides/a.png") && !declared(h.scene(), IMAGE));
    // Отмена до состояния сразу после выбора картинки и возврат.
    for _ in 0..3 {
        assert!(h.scene_mut().undo());
    }
    assert_eq!(image(&h, &id).as_deref(), Some("slides/a.png"));
    for _ in 0..3 {
        assert!(h.scene_mut().redo());
    }
    assert_eq!(image(&h, &duplicate).as_deref(), Some("slides/a.png"));
}
