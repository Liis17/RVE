//! End-to-end pointer events on actual egui_dock headers and the native context menu.
use super::*;

fn frame(h: &mut Harness, dock: &mut DockState<Tab>, events: Vec<Event>) -> egui::FullOutput {
    let input = h.input(events);
    let mut output = h.ctx.run_ui(input, |ui| {
        crate::layout::show_dock(ui, &mut h.state, dock);
    });
    output.textures_delta.clear();
    output
}

fn click_text(h: &mut Harness, dock: &mut DockState<Tab>, label: &str, which: PointerButton) {
    let at = find_text(&frame(h, dock, vec![]).shapes, label)
        .unwrap_or_else(|| panic!("{label} not visible"));
    frame(h, dock, vec![Event::PointerMoved(at)]);
    frame(h, dock, vec![button(at, which, true)]);
    frame(h, dock, vec![button(at, which, false)]);
    frame(h, dock, vec![]);
}

fn drag(h: &mut Harness, dock: &mut DockState<Tab>, from: &str, to: Pos2) -> egui::CursorIcon {
    let origin = find_text(&frame(h, dock, vec![]).shapes, from).unwrap();
    frame(h, dock, vec![Event::PointerMoved(origin)]);
    frame(h, dock, vec![button(origin, PointerButton::Primary, true)]);
    for step in 1..=5 {
        frame(
            h,
            dock,
            vec![Event::PointerMoved(origin.lerp(to, step as f32 / 5.0))],
        );
    }
    let cursor = frame(h, dock, vec![]).platform_output.cursor_icon;
    frame(h, dock, vec![button(to, PointerButton::Primary, false)]);
    frame(h, dock, vec![]);
    cursor
}

#[test]
fn pinned_header_rejects_cross_panel_and_same_leaf_drags_but_neighbors_still_move() {
    let mut h = Harness::new();
    let mut dock = DockState::new(vec![Tab::Scene, Tab::Game, Tab::Profiler]);
    dock.main_surface_mut()
        .split_right(egui_dock::NodeIndex::root(), 0.50, vec![Tab::Inspector]);
    frame(&mut h, &mut dock, vec![]);
    click_text(&mut h, &mut dock, "Scene", PointerButton::Secondary);
    click_text(&mut h, &mut dock, "Pin", PointerButton::Primary);
    let before = dock.find_tab(&Tab::Scene).unwrap();
    for dest in ["Profiler", "Inspector"] {
        let at = find_text(&frame(&mut h, &mut dock, vec![]).shapes, dest).unwrap();
        assert_eq!(
            drag(&mut h, &mut dock, "📌 Scene", at),
            egui::CursorIcon::NotAllowed
        );
        assert_eq!(dock.find_tab(&Tab::Scene), Some(before));
    }
    let at = find_text(&frame(&mut h, &mut dock, vec![]).shapes, "Inspector").unwrap();
    drag(&mut h, &mut dock, "Game", at);
    assert_eq!(
        dock.find_tab(&Tab::Game).unwrap().node_path(),
        dock.find_tab(&Tab::Inspector).unwrap().node_path()
    );
    assert_eq!(dock.find_tab(&Tab::Scene), Some(before));
    click_text(&mut h, &mut dock, "📌 Scene", PointerButton::Secondary);
    let labels = frame(&mut h, &mut dock, vec![]).shapes;
    assert!(find_text(&labels, "Eject").is_none());
    assert!(find_text(&labels, "Close").is_some());
    click_text(&mut h, &mut dock, "Unpin", PointerButton::Primary);
    let at = find_text(&frame(&mut h, &mut dock, vec![]).shapes, "Inspector").unwrap();
    drag(&mut h, &mut dock, "Scene", at);
    assert_ne!(
        dock.find_tab(&Tab::Scene).unwrap().node_path(),
        before.node_path()
    );
}

#[test]
fn closing_a_pinned_tab_removes_its_pin_before_reopen() {
    let mut h = Harness::new();
    let mut dock = DockState::new(vec![Tab::Scene, Tab::Game]);
    h.state.dock_pins.tabs.insert(Tab::Scene);
    frame(&mut h, &mut dock, vec![]);
    click_text(&mut h, &mut dock, "📌 Scene", PointerButton::Secondary);
    click_text(&mut h, &mut dock, "Close", PointerButton::Primary);
    assert!(dock.find_tab(&Tab::Scene).is_none());
    assert!(!h.state.dock_pins.tabs.contains(&Tab::Scene));
    dock.push_to_first_leaf(Tab::Scene);
    assert!(find_text(&frame(&mut h, &mut dock, vec![]).shapes, "Scene").is_some());
}

#[test]
fn dirty_scene_header_keeps_its_id_and_clears_after_save() {
    use egui_dock::TabViewer;
    let mut h = Harness::new();
    let mut scene = Tab::Scene;
    let stable = (EditorTabs {
        state: &mut h.state,
    })
    .id(&mut scene);
    h.scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    h.state.dock_pins.tabs.insert(scene);
    let mut viewer = EditorTabs {
        state: &mut h.state,
    };
    assert_eq!(viewer.title(&mut scene).text(), "📌 Scene*");
    assert_eq!(viewer.id(&mut scene), stable);
    let file = std::env::temp_dir().join(format!("rve-scene-tab-{}.rvescene", std::process::id()));
    h.scene_mut()
        .save(&file, VirtualPath::parse("/test.rvescene").unwrap())
        .unwrap();
    std::fs::remove_file(file).unwrap();
    let mut viewer = EditorTabs {
        state: &mut h.state,
    };
    assert_eq!(viewer.title(&mut scene).text(), "📌 Scene");
    assert_eq!(viewer.id(&mut scene), stable);
}
