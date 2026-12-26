use super::*;
use egui::{FullOutput, Key, Theme};

fn frame(
    h: &mut Harness,
    size: [f32; 2],
    events: Vec<Event>,
    mut draw: impl FnMut(&mut egui::Ui, &mut EditorState),
) -> FullOutput {
    let mut input = h.input(events);
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size.into()));
    let mut out = h.ctx.run_ui(input, |ui| draw(ui, &mut h.state));
    out.textures_delta.clear();
    out
}

fn visible(out: &FullOutput, label: &str) -> Pos2 {
    out.shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else {
                return None;
            };
            let at = t.pos + t.galley.rect.center().to_vec2();
            (t.galley.text() == label && s.clip_rect.contains(at)).then_some(at)
        })
        .unwrap_or_else(|| panic!("not visible: {label}"))
}

#[test]
fn settings_tabs_switch_at_narrow_width_without_resize_and_copy_real_versions() {
    for theme in [Theme::Dark, Theme::Light] {
        let mut h = Harness::new();
        h.ctx = editor_context();
        h.ctx.set_theme(theme);
        let mut prefs = preferences::Preferences::default();
        prefs.select_tab(preferences::PreferencesTab::Appearance);
        let context = preferences::PreferencesContext {
            project_root: None,
            cache_locked: false,
        };
        let status = crate::mcp::McpStatus::default();
        let mut draw = |h: &mut Harness, events| {
            frame(h, [344.0, 430.0], events, |ui, _| {
                preferences::show(ui.ctx(), &mut prefs, &status, &context);
            })
        };
        for _ in 0..4 {
            draw(&mut h, vec![]);
        }
        let first = draw(&mut h, vec![]);
        visible(&first, "Accent color");
        let window = egui::Id::new("editor_preferences");
        let before = h.ctx.memory(|m| m.area_rect(window).unwrap()).size();
        let libraries = visible(&first, "Libraries");
        draw(&mut h, vec![Event::PointerMoved(libraries)]);
        draw(
            &mut h,
            vec![button(libraries, PointerButton::Primary, true)],
        );
        draw(
            &mut h,
            vec![button(libraries, PointerButton::Primary, false)],
        );
        let list = draw(&mut h, vec![]);
        visible(&list, "ISteamInput006");
        visible(&list, "steamworks-sys (SDK package)");
        let at = visible(&list, "About");
        let hover = draw(&mut h, vec![Event::PointerMoved(at)]);
        assert_eq!(visible(&hover, "About"), at);
        draw(&mut h, vec![button(at, PointerButton::Primary, true)]);
        draw(&mut h, vec![button(at, PointerButton::Primary, false)]);
        for _ in 0..4 {
            draw(&mut h, vec![]);
        }
        let after = h.ctx.memory(|m| m.area_rect(window).unwrap()).size();
        assert!((after - before).length() < 2.0, "{before:?} → {after:?}");
        let copy = visible(&draw(&mut h, vec![]), "Copy versions");
        draw(&mut h, vec![Event::PointerMoved(copy)]);
        draw(&mut h, vec![button(copy, PointerButton::Primary, true)]);
        let out = draw(&mut h, vec![button(copy, PointerButton::Primary, false)]);
        assert!(out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s.starts_with(&format!("rve-editor {}\n", crate::VERSION)) && s.contains("rve-sdk"))));
    }
}

