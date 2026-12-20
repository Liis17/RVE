use super::*;
use crate::settings::WindowBackdrop;
use crate::window_backdrop::{Effect, Session};

fn workspace_frame(
    h: &mut Harness,
    dock: &mut DockState<Tab>,
    prefs: &mut preferences::Preferences,
    events: Vec<Event>,
) -> egui::FullOutput {
    let input = h.input(events);
    let mut out = h.ctx.run_ui(input, |ui| {
        show_with_mcp(
            ui,
            &mut h.state,
            dock,
            prefs,
            &Default::default(),
            &Default::default(),
        );
    });
    out.textures_delta.clear();
    out
}

/// Interior points are deliberately away from antialiased strokes and text.
fn opaque_fill_at(shapes: &[egui::epaint::ClippedShape], point: Pos2) -> bool {
    fn opaque_shape_at(shape: &egui::Shape, point: Pos2) -> bool {
        match shape {
            egui::Shape::Rect(rect) => rect.fill.a() == 255 && rect.rect.contains(point),
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| opaque_shape_at(shape, point)),
            _ => false,
        }
    }
    shapes
        .iter()
        .any(|shape| shape.clip_rect.contains(point) && opaque_shape_at(&shape.shape, point))
}

fn leaf_rect(dock: &DockState<Tab>, tab: Tab) -> Rect {
    dock.leaf(dock.find_tab(&tab).unwrap().node_path())
        .unwrap()
        .rect
}

#[test]
fn active_native_backdrop_exposes_only_idle_split_gaps_and_keeps_panels_and_drag_opaque() {
    let fixture = ProjectFixture::new("");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let mut dock = DockState::new(vec![Tab::Scene, Tab::Game]);
    dock.main_surface_mut()
        .split_right(egui_dock::NodeIndex::root(), 0.5, vec![Tab::Inspector]);
    let mut prefs = preferences::Preferences::default();
    prefs.backdrop = Session {
        requested: WindowBackdrop::Mica,
        effect: Effect::SystemMaterial,
    };
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        h.ctx.set_theme(theme);
        for _ in 0..2 {
            workspace_frame(&mut h, &mut dock, &mut prefs, vec![Event::PointerGone]);
        }
        let idle = workspace_frame(&mut h, &mut dock, &mut prefs, vec![]);
        assert!(h.state.backdrop_dock_gaps);
        let scene = leaf_rect(&dock, Tab::Scene);
        let inspector = leaf_rect(&dock, Tab::Inspector);
        assert!((inspector.left() - scene.right() - 5.0).abs() < 0.1);
        let gap = pos2((inspector.left() + scene.right()) / 2.0, scene.center().y);
        assert!(!opaque_fill_at(&idle.shapes, gap));
        for point in [
            scene.center(),
            inspector.center(),
            pos2(800.0, 10.0),
            pos2(800.0, 710.0),
        ] {
            assert!(
                opaque_fill_at(&idle.shapes, point),
                "uncovered pane/chrome at {point:?}"
            );
        }

        workspace_frame(
            &mut h,
            &mut dock,
            &mut prefs,
            vec![Event::PointerMoved(gap)],
        );
        let hovered = workspace_frame(&mut h, &mut dock, &mut prefs, vec![]);
        assert_eq!(
            hovered.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal
        );
        assert!(opaque_fill_at(&hovered.shapes, gap));
        workspace_frame(
            &mut h,
            &mut dock,
            &mut prefs,
            vec![button(gap, PointerButton::Primary, true)],
        );
        let moved = gap + vec2(35.0, 0.0);
        workspace_frame(
            &mut h,
            &mut dock,
            &mut prefs,
            vec![Event::PointerMoved(moved)],
        );
        let dragged = workspace_frame(&mut h, &mut dock, &mut prefs, vec![]);
        let scene_after_drag = leaf_rect(&dock, Tab::Scene);
        let inspector_after_drag = leaf_rect(&dock, Tab::Inspector);
        assert!(scene_after_drag.right() > scene.right() + 20.0);
        let new_gap = pos2(
            (inspector_after_drag.left() + scene_after_drag.right()) / 2.0,
            scene_after_drag.center().y,
        );
        assert!(opaque_fill_at(&dragged.shapes, new_gap));
        workspace_frame(
            &mut h,
            &mut dock,
            &mut prefs,
            vec![button(moved, PointerButton::Primary, false)],
        );

        let game = dock.find_tab(&Tab::Game).unwrap();
        dock.set_active_tab(game).unwrap();
        let game_output = workspace_frame(&mut h, &mut dock, &mut prefs, vec![Event::PointerGone]);
        assert!(opaque_fill_at(
            &game_output.shapes,
            leaf_rect(&dock, Tab::Game).center()
        ));
    }

    for fallback in [
        Effect::UnsupportedSurface,
        Effect::UnsupportedWindows,
        Effect::NativeFailure,
        Effect::PendingSurface,
        Effect::Solid,
    ] {
        prefs.backdrop.effect = fallback;
        workspace_frame(&mut h, &mut dock, &mut prefs, vec![]);
        let scene = leaf_rect(&dock, Tab::Scene);
        let inspector = leaf_rect(&dock, Tab::Inspector);
        assert!(!h.state.backdrop_dock_gaps);
        assert!((inspector.left() - scene.right() - 1.0).abs() < 0.1);
    }
    prefs.backdrop.effect = Effect::SystemMaterial;
    h.state.project = None;
    let welcome = workspace_frame(&mut h, &mut dock, &mut prefs, vec![]);
    assert!(!h.state.backdrop_dock_gaps);
    assert!(opaque_fill_at(&welcome.shapes, SCREEN.center()));
}

#[test]
fn appearance_dropdown_changes_the_next_launch_not_the_current_window_and_reports_fallback() {
    let mut h = Harness::new();
    let mut prefs = preferences::Preferences::default();
    let context = preferences::PreferencesContext {
        project_root: None,
        cache_locked: false,
    };
    prefs.open(&Default::default());
    prefs.select_tab(preferences::PreferencesTab::Appearance);
    for _ in 0..3 {
        preferences_frame(&mut h, &mut prefs, &context, vec![]);
    }
    let initial = preferences_frame(&mut h, &mut prefs, &context, vec![]);
    assert!(initial.iter().any(|(text, _)| text == "Window backdrop"));
    preferences_click(&mut h, &mut prefs, &context, position_of(&initial, "Solid"));
    let menu = preferences_frame(&mut h, &mut prefs, &context, vec![]);
    assert!(menu.iter().any(|(text, _)| text == "Mica"));
    preferences_click(&mut h, &mut prefs, &context, position_of(&menu, "Acrylic"));
    let next = preferences_frame(&mut h, &mut prefs, &context, vec![]);
    assert_eq!(prefs.appearance().window_backdrop, WindowBackdrop::Acrylic);
    assert!(!prefs.shows_dock_gaps());
    assert!(
        next.iter()
            .any(|(text, _)| text.contains("Restart the editor"))
    );
    prefs.backdrop = Session {
        requested: WindowBackdrop::Acrylic,
        effect: Effect::UnsupportedSurface,
    };
    let failed = preferences_frame(&mut h, &mut prefs, &context, vec![]);
    assert!(failed.iter().any(|(text, _)| text.contains("Using Solid.")));
    assert!(
        !failed
            .iter()
            .any(|(text, _)| text.contains("Restart the editor"))
    );
    assert!(!prefs.shows_dock_gaps());
}
