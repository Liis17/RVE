use super::*;
use crate::settings::AppearanceSettings;
use egui::{Color32, Theme};

fn contrast(a: Color32, b: Color32) -> f32 {
    let luminance = |color: Color32| {
        let c = egui::Rgba::from(color);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
    };
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn editor_accent_restores_both_themes_and_never_reaches_the_game_overlay() {
    let ctx = editor_context();
    let dark = ctx.style_of(Theme::Dark);
    let light = ctx.style_of(Theme::Light);
    assert_eq!(super::appearance::item_fill(&ctx), ITEM_SELECTION);
    for color in [[0, 0, 0], [255, 255, 255], [0, 255, 255], [23, 64, 190]] {
        super::appearance::set_accent(&ctx, Some(color));
        let raw = super::appearance::rgb(color);
        assert_eq!(super::appearance::item_fill(&ctx), raw);
        assert!(contrast(raw, super::appearance::item_ink(&ctx).unwrap()) >= 4.5);
        let mut out = ctx.run_ui(Default::default(), |_| {});
        out.textures_delta.clear();
        for (theme, original) in [(Theme::Dark, &dark), (Theme::Light, &light)] {
            ctx.set_theme(theme);
            let style = ctx.style_of(theme);
            let selected = style.visuals.selection;
            assert!(
                contrast(selected.stroke.color, selected.bg_fill) >= 4.5,
                "{theme:?} {color:?}"
            );
            assert!(
                contrast(selected.stroke.color, style.visuals.panel_fill) >= 4.5,
                "{theme:?} focus {color:?}"
            );
            super::appearance::with_game_selection(&ctx, || {
                assert_eq!(
                    ctx.global_style().visuals.selection,
                    original.visuals.selection
                )
            });
            assert_eq!(*ctx.global_style(), *style);
        }
    }
    super::appearance::set_accent(&ctx, None);
    assert_eq!(super::appearance::item_fill(&ctx), ITEM_SELECTION);
    assert!(super::appearance::item_ink(&ctx).is_none());
    assert_eq!(*ctx.style_of(Theme::Dark), *dark);
    assert_eq!(*ctx.style_of(Theme::Light), *light);
}

#[test]
fn appearance_swatches_reset_independently_of_each_other_and_the_width() {
    let mut h = Harness::new();
    let mut prefs = preferences::Preferences::default();
    let context = preferences::PreferencesContext {
        project_root: None,
        cache_locked: false,
    };
    prefs.set_appearance(AppearanceSettings {
        focus_border: 4.5,
        accent_color: Some([11, 102, 31]),
        focus_border_color: Some([8, 55, 124]),
        ..AppearanceSettings::default()
    });
    prefs.open(&Default::default());
    prefs.select_tab(preferences::PreferencesTab::Appearance);
    for _ in 0..3 {
        preferences_frame(&mut h, &mut prefs, &context, vec![]);
    }
    for title in ["Active panel border color", "Accent color"] {
        let shown = preferences_frame(&mut h, &mut prefs, &context, vec![]);
        let y = position_of(&shown, title).y;
        let reset = shown
            .iter()
            .find(|(text, pos)| text == "Reset" && (pos.y - y).abs() < 4.0)
            .expect("row-local Reset")
            .1;
        preferences_click(&mut h, &mut prefs, &context, reset);
        let current = prefs.appearance();
        assert_eq!(current.focus_border, 4.5);
        assert_eq!(current.focus_border_color, None);
        assert_eq!(
            focus_border_stroke(current),
            egui::Stroke::new(4.5, ITEM_SELECTION)
        );
        if title == "Accent color" {
            assert_eq!(current.accent_color, None);
        } else {
            assert_eq!(current.accent_color, Some([11, 102, 31]));
        }
    }
}

#[test]
fn project_and_hierarchy_paint_the_accent_not_the_independent_border() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("models/a.txt", "");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    h.state.project_selection = Some("models".into());
    h.state.project_files.paths.insert("models".into());
    h.scene_mut().select(Some("camera"));
    let pick = [9, 77, 185];
    let accent = super::appearance::rgb(pick);
    super::appearance::set_accent(&h.ctx, Some(pick));
    let appearance = AppearanceSettings {
        accent_color: Some(pick),
        focus_border_color: Some([230, 40, 16]),
        ..Default::default()
    };
    let border = focus_border_stroke(appearance);
    assert_eq!(
        border,
        egui::Stroke::new(2.0, Color32::from_rgb(230, 40, 16))
    );
    fn fills(shape: &egui::Shape, color: Color32) -> usize {
        match shape {
            egui::Shape::Rect(r) => usize::from(r.fill == color),
            egui::Shape::Vec(parts) => parts.iter().map(|s| fills(s, color)).sum(),
            _ => 0,
        }
    }
    for (panel, min) in [
        (project_panel::show as Panel, 2),
        (hierarchy::show as Panel, 1),
    ] {
        let input = h.input(vec![]);
        let mut out = h.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| panel(ui, &mut h.state));
        });
        out.textures_delta.clear();
        let count = |color| {
            out.shapes
                .iter()
                .map(|s| fills(&s.shape, color))
                .sum::<usize>()
        };
        assert!(
            count(accent) >= min,
            "did not paint Project tree + tile or Hierarchy row"
        );
        assert_eq!(count(border.color), 0);
    }
    let mut out = h.ctx.run_ui(Default::default(), |ui| {
        paint_marquee(ui, Rect::from_min_size(pos2(0., 0.), vec2(40., 40.)))
    });
    out.textures_delta.clear();
    assert!(out.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Rect(r) if r.stroke.color == accent && r.stroke.width==1.)));
}

