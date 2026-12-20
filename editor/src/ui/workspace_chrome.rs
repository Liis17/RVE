//! Visual roles shared by the asset browser, scene tree and dock headers.
//! All paint is scoped to editor widgets; never install these on the global egui context.
use super::appearance;
use egui::{Color32, Margin, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};

#[derive(Clone, Copy)]
pub(super) struct Surfaces {
    pub shelf: Color32,
    pub card: Color32,
    pub hover: Color32,
    pub hairline: Color32,
}

impl Surfaces {
    pub fn new(ui: &Ui) -> Self {
        let v = ui.visuals();
        let paper = v.panel_fill;
        Self {
            shelf: paper.lerp_to_gamma(v.extreme_bg_color, 0.42),
            card: paper.lerp_to_gamma(v.strong_text_color(), 0.045),
            hover: paper.lerp_to_gamma(v.strong_text_color(), 0.12),
            hairline: paper.lerp_to_gamma(v.text_color(), 0.20),
        }
    }
}

/// Use a real TextEdit, not a painted hit area: focus, IME, selection and Escape remain native.
pub(super) fn search(ui: &mut Ui, query: &mut String, width: f32) -> Response {
    let colors = Surfaces::new(ui);
    let icon = width.min(ui.available_width()) >= 76.0;
    let response = ui.add(
        egui::TextEdit::singleline(query)
            .hint_text(RichText::new("Search").color(ui.visuals().text_color()))
            .background_color(colors.shelf)
            .margin(Margin {
                left: if icon { 24 } else { 4 },
                right: 4,
                top: 4,
                bottom: 4,
            })
            .desired_width(width),
    );
    if icon {
        let p = ui.painter().with_clip_rect(response.rect);
        let c = egui::pos2(response.rect.left() + 11.0, response.rect.center().y - 1.0);
        let stroke = Stroke::new(1.35, ui.visuals().text_color());
        p.circle_stroke(c, 3.3, stroke);
        p.line_segment([c + vec2(2.4, 2.4), c + vec2(5.1, 5.1)], stroke);
    }
    response
}

/// A small section title and hairline like the Material Inspector; skip the line when it won't fit.
pub(super) fn section(ui: &mut Ui, title: &str) {
    let color = Surfaces::new(ui).hairline;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        ui.label(RichText::new(title).small().strong());
        let w = ui.available_width();
        if w > 8.0 {
            let (line, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
            ui.painter()
                .hline(line.x_range(), line.center().y, Stroke::new(1.0, color));
        }
    });
}

/// The paint belongs to the label's existing hit target, not the full row. Empty
/// space after an object still starts a marquee instead of an object drag.
pub(super) fn tree_row(
    ui: &mut Ui,
    texture: Option<egui::TextureId>,
    text: RichText,
    selected: bool,
) -> Response {
    let image =
        texture.map(|id| egui::Image::new(egui::load::SizedTexture::new(id, Vec2::splat(16.0))));
    let button = egui::Button::opt_image_and_text(image, Some(text.into()))
        .min_size(vec2(0.0, 22.0))
        .corner_radius(4)
        .selected(selected)
        .frame_when_inactive(selected)
        .sense(Sense::click_and_drag());
    let response = ui.add(if selected {
        button.fill(appearance::item_fill(ui.ctx()))
    } else {
        button
    });
    if response.has_focus() {
        let ink = if selected {
            selected_ink(ui)
        } else {
            ui.visuals().selection.stroke.color
        };
        ui.painter()
            .rect_stroke(response.rect, 4, Stroke::new(1.0, ink), StrokeKind::Inside);
    }
    response
}

pub(super) fn selected_ink(ui: &Ui) -> Color32 {
    // The default RVE copper is a dark surface, including in light mode.
    appearance::item_ink(ui.ctx()).unwrap_or(Color32::WHITE)
}

pub(super) fn tree_spacing(ui: &mut Ui) {
    let colors = Surfaces::new(ui);
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.spacing_mut().button_padding = vec2(5.0, 2.0);
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.hovered.weak_bg_fill = colors.hover;
    // egui includes the native stroke width in button layout. Keep that width (and
    // therefore the label position), hiding only its paint on quiet tree buttons.
    for state in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        state.bg_stroke.color = Color32::TRANSPARENT;
    }
}

/// Restyle the native tab states without changing the tab widgets or their IDs.
/// Do not paint the dock root: transparent backdrop gutters belong to the compositor.
pub(crate) fn dock(ui: &Ui, style: &mut egui_dock::Style) {
    let c = Surfaces::new(ui);
    let v = ui.visuals();
    let pick = appearance::item_fill(ui.ctx());
    let text = v.text_color();
    let strong = v.strong_text_color();
    let active = v.panel_fill.lerp_to_gamma(strong, 0.105);
    let focused = active.lerp_to_gamma(pick, 0.25);
    style.tab_bar.bg_fill = c.shelf;
    style.tab_bar.hline_color = c.hairline;
    style.tab_bar.height = 28.0;
    style.tab.spacing = 2.0;
    style.separator.color_idle = c.hairline;
    for (slot, fill, ink, outline) in [
        (&mut style.tab.inactive, c.shelf, text, c.shelf),
        (&mut style.tab.hovered, c.hover, strong, c.hover),
        (&mut style.tab.active, active, strong, c.hairline),
        (&mut style.tab.focused, focused, strong, c.hairline),
        (
            &mut style.tab.inactive_with_kb_focus,
            c.shelf,
            strong,
            v.selection.stroke.color,
        ),
        (
            &mut style.tab.active_with_kb_focus,
            active,
            strong,
            v.selection.stroke.color,
        ),
        (
            &mut style.tab.focused_with_kb_focus,
            focused,
            strong,
            v.selection.stroke.color,
        ),
    ] {
        slot.bg_fill = fill;
        slot.text_color = ink;
        slot.outline_color = outline;
        slot.corner_radius = egui::CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        };
    }
}
