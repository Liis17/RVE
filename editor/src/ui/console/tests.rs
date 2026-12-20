use super::*;
use egui::{Event, FullOutput, Key, Modifiers, OutputCommand, PointerButton, RawInput, vec2};

#[derive(Default)]
struct Harness {
    ctx: egui::Context,
    log: ConsoleLog,
    other: String,
    width: Option<f32>,
    icons: crate::icons::IconCache,
    time: f64,
}

impl Harness {
    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 0.05;
        let mut output = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(self.width.unwrap_or(560.0), 200.0),
                )),
                events,
                focused: true,
                time: Some(self.time),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.other).id(Id::new("other")));
                    show_log(ui, &mut self.log, &self.icons);
                });
            },
        );
        output.textures_delta.clear();
        output
    }

    fn click(&mut self, pos: Pos2) -> FullOutput {
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(pos, true)]);
        self.frame(vec![button(pos, false)])
    }

    fn copy(&mut self) -> Vec<String> {
        copied(&self.frame(vec![Event::Copy]))
    }

    fn select_all(&mut self) {
        self.frame(vec![Event::Key {
            key: Key::A,
            physical_key: Some(Key::A),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
    }

    fn body(&self) -> Rect {
        self.ctx.read_response(text_id()).unwrap().rect
    }

    fn at_text(&mut self, text: &str) -> Pos2 {
        fn find(shape: &egui::Shape, text: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(s) if s.galley.text() == text => {
                    Some(s.pos + s.galley.rect.center().to_vec2())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        self.frame(vec![])
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, text))
            .unwrap()
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn copied(output: &FullOutput) -> Vec<String> {
    output
        .platform_output
        .commands
        .iter()
        .filter_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn selection_starts_in_trailing_space_and_spans_utf8_rows() {
    let mut h = Harness::default();
    h.log.info("start");
    h.log.warn("Жёлтый");
    h.log.error("конец");
    h.frame(vec![]);
    let origin = h.body().min;
    let font = log_font(&h.ctx.global_style());
    let height = h.ctx.fonts_mut(|f| f.row_height(&font));
    let from = origin + vec2(320.0, height * 0.5);
    let to = origin + vec2(320.0, height * 2.5);
    h.frame(vec![Event::PointerMoved(from)]);
    h.frame(vec![button(from, true)]);
    h.frame(vec![Event::PointerMoved(to)]);
    h.frame(vec![button(to, false)]);
    assert_eq!(h.copy(), ["\nЖёлтый\nконец"]);
    let copy_button = h.at_text("Copy Logs");
    assert_eq!(copied(&h.click(copy_button)), ["start\nЖёлтый\nконец"]);
    assert_eq!(h.copy(), ["\nЖёлтый\nконец"]);
}

#[test]
fn blank_viewport_and_filter_header_own_select_all_but_other_input_does_not() {
    let mut h = Harness {
        other: "other field".into(),
        ..Default::default()
    };
    h.log.info("α");
    h.log.warn("hidden");
    h.log.error("line\nдва");
    h.frame(vec![]);
    h.click(h.body().right_bottom() - vec2(30.0, 20.0));
    h.select_all();
    assert_eq!(h.copy(), ["α\nhidden\nline\nдва"]);
    let warn_button = h.at_text("Warn");
    h.click(warn_button);
    assert!(
        h.copy().is_empty(),
        "filter invalidates old character offsets"
    );
    h.select_all();
    assert_eq!(h.copy(), ["α\nline\nдва"]);
    let other = h.ctx.read_response(Id::new("other")).unwrap().rect.center();
    h.click(other);
    h.select_all();
    assert_eq!(h.copy(), ["other field"]);
    assert_eq!(h.other, "other field");
}

#[test]
fn all_includes_offscreen_entries_and_eviction_or_clear_forgets_old_range() {
    let mut h = Harness::default();
    let lines: Vec<_> = (0..5000).map(|index| format!("L{index}")).collect();
    for line in &lines {
        h.log.info(line);
    }
    h.frame(vec![]);
    request_focus(&h.ctx); // Same route as clicking the Console dock tab.
    h.select_all();
    assert_eq!(h.copy(), [lines.join("\n")]);
    let last = h.log.entries().last().unwrap().message.clone();
    h.frame(vec![Event::Paste("no edit".into())]);
    assert_eq!(h.log.entries().last().unwrap().message, last);
    h.log.info("after eviction");
    assert!(h.copy().is_empty());
    h.select_all();
    assert!(h.copy()[0].starts_with("L1\n"));
    let clear = h.at_text("Clear");
    h.click(clear);
    assert!(h.copy().is_empty());
    assert_eq!(h.log.entries().count(), 0);
}

#[test]
fn filtered_document_preserves_blank_and_multiline_entries() {
    let mut log = ConsoleLog::default();
    log.info("");
    log.error("one\ntwo");
    log.info("");
    let inks = Inks {
        warn: Color32::WHITE,
        error: Color32::RED,
    };
    let doc = Document::new(&log, Filter::default(), FontId::proportional(13.0), inks);
    assert_eq!(doc.job.text, "\none\ntwo\n");
    let filtered = Document::new(
        &log,
        Filter {
            warn: true,
            info: false,
            error: false,
        },
        FontId::proportional(13.0),
        inks,
    );
    assert!(filtered.job.text.is_empty());
}

#[test]
fn cut_delete_and_paste_never_change_log_and_append_keeps_selection() {
    let mut h = Harness::default();
    h.log.info("first");
    h.frame(vec![]);
    request_focus(&h.ctx);
    h.select_all();
    h.log.info("later");
    assert_eq!(h.copy(), ["first"]);
    let clipboard = copied(&h.frame(vec![
        Event::Cut,
        Event::Key {
            key: Key::Delete,
            physical_key: Some(Key::Delete),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        Event::Paste("replacement".into()),
    ]));
    assert_eq!(clipboard, ["first"]);
    assert_eq!(h.copy(), ["first"]);
    assert_eq!(
        h.log
            .entries()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>(),
        ["first", "later"]
    );
}

#[test]
fn narrow_console_keeps_icons_filters_and_clipboard_on_theme_switch() {
    let mut h = Harness {
        width: Some(240.0),
        ctx: crate::ui::editor_context(),
        ..Default::default()
    };
    h.log.info("Info entry");
    h.log.warn("Warn entry");
    h.log.error("Error entry");
    let icons = [
        h.icons.load_test_texture(&h.ctx, "clear"),
        h.icons.load_test_texture(&h.ctx, "copy"),
    ];
    h.ctx.set_theme(egui::Theme::Dark);
    let mut previous_inks = None;
    for (theme, expected) in [
        (egui::Theme::Dark, "Info entry\nWarn entry\nError entry"),
        (egui::Theme::Light, "Info entry\nError entry"),
    ] {
        h.ctx.set_theme(theme);
        for _ in 0..3 {
            h.frame(vec![]);
        }
        let output = h.frame(vec![]);
        let meshes = h.ctx.tessellate(output.shapes, output.pixels_per_point);
        let icon_bounds = icons.each_ref().map(|icon| {
            meshes
                .iter()
                .find_map(|p| match &p.primitive {
                    egui::epaint::Primitive::Mesh(m) if m.texture_id == icon.id() => {
                        Some(m.calc_bounds().intersect(p.clip_rect))
                    }
                    _ => None,
                })
                .unwrap()
        });
        assert!(
            icon_bounds
                .iter()
                .all(|r| r.is_positive() && r.right() <= 240.0)
        );
        for title in ["Info", "Warn", "Error"] {
            assert!(h.at_text(title).x < 240.0);
        }
        let warn = h.at_text("Warn");
        h.frame(vec![Event::PointerMoved(warn)]);
        assert_eq!(h.at_text("Warn"), warn);
        let inks = h
            .ctx
            .data(|d| d.get_temp::<Document>(text_id()).unwrap().inks);
        if let Some(dark_inks) = previous_inks {
            assert!(dark_inks != inks);
        }
        previous_inks = Some(inks);
        let copy = h.click(icon_bounds[1].center());
        assert_eq!(copied(&copy), [expected]);
        if theme == egui::Theme::Dark {
            h.click(warn);
        }
    }
}
