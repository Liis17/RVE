//! Панель Console: прокручиваемый журнал с одним доступным только для чтения выделением.

use crate::console::{ConsoleLog, LogEntry, LogLevel};
use crate::state::EditorState;
use egui::text::{LayoutJob, TextFormat};
use egui::text_selection::TextCursorState;
use egui::{Color32, FontId, Galley, Id, Pos2, Rect, RichText, Sense, Ui};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
struct Filter {
    info: bool,
    warn: bool,
    error: bool,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            info: true,
            warn: true,
            error: true,
        }
    }
}

impl Filter {
    fn accepts(self, level: LogLevel) -> bool {
        match level {
            LogLevel::Info => self.info,
            LogLevel::Warn => self.warn,
            LogLevel::Error => self.error,
        }
    }
}

fn level_color(level: LogLevel) -> Option<Color32> {
    match level {
        LogLevel::Info => None,
        LogLevel::Warn => Some(Color32::from_rgb(230, 190, 80)),
        LogLevel::Error => Some(Color32::from_rgb(235, 100, 90)),
    }
}

pub fn entry_text(entry: &LogEntry) -> RichText {
    let text = RichText::new(&entry.message);
    match level_color(entry.level) {
        Some(color) => text.color(color),
        None => text,
    }
}

fn text_id() -> Id {
    Id::new("rve_console_text")
}

pub(crate) fn request_focus(ctx: &egui::Context) {
    // Заголовок дока находится вне прямоугольника текста. Передаём фокус после
    // регистрации виджета, иначе egui тут же снимет его как по щелчку снаружи.
    ctx.data_mut(|d| d.insert_temp(text_id().with("focus"), true));
    ctx.request_repaint();
}

/// Данные для раскладки меняются только вместе с журналом, фильтром или шрифтом.
/// Сам galley кеширует egui, очищая кеш при изменении атласа/масштаба.
#[derive(Clone)]
struct Document {
    revision: u64,
    start: u64,
    filter: Filter,
    font: FontId,
    job: Arc<LayoutJob>,
}

impl Document {
    fn new(log: &ConsoleLog, filter: Filter, font: FontId) -> Self {
        let mut job = LayoutJob {
            keep_trailing_whitespace: true,
            ..Default::default()
        };
        for (i, entry) in log
            .entries()
            .filter(|e| filter.accepts(e.level))
            .enumerate()
        {
            let format = TextFormat::simple(
                font.clone(),
                level_color(entry.level).unwrap_or(Color32::PLACEHOLDER),
            );
            if i != 0 {
                job.append("\n", 0.0, format.clone());
            }
            job.append(&entry.message, 0.0, format);
        }
        let (revision, start) = log.snapshot_key();
        Self {
            revision,
            start,
            filter,
            font,
            job: Arc::new(job),
        }
    }
}

/// Рисует фон только для видимых строк: Ctrl+A не клонирует геометрию всего журнала.
fn paint_selection(ui: &Ui, galley: &Galley, origin: Pos2, selection: egui::text::CCursorRange) {
    let [start, end] = selection
        .sorted_cursors()
        .map(|c| galley.layout_from_cursor(c));
    let clip = ui.clip_rect().translate(-origin.to_vec2());
    let first = galley
        .rows
        .partition_point(|row| row.max_y() < clip.top())
        .max(start.row);
    let past = galley
        .rows
        .partition_point(|row| row.min_y() <= clip.bottom())
        .min(end.row + 1);
    for (index, row) in galley.rows.iter().enumerate().take(past).skip(first) {
        let left = if index == start.row {
            row.x_offset(start.column)
        } else {
            0.0
        };
        let right = if index == end.row {
            row.x_offset(end.column)
        } else {
            row.size.x + row.height() * 0.5 // выделенный перевод строки тоже виден
        };
        let min = origin + row.pos.to_vec2() + egui::vec2(left, 0.0);
        ui.painter().rect_filled(
            Rect::from_min_size(min, egui::vec2(right - left, row.height())),
            0.0,
            ui.visuals().selection.bg_fill,
        );
    }
}

pub fn show(ui: &mut Ui, state: &mut EditorState) {
    show_log(ui, &mut state.log, &state.icons);
}

