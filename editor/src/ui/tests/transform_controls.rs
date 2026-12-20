//! Сценарии с событиями мыши через настоящие панели egui (без окна/GPU).
use super::*;
use egui::epaint::ClippedShape;

fn paint(h: &mut Harness, events: Vec<Event>, panel: Panel) -> Vec<ClippedShape> {
    let input = h.input(events);
    let mut output = h.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| panel(ui, &mut h.state));
    });
    output.textures_delta.clear();
    output.shapes
}
fn primitives(clipped: &[ClippedShape]) -> Vec<&egui::Shape> {
    fn visit<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        if let egui::Shape::Vec(shapes) = s {
            for part in shapes {
                visit(part, out);
            }
        } else {
            out.push(s);
        }
    }
    let mut out = Vec::new();
    for c in clipped {
        visit(&c.shape, &mut out);
    }
    out
}
fn colored_square(shapes: &[ClippedShape], color: egui::Color32) -> Pos2 {
    primitives(shapes)
        .into_iter()
        .find_map(|s| match s {
            egui::Shape::Rect(r) if r.fill == color && (r.rect.width() - 9.0).abs() < 0.01 => {
                Some(r.rect.center())
            }
            _ => None,
        })
        .expect("scale square must actually be painted")
}
#[test]
fn dragging_red_scale_moves_its_painted_tip_and_center_drag_preserves_ratios() {
    let (mut h, id) = harness_with_cube();
    let mut original = h.scene().object(&id).unwrap().transform;
    original.scale = [2.0, 3.0, 4.0];
    h.scene_mut()
        .set_transforms(&[(id.clone(), original)], None)
        .unwrap();
    h.scene_mut().select(Some(&id));
    h.state.tool = GizmoTool::Scale;
    let shapes = paint(&mut h, vec![], scene_view::show);
    let tip = colored_square(&shapes, scene_view::AXIS_COLORS[0]);
    let center = primitives(&shapes)
        .into_iter()
        .find_map(|s| match s {
            egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE && c.radius == 5.0 => {
                Some(c.center)
            }
            _ => None,
        })
        .unwrap();
    let to = tip + (tip - center) * 0.5;
    for event in [
        Event::PointerMoved(tip),
        button(tip, PointerButton::Primary, true),
        Event::PointerMoved(to),
    ] {
        paint(&mut h, vec![event], scene_view::show);
    }
    let shapes = paint(&mut h, vec![], scene_view::show);
    let active = colored_square(&shapes, egui::Color32::from_rgb(250, 220, 90));
    assert!(active.distance(to) < 1.0, "tip={active:?} pointer={to:?}");
    assert!(primitives(&shapes).iter().any(|s| matches!(s, egui::Shape::LineSegment{points,..} if points[0].distance(center)<1.0 && points[1].distance(to)<1.0)));
    let scaled = h.scene().object(&id).unwrap().transform.scale;
    assert!(scaled[0] > original.scale[0]);
    assert_eq!(scaled[1..], original.scale[1..]);
    h.panel(
        vec![button(to, PointerButton::Primary, false)],
        scene_view::show,
    );
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().object(&id).unwrap().transform, original);
    h.drag(
        center,
        center + vec2(42.0, -42.0),
        PointerButton::Primary,
        scene_view::show,
    );
    let changed = h.scene().object(&id).unwrap().transform;
    let ratios = Vec3::from_array(changed.scale) / Vec3::from_array(original.scale);
    assert!(
        ratios.x > 1.1 && ratios.distance(Vec3::splat(ratios.x)) < 0.001,
        "{ratios:?}"
    );
    assert_eq!(changed.position, original.position);
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().object(&id).unwrap().transform, original);
}