#[test]
fn choosing_an_accent_in_the_actual_picker_leaves_the_border_untouched() {
    let mut h = Harness::new();
    let mut prefs = preferences::Preferences::default();
    let context = preferences::PreferencesContext {
        project_root: None,
        cache_locked: false,
    };
    let accent = [30, 150, 100];
    let border = [18, 81, 222];
    prefs.set_appearance(AppearanceSettings {
        focus_border: 5.0,
        accent_color: Some(accent),
        focus_border_color: Some(border),
        ..AppearanceSettings::default()
    });
    prefs.open(&Default::default());
    prefs.select_tab(preferences::PreferencesTab::Appearance);
    let shapes = |h: &mut Harness, prefs: &mut preferences::Preferences| {
        let input = h.input(vec![]);
        let mut out = h.ctx.run_ui(input, |ui| {
            preferences::show(ui.ctx(), prefs, &Default::default(), &context)
        });
        out.textures_delta.clear();
        out.shapes
    };
    for _ in 0..3 {
        shapes(&mut h, &mut prefs);
    }
    let swatch = shapes(&mut h, &mut prefs)
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Rect(rect) if rect.fill == super::appearance::rgb(accent) => {
                Some(rect.rect.center())
            }
            _ => None,
        })
        .expect("painted accent swatch");
    preferences_click(&mut h, &mut prefs, &context, swatch);
    assert_eq!(
        prefs.appearance().accent_color,
        Some(accent),
        "opening is not an edit"
    );
    // Use the picker's actual two-dimensional color surface, not hard-coded screen coordinates.
    let surface = shapes(&mut h, &mut prefs)
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Mesh(mesh) => {
                let r = mesh.calc_bounds();
                (r.width() > 100. && (r.width() - r.height()).abs() < 1.).then_some(r)
            }
            _ => None,
        })
        .expect("open saturation/value palette");
    preferences_click(
        &mut h,
        &mut prefs,
        &context,
        surface.min + surface.size() * 0.27,
    );
    let picked = prefs.appearance();
    assert_ne!(picked.accent_color, Some(accent));
    assert!(picked.accent_color.is_some());
    assert_eq!(picked.focus_border_color, Some(border));
    assert_eq!(picked.focus_border, 5.);
}
