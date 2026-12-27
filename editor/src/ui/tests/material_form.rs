use super::*;

const ASSET: &str = "materials/oxidized_brass.rvemat";
const SHADER: &str = "shaders/fixture.rveshader";

fn fixture() -> (ProjectFixture, Harness) {
    let fixture = ProjectFixture::new("");
    let shader = engine_scene::ShaderAsset::template("Fixture")
        .replace("type = \"color\"", "type = \"vec4\"")
        .replace("[1.0, 1.0, 1.0]", "[0.1, 0.2, 0.3, 0.4]")
        .replace(" * tint;", " * tint.rgb;");
    fixture.write_asset(SHADER, &shader);
    fixture.write_asset(
        ASSET,
        &format!("shader = \"{SHADER}\"\n[texture_scales]\nalbedo = 3.0\n"),
    );
    fixture.write_asset("textures/brick.png", "");
    let mut h = Harness::new();
    h.ctx = super::editor_context();
    open_asset_fixture(&mut h, &fixture);
    h.state.inspected_asset = Some(ASSET.to_owned());
    (fixture, h)
}

fn frame(h: &mut Harness, size: [f32; 2], events: Vec<Event>) -> Vec<(String, Pos2)> {
    let mut input = h.input(events);
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size.into()));
    let state = &mut h.state;
    let mut output = h.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let before = ui.style().clone();
                inspector::show(ui, state);
                assert_eq!(
                    *before,
                    **ui.style(),
                    "the material style leaked out of the form"
                );
                assert!(
                    ui.min_rect().width() <= size[0] + 0.5,
                    "form grew beyond its dock: {:?} vs {size:?}",
                    ui.min_rect()
                );
            });
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

fn click(h: &mut Harness, size: [f32; 2], at: Pos2) {
    for events in [
        vec![Event::PointerMoved(at)],
        vec![button(at, PointerButton::Primary, true)],
        vec![button(at, PointerButton::Primary, false)],
        vec![],
    ] {
        frame(h, size, events);
    }
}

#[test]
fn narrow_material_form_wraps_vec4_and_resets_the_saved_texture_scale() {
    let (project, mut h) = fixture();
    // Enough vertical space to operate the last field. The real narrow-scroll regression
    // also checks pointer/wheel interactions with a reserved, overflowing track.
    let size = [214.0, 620.0];
    frame(&mut h, size, vec![]);
    let shown = frame(&mut h, size, vec![]);
    let values = (1..=4)
        .map(|i| {
            shown
                .iter()
                .find(|(label, _)| {
                    label
                        .parse::<f32>()
                        .is_ok_and(|v| (v - i as f32 / 10.0).abs() < 0.001)
                })
                .unwrap_or_else(|| panic!("{shown:?}"))
                .1
        })
        .collect::<Vec<_>>();
    for pos in &values {
        assert!(
            (0.0..size[0]).contains(&pos.x) && (0.0..size[1]).contains(&pos.y),
            "{values:?}"
        );
    }
    assert!(values[0].x < values[1].x && values[2].x < values[3].x);
    assert!(
        values[2].y > values[0].y,
        "expected two editable rows, got {values:?}"
    );
    let y = position_of(&shown, "Texture Scale").y;
    let reset = shown
        .iter()
        .find(|(label, at)| label == "↺" && (at.y - y).abs() < 4.0)
        .unwrap()
        .1;
    click(&mut h, size, reset);
    let material = engine_scene::MaterialAsset::parse(
        ASSET,
        &std::fs::read_to_string(project.0.join("Assets").join(ASSET)).unwrap(),
    )
    .unwrap();
    assert!(!material.texture_scales.contains_key("albedo"));
}

#[test]
fn material_actions_remain_keyboard_operable_in_both_editor_themes() {
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let (_project, mut h) = fixture();
        h.ctx.set_theme(theme);
        let size = [370.0, 650.0];
        let shown = frame(&mut h, size, vec![]);
        let preview = position_of(&shown, "Preview");
        for _ in 0..15 {
            frame(&mut h, size, vec![key(egui::Key::Tab)]);
            if h.ctx
                .memory(|mem| mem.focused())
                .and_then(|id| h.ctx.read_response(id))
                .is_some_and(|r| r.rect.contains(preview))
            {
                break;
            }
        }
        frame(&mut h, size, vec![key(egui::Key::Enter)]);
        assert!(h.state.preview_requested);
        assert_eq!(h.state.material_preview_asset.as_deref(), Some(ASSET));
    }
}

#[test]
fn two_mesh_slots_for_the_same_asset_have_independent_texture_pickers() {
    let (_project, mut h) = fixture();
    h.state.inspected_asset = None;
    let shared = VirtualPath::parse(ASSET).unwrap();
    let id = h
        .scene_mut()
        .create_object(
            &NewObject::Mesh(VirtualPath::parse("model.fbx").unwrap(), [0.0; 3].into()),
            None,
        )
        .unwrap();
    h.scene_mut()
        .set_mesh_materials(&id, vec![Some(shared.clone()), Some(shared)])
        .unwrap();
    h.scene_mut().select(Some(&id));
    let size = [410.0, 2500.0];
    frame(&mut h, size, vec![]);
    let shown = frame(&mut h, size, vec![]);
    assert_eq!(
        shown
            .iter()
            .filter(|(s, _)| s == "Edits change this asset for every object that uses it.")
            .count(),
        2
    );
    let texture_fields: Vec<_> = shown
        .iter()
        .filter(|(s, _)| s == "None")
        .map(|(_, at)| *at)
        .collect();
    assert!(texture_fields.len() >= 2, "{shown:?}");
    let bottom = *texture_fields.last().unwrap();
    click(&mut h, size, bottom);
    let popup = frame(&mut h, size, vec![]);
    let tiles = popup
        .iter()
        .filter(|(s, _)| s == "brick.png")
        .collect::<Vec<_>>();
    assert_eq!(
        tiles.len(),
        1,
        "duplicate popup for the shared path: {popup:?}"
    );
    assert!(
        tiles[0].1.y > texture_fields[texture_fields.len() - 2].y,
        "picker must belong to the lower slot"
    );
    click(&mut h, size, tiles[0].1);
    let asset = h
        .state
        .materials
        .material(ASSET)
        .unwrap()
        .effective_asset()
        .unwrap();
    assert_eq!(
        asset.properties["albedo"].as_str(),
        Some("textures/brick.png")
    );
}
