use super::*;
use egui::{Color32, FullOutput, Theme};

fn panel_frame(h: &mut Harness, width: f32, events: Vec<Event>, panel: Panel) -> FullOutput {
    let mut input = h.input(events);
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 300.0)));
    let mut out = h.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| panel(ui, &mut h.state));
    });
    out.textures_delta.clear();
    out
}

fn glyph_rect(out: &FullOutput, label: &str) -> Rect {
    out.shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else {
                return None;
            };
            if t.galley.text() != label {
                return None;
            }
            let rect = t.galley.rect.translate(t.pos.to_vec2());
            s.clip_rect.expand(0.75).contains_rect(rect).then_some(rect)
        })
        .unwrap_or_else(|| panic!("fully visible text missing: {label}"))
}

fn fill_containing(out: &FullOutput, rect: Rect, color: Color32) -> bool {
    out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == color && r.rect.contains_rect(rect) && s.clip_rect.expand(0.75).contains_rect(rect)))
}

#[test]
fn narrow_project_keeps_a_complete_asset_and_fixed_hover_geometry_in_both_themes() {
    let p = ProjectFixture::new("");
    p.write_asset("Library/gold.rvemat", "");
    p.write_asset("very_long_folder_name/example.txt", "");
    for theme in [Theme::Dark, Theme::Light] {
        for width in [214.0, 360.0, 840.0] {
            let mut h = Harness::new();
            h.ctx = editor_context();
            h.ctx.set_theme(theme);
            open_asset_fixture(&mut h, &p);
            h.state.current_folder = "Library".into();
            let accent = [244, 202, 80];
            appearance::set_accent(&h.ctx, Some(accent));
            h.state.project_selection = Some("Library/gold.rvemat".into());
            for _ in 0..3 {
                panel_frame(&mut h, width, vec![], project_panel::show);
            }
            let old = panel_frame(&mut h, width, vec![], project_panel::show);
            let name = glyph_rect(&old, "gold.rvemat");
            assert!(fill_containing(&old, name, appearance::rgb(accent)));
            let new = panel_frame(
                &mut h,
                width,
                vec![Event::PointerMoved(name.center())],
                project_panel::show,
            );
            assert_eq!(name, glyph_rect(&new, "gold.rvemat"));
            assert!(name.right() < width);
            if width >= 360.0 {
                assert!(glyph_rect(&new, "Search").right() <= width);
            }
        }
    }
}

#[test]
fn hierarchy_search_edits_the_filter_without_reflow_or_scene_edits() {
    for theme in [Theme::Dark, Theme::Light] {
        let mut h = Harness::new();
        h.ctx = editor_context();
        h.ctx.set_theme(theme);
        let revision = h.scene().revision();
        for _ in 0..3 {
            panel_frame(&mut h, 176.0, vec![], hierarchy::show);
        }
        let old = panel_frame(&mut h, 176.0, vec![], hierarchy::show);
        glyph_rect(&old, "Directional Light");
        let camera = glyph_rect(&old, "Camera");
        let search = glyph_rect(&old, "Search");
        let hover = panel_frame(
            &mut h,
            176.0,
            vec![Event::PointerMoved(camera.center())],
            hierarchy::show,
        );
        assert_eq!(camera, glyph_rect(&hover, "Camera"));
        assert_eq!(search, glyph_rect(&hover, "Search"));
        let at = search.center();
        for event in [
            Event::PointerMoved(at),
            button(at, PointerButton::Primary, true),
            button(at, PointerButton::Primary, false),
            Event::Text("cam".into()),
        ] {
            panel_frame(&mut h, 176.0, vec![event], hierarchy::show);
        }
        let filtered = panel_frame(&mut h, 176.0, vec![], hierarchy::show);
        assert_eq!(h.state.hierarchy_filter, "cam");
        glyph_rect(&filtered, "Camera");
        assert!(
            !texts(&filtered.shapes)
                .iter()
                .any(|(label, _)| label == "Directional Light")
        );
        assert_eq!(h.scene().revision(), revision);
    }
}

#[test]
fn native_dock_moves_the_active_surface_when_switching_tabs_in_both_themes() {
    for theme in [Theme::Dark, Theme::Light] {
        let mut h = Harness::new();
        h.ctx = editor_context();
        h.ctx.set_theme(theme);
        let mut dock = DockState::new(vec![Tab::Hierarchy, Tab::Console]);
        let mut draw = |h: &mut Harness, events| {
            let mut input = h.input(events);
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(287.0, 280.0)));
            let mut out = h.ctx.run_ui(input, |ui| {
                crate::layout::show_dock(ui, &mut h.state, &mut dock);
            });
            out.textures_delta.clear();
            out
        };
        for _ in 0..3 {
            draw(&mut h, vec![]);
        }
        let first = draw(&mut h, vec![]);
        let inactive = glyph_rect(&first, "Console");
        let mut shelf = Color32::PLACEHOLDER;
        let mut sample = h.ctx.run_ui(Default::default(), |ui| {
            shelf = workspace_chrome::Surfaces::new(ui).shelf
        });
        sample.textures_delta.clear();
        // The rail itself is under both tabs; the *smallest* opaque backing is the native tab.
        let backing = |out: &FullOutput, r: Rect| {
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(b) if b.fill.is_opaque() && b.rect.contains_rect(r) => {
                        Some((b.rect.area(), b.fill))
                    }
                    _ => None,
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap()
                .1
        };
        assert_eq!(backing(&first, inactive), shelf);
        assert_ne!(backing(&first, glyph_rect(&first, "Hierarchy")), shelf);
        let at = inactive.center();
        for e in [
            Event::PointerMoved(at),
            button(at, PointerButton::Primary, true),
            button(at, PointerButton::Primary, false),
            Event::PointerGone,
        ] {
            draw(&mut h, vec![e]);
        }
        let last = draw(&mut h, vec![]);
        assert_eq!(backing(&last, glyph_rect(&last, "Hierarchy")), shelf);
        assert_ne!(backing(&last, glyph_rect(&last, "Console")), shelf);
    }
}