fn show_log(ui: &mut Ui, log: &mut ConsoleLog, icons: &crate::icons::IconCache) {
    let id = text_id();
    let mut filter = ui.data(|d| d.get_temp::<Filter>(id)).unwrap_or_default();
    let mut copy_logs = false;
    // Оставляем фильтры доступными в узком доке: используем те же кнопки,
    // но не прибавляем ширину двух подписей на таких панелях.
    let narrow = ui.available_width() < 300.0;
    let action = |ui: &mut Ui, name: &str, label: &str| {
        if narrow {
            icons.compact(ui, name, label, label, true, None)
        } else {
            ui.add(icons.button(ui, name, label))
        }
    };
    let mut header = ui.available_rect_before_wrap();
    header.max.y = ui
        .horizontal(|ui| {
            if action(ui, "clear", "Clear").clicked() {
                log.clear();
            }
            copy_logs = action(ui, "copy", "Copy Logs").clicked();
            ui.separator();
            ui.toggle_value(&mut filter.info, "Info");
            ui.toggle_value(&mut filter.warn, "Warn");
            ui.toggle_value(&mut filter.error, "Error");
        })
        .response
        .rect
        .bottom();
    if ui.rect_contains_pointer(header) && ui.input(|i| i.pointer.primary_clicked()) {
        request_focus(ui.ctx());
    }
    ui.separator();

    let (revision, start) = log.snapshot_key();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let cached = ui.data(|d| d.get_temp::<Document>(id));
    let mut cursor = ui
        .data(|d| d.get_temp::<TextCursorState>(id))
        .unwrap_or_default();
    if !cached
        .as_ref()
        .is_some_and(|doc| doc.start == start && doc.filter == filter)
    {
        cursor = TextCursorState::default();
    }
    let doc = cached
        .filter(|doc| doc.revision == revision && doc.filter == filter && doc.font == font)
        .unwrap_or_else(|| Document::new(log, filter, font));
    if copy_logs && !doc.job.text.is_empty() {
        ui.ctx().copy_text(doc.job.text.clone());
    }

    egui::ScrollArea::both()
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show_viewport(ui, |ui, viewport| {
            let galley = ui.fonts_mut(|f| f.layout_job((*doc.job).clone()));
            let (_, rect) = ui.allocate_space(viewport.size().max(galley.size()));
            let response = ui
                .interact(rect, id, Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Text);
            if ui.is_enabled() && ui.data_mut(|d| d.remove_temp::<bool>(id.with("focus"))).unwrap_or(false) {
                response.request_focus();
            }
            if let Some(pos) = response.interact_pointer_pos()
                && cursor.pointer_interaction(
                    ui,
                    &response,
                    galley.cursor_from_pos(pos - rect.min),
                    &galley,
                    response.dragged_by(egui::PointerButton::Primary),
                )
            {
                response.request_focus();
                if response.dragged_by(egui::PointerButton::Primary) {
                    ui.scroll_to_rect(Rect::from_center_size(pos, egui::Vec2::splat(2.0)), None);
                }
            }
            if response.has_focus() && ui.is_enabled() {
                let os = ui.os();
                let mut range = cursor.range(&galley).unwrap_or_default();
                let mut copied = None;
                ui.input(|i| {
                    for event in &i.events {
                        range.on_event(os, event, &galley, id);
                        let copy = matches!(event, egui::Event::Copy | egui::Event::Cut)
                            || matches!(event, egui::Event::Key { key: egui::Key::C, pressed: true, modifiers, .. } if modifiers.matches_logically(egui::Modifiers::COMMAND));
                        if copy && !range.is_empty()
                        {
                            copied = Some(range);
                        }
                    }
                });
                if let Some(copied) = copied {
                    ui.ctx().copy_text(copied.slice_str(galley.text()).to_owned());
                }
                cursor.set_char_range(Some(range));
                if !range.is_empty() {
                    paint_selection(ui, &galley, rect.min, range);
                }
            }
            ui.painter()
                .galley(rect.min, galley, ui.visuals().text_color());
        });
    ui.data_mut(|d| {
        d.insert_temp(id, cursor);
        d.insert_temp(id, doc);
        d.insert_temp(id, filter);
    });
}

#[cfg(test)]
mod tests;