#[test]
fn hierarchy_range_marquee_and_ctrl_operate_on_the_visible_rows_and_share_the_project_color() {
    let mut h = Harness::new();
    let mut ids = Vec::new();
    for name in ["Alpha", "Bravo", "Charlie"] {
        let id = h
            .scene_mut()
            .create_object(&NewObject::Empty, None)
            .unwrap();
        h.scene_mut()
            .edit_object(&id, None, |o| {
                o.name = Some(name.into());
                Ok(())
            })
            .unwrap();
        ids.push(id);
    }
    h.scene_mut().select(None);
    let labels = texts(&paint(&mut h, vec![], hierarchy::show));
    let a = position_of(&labels, "Alpha");
    let b = position_of(&labels, "Bravo");
    let c = position_of(&labels, "Charlie");
    h.click_with(a, Modifiers::NONE, hierarchy::show);
    h.click_with(c, Modifiers::SHIFT, hierarchy::show);
    assert_eq!(h.scene().selected_ids(), ids.as_slice());
    h.click_with(b, Modifiers::CTRL, hierarchy::show);
    assert_eq!(h.scene().selected_ids(), [ids[0].clone(), ids[2].clone()]);
    let selected = egui::Color32::from_rgb(0x70, 0x4b, 0x34);
    let fills = |shapes: &[ClippedShape]| {
        primitives(shapes)
            .into_iter()
            .filter(|s| matches!(s,egui::Shape::Rect(r) if r.fill==selected))
            .count()
    };
    assert_eq!(fills(&paint(&mut h, vec![], hierarchy::show)), 2);
    h.drag(
        pos2(c.x + 150.0, c.y + 35.0),
        b,
        PointerButton::Primary,
        hierarchy::show,
    );
    assert_eq!(h.scene().selected_ids(), &ids[1..]);
    h.click(pos2(600.0, 600.0), hierarchy::show);
    assert!(h.scene().selected_ids().is_empty());
    let fixture = ProjectFixture::new("");
    fixture.write_asset("one.txt", "one");
    open_asset_fixture(&mut h, &fixture);
    let labels = project_panel_frame(&mut h, vec![]);
    h.click(position_of(&labels, "one.txt"), project_panel::show);
    let shapes = paint(&mut h, vec![], project_panel::show);
    assert!(
        primitives(&shapes)
            .into_iter()
            .any(|s| matches!(s,egui::Shape::Rect(r) if r.fill==selected && r.rect.width()>80.0))
    );
}
fn project_menu(h: &mut Harness, at: Pos2) -> Vec<(String, Pos2)> {
    for e in [
        Event::PointerMoved(at),
        button(at, PointerButton::Secondary, true),
        button(at, PointerButton::Secondary, false),
    ] {
        project_panel_frame(h, vec![e]);
    }
    project_panel_frame(h, vec![])
}
#[test]
fn project_tree_reuses_rename_and_trash_confirmation_but_not_on_the_assets_root() {
    for (name, action) in [("Parent", "Rename"), ("Leaf", "Delete"), ("Assets", "root")] {
        let fixture = ProjectFixture::new("");
        fixture.write_asset("Parent/Leaf/untouched.txt", "sample");
        let mut h = Harness::new();
        open_asset_fixture(&mut h, &fixture);
        let labels = project_panel_frame(&mut h, vec![]);
        let at = labels
            .iter()
            .filter(|(t, p)| t == name && p.x < 180.0)
            .map(|(_, p)| *p)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();
        let menu = project_menu(&mut h, at);
        if action == "root" {
            assert!(!menu.iter().any(|(s, _)| s == "Delete" || s == "Rename"));
        } else {
            position_of(&menu, "Rename");
            position_of(&menu, "Delete");
            h.click(position_of(&menu, action), project_panel::show);
            match h.state.project_dialog.unwrap() {
                project_panel::ProjectDialog::Rename { path, .. } => assert_eq!(path, "Parent"),
                project_panel::ProjectDialog::Delete { paths, .. } => {
                    assert_eq!(paths, ["Parent/Leaf"])
                }
                _ => panic!("expected the existing asset dialog"),
            }
        }
        assert!(fixture.0.join("Assets/Parent/Leaf/untouched.txt").is_file());
    }
}
#[test]
fn material_texture_popup_groups_only_direct_active_folder_matches_and_assigns_the_right_path() {
    let (fixture, mut h) = material_texture_fixture();
    for name in [
        "Active/near.png",
        "Active/sub/deep.png",
        "ActiveExtra/prefix.png",
        "root.png",
    ] {
        fixture.write_asset(name, "");
    }
    open_asset_fixture(&mut h, &fixture);
    h.state.current_folder = "Active".to_owned();
    let row = position_of(&inspector_frame(&mut h, vec![]), "None");
    inspector_click(&mut h, row);
    let popup = inspector_frame(&mut h, vec![]);
    let first = position_of(&popup, "Current folder");
    let near = position_of(&popup, "near.png");
    let other = position_of(&popup, "Other textures");
    assert!(first.y < near.y && near.y < other.y);
    assert_eq!(popup.iter().filter(|(s, _)| s == "near.png").count(), 1);
    for label in ["deep.png", "prefix.png", "root.png", "brick.png"] {
        assert!(position_of(&popup, label).y > other.y);
    }
    assert!(!popup.iter().any(|(s, _)| s == "a.fbx"));
    inspector_click(&mut h, near);
    assert!(saved_material(&fixture).contains("base_color_texture = \"Active/near.png\""));
    let field = position_of(&inspector_frame(&mut h, vec![]), "near.png");
    inspector_click(&mut h, field);
    let popup = inspector_frame(&mut h, vec![]);
    let none = last_position_of(&popup, "None");
    inspector_click(&mut h, none);
    assert!(!saved_material(&fixture).contains("Active/near.png"));
}
