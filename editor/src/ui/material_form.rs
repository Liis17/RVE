//! Presentation of the shared render-material form, never the surrounding Inspector.
use egui::{
    Align, Button, Color32, Frame, Label, Layout, Margin, Response, RichText, Sense, Stroke,
    StrokeKind, TextureId, Ui, Vec2, pos2, vec2,
};

pub(super) fn show(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 3.0);
            ui.spacing_mut().interact_size = vec2(38.0, 22.0);
            ui.spacing_mut().button_padding = vec2(5.0, 2.0);
            let field_fill = ui.visuals().code_bg_color;
            let resting = &mut ui.visuals_mut().widgets.inactive;
            resting.weak_bg_fill = field_fill;
            resting.corner_radius = 4.into();
            content(ui);
        });
}

pub(super) fn header(ui: &mut Ui, path: &str, name: &str, icon: Option<TextureId>) {
    Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(8)
        .corner_radius(6)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(texture) = icon {
                    ui.image(egui::load::SizedTexture::new(texture, Vec2::splat(32.0)));
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new("Material").small().weak());
                    ui.add(Label::new(RichText::new(name).size(17.0).strong()).truncate())
                        .on_hover_text(name);
                    ui.add(Label::new(RichText::new(path).small().weak()).truncate())
                        .on_hover_text(path);
                });
            });
        });
}

pub(super) fn section(ui: &mut Ui, title: &str) {
    ui.add_space(5.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong());
        let width = ui.available_width();
        if width > 0.0 {
            let (line, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
            ui.painter().hline(
                line.x_range(),
                line.center().y,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
    });
}

pub(super) fn action(label: &str) -> Button<'_> {
    Button::new(label)
        .frame_when_inactive(false)
        .corner_radius(4)
}

pub(super) fn reset(ui: &mut Ui, hint: &str) -> Response {
    ui.add(action("↺").min_size(vec2(24.0, 22.0)))
        .on_hover_text(hint)
}

/// Controls are always anchored to the same right edge. Stack the caption above
/// controls that need more room than the second column has (e.g. four channels).
pub(super) fn row<R>(
    ui: &mut Ui,
    label: &str,
    field_min: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let width = ui.available_width();
    let label_width = (width * 0.37).clamp(66.0, 190.0);
    let gap = ui.spacing().item_spacing.x;
    let caption = |ui: &mut Ui| {
        ui.add(Label::new(RichText::new(label).color(ui.visuals().text_color())).truncate())
            .on_hover_text(label);
    };
    let fields = |ui: &mut Ui| {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), ui.spacing().interact_size.y),
            Layout::right_to_left(Align::Center),
            |ui| {
                // An outside floating ScrollArea (unlike the editor's solid one) overlays its content.
                let scroll = ui.spacing().scroll;
                if scroll.floating {
                    ui.add_space(scroll.bar_width + scroll.bar_outer_margin);
                }
                add(ui)
            },
        )
        .inner
    };

    if width - label_width - gap < field_min {
        caption(ui);
        fields(ui)
    } else {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(label_width, ui.spacing().interact_size.y),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(label_width);
                    caption(ui);
                },
            );
            fields(ui)
        })
        .inner
    }
}

/// One focusable click-and-drag target; thumbnail, name and chevron are paint only.
pub(super) fn texture_button(ui: &mut Ui, name: &str, thumbnail: Option<TextureId>) -> Response {
    let size = vec2(ui.available_width().clamp(1.0, 220.0), 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let style = ui.style().interact(&response);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    painter.rect(
        rect,
        4.0,
        style.weak_bg_fill,
        style.bg_stroke,
        StrokeKind::Inside,
    );
    if response.has_focus() {
        painter.rect_stroke(rect, 4.0, ui.visuals().selection.stroke, StrokeKind::Inside);
    }
    let thumb =
        egui::Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), Vec2::splat(24.0));
    if let Some(id) = thumbnail {
        painter.image(
            id,
            thumb,
            egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        // A quiet empty swatch, not a second interactive widget.
        painter.rect(
            thumb,
            3.0,
            ui.visuals().extreme_bg_color,
            ui.visuals().widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
    }
    let left = thumb.right() + 6.0;
    let tip = rect.right_center() - vec2(9.0, 0.0);
    if tip.x > left + 10.0 {
        let galley = egui::WidgetText::from(name).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            tip.x - left - 6.0,
            egui::TextStyle::Button,
        );
        let y = rect.center().y - galley.size().y * 0.5;
        painter.galley(pos2(left, y), galley, style.text_color());
        painter.line_segment(
            [tip - vec2(3.0, 1.5), tip + vec2(0.0, 1.5)],
            Stroke::new(1.0, style.text_color()),
        );
        painter.line_segment(
            [tip + vec2(0.0, 1.5), tip + vec2(3.0, -1.5)],
            Stroke::new(1.0, style.text_color()),
        );
    }
    response
}

/// Wrap vectors into balanced lines before reducing a component below its editable width.
pub(super) fn vector(ui: &mut Ui, values: &mut [f32]) {
    let gap = ui.spacing().item_spacing.x;
    let width = ui.available_width();
    let capacity = (((width + gap) / (40.0 + gap)) as usize).max(1);
    let columns = values.len().div_ceil(values.len().div_ceil(capacity));
    let cell_width = ((width - (columns - 1) as f32 * gap) / columns as f32).clamp(1.0, 56.0);
    ui.vertical(|ui| {
        ui.set_width(width.min(columns as f32 * (cell_width + gap) - gap));
        for line in values.chunks_mut(columns) {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), ui.spacing().interact_size.y),
                Layout::right_to_left(Align::Center),
                |ui| {
                    for value in line.iter_mut().rev() {
                        // A long scientific value must not grow the form outside the dock.
                        let rect = ui
                            .allocate_space(vec2(cell_width, ui.spacing().interact_size.y))
                            .1;
                        let mut cell = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(Layout::right_to_left(Align::Center)),
                        );
                        cell.shrink_clip_rect(rect);
                        cell.spacing_mut().interact_size.x = cell_width;
                        let response = cell.add(egui::DragValue::new(value).speed(0.01));
                        response.on_hover_ui(|ui| {
                            ui.label(value.to_string());
                        });
                    }
                },
            );
        }
    });
}