#[test]
fn build_setup_reaches_cancel_at_narrow_width_with_a_long_path() {
    let p = ProjectFixture::new("");
    for theme in [Theme::Dark, Theme::Light] {
        let mut h = Harness::new();
        h.ctx = editor_context();
        h.ctx.set_theme(theme);
        open_asset_fixture(&mut h, &p);
        let folder = std::env::temp_dir().join("long-build-directory-with-no-breaks".repeat(5));
        h.state.build_settings = Some(crate::build::BuildSettings {
            folder: folder.display().to_string(),
            with_server: false,
            profile: crate::build::BuildProfile::Release,
            debug_error: None,
            tool_error: None,
            error: None,
        });
        let mut dock = DockState::new(vec![Tab::Project]);
        let mut draw = |h: &mut Harness, events| {
            frame(h, [356.0, 260.0], events, |ui, state| {
                super::show(ui, state, &mut dock);
            })
        };
        for _ in 0..4 {
            draw(&mut h, vec![]);
        }
        let cancel = visible(&draw(&mut h, vec![]), "Cancel");
        let hover = draw(&mut h, vec![Event::PointerMoved(cancel)]);
        assert_eq!(visible(&hover, "Cancel"), cancel);
        draw(&mut h, vec![button(cancel, PointerButton::Primary, true)]);
        draw(&mut h, vec![button(cancel, PointerButton::Primary, false)]);
        assert!(h.state.build_settings.is_none() && h.state.actions.is_empty());
    }
}

#[test]
fn build_progress_keeps_native_modal_and_ignores_escape_and_outside_clicks() {
    let p = ProjectFixture::new("");
    let mut h = Harness::new();
    h.ctx = editor_context();
    open_asset_fixture(&mut h, &p);
    // The UI does not poll the job here. A harmless child supplies the real BuildJob,
    // without a game build or filesystem publication.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.arg("--list");
    let mut job = crate::build::BuildJob::spawn(child, p.0.join("build-output")).unwrap();
    let mut dock = DockState::new(vec![Tab::Project]);
    let mut draw = |h: &mut Harness, events| {
        frame(h, [615.0, 330.0], events, |ui, state| {
            super::show(ui, state, &mut dock);
        })
    };
    h.state.build = Some(job);
    for _ in 0..3 {
        draw(&mut h, vec![]);
    }
    visible(&draw(&mut h, vec![]), "Build running…");
    job = h.state.build.take().unwrap();
    job.stage = Some(crate::build::BuildStage::Assets);
    h.state.build = Some(job);
    let out = draw(
        &mut h,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    visible(&out, "Stage 4/5: Building assets");
    let outside = pos2(10.0, 31.0);
    draw(&mut h, vec![Event::PointerMoved(outside)]);
    draw(&mut h, vec![button(outside, PointerButton::Primary, true)]);
    let after = draw(&mut h, vec![button(outside, PointerButton::Primary, false)]);
    visible(&after, "Stage 4/5: Building assets");
    assert!(h.state.player_build_modal_open());
    assert!(h.state.actions.is_empty());
}

#[test]
fn preview_modal_defers_to_recovery_and_background_button_preserves_work() {
    let mut h = Harness::new();
    h.state.scene = None;
    h.state.project_previews.open(
        Path::new("sample"),
        &[crate::assets_fs::AssetEntry {
            name: "paint.rvemat".into(),
            path: "paint.rvemat".into(),
            is_dir: false,
            children: Vec::new(),
        }],
    );
    h.state.recovery_prompt = Some(crate::state::RecoveryPrompt {
        scene: None,
        copies: Vec::new(),
        errors: Vec::new(),
    });
    assert!(!h.state.preview_modal_open());
    h.state.recovery_prompt = None;
    assert!(h.state.editor_modal_open());
    let mut dock = DockState::new(vec![Tab::Project]);
    let mut draw = |h: &mut Harness, events| {
        frame(h, [540.0, 330.0], events, |ui, state| {
            super::show(ui, state, &mut dock)
        })
    };
    for _ in 0..3 {
        draw(&mut h, vec![]);
    }
    let at = visible(&draw(&mut h, vec![]), "Continue in background");
    draw(&mut h, vec![Event::PointerMoved(at)]);
    draw(&mut h, vec![button(at, PointerButton::Primary, true)]);
    draw(&mut h, vec![button(at, PointerButton::Primary, false)]);
    assert!(!h.state.editor_modal_open());
    assert!(h.state.project_previews.pending());
}
