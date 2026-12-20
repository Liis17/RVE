//! Editor-only accents. Keep each theme's original selection for reset and the game overlay.
use egui::style::Selection;
use egui::{Color32, Context, Theme};

#[derive(Clone, Copy)]
struct Accent {
    color: Color32,
    dark: Selection,
    light: Selection,
}

impl Accent {
    fn base(self, theme: Theme) -> Selection {
        match theme {
            Theme::Dark => self.dark,
            Theme::Light => self.light,
        }
    }
}

fn key() -> egui::Id {
    egui::Id::new("rve-editor-custom-accent")
}

fn current(ctx: &Context) -> Option<Accent> {
    ctx.data(|data| data.get_temp(key()))
}

pub(super) fn rgb([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub(crate) fn set_accent(ctx: &Context, color: Option<[u8; 3]>) {
    let previous = current(ctx);
    let color = color.map(rgb);
    if previous.map(|a| a.color) == color {
        return;
    }
    let mut accent = previous.unwrap_or_else(|| Accent {
        color: Color32::TRANSPARENT,
        dark: ctx.style_of(Theme::Dark).visuals.selection,
        light: ctx.style_of(Theme::Light).visuals.selection,
    });
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            let mut selection = accent.base(theme);
            if let Some(pick) = color {
                // egui reuses this stroke for selected text *and* the focus ring on text edits.
                // Tint the surface and ink separately: even a black/white custom accent is legible.
                let ink = if style.visuals.dark_mode {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                };
                selection.bg_fill = style.visuals.panel_fill.lerp_to_gamma(pick, 0.33);
                selection.stroke.color = pick.lerp_to_gamma(ink, 0.72);
            }
            style.visuals.selection = selection;
        });
    }
    ctx.data_mut(|data| {
        if let Some(color) = color {
            accent.color = color;
            data.insert_temp(key(), accent);
        } else {
            data.remove::<Accent>(key());
        }
    });
}

pub(super) fn item_fill(ctx: &Context) -> Color32 {
    current(ctx).map_or(super::ITEM_SELECTION, |a| a.color)
}

// Our tiles paint the chosen opaque color itself, unlike the tinted egui surfaces.
pub(super) fn item_ink(ctx: &Context) -> Option<Color32> {
    current(ctx).map(|a| {
        let c = egui::Rgba::from(a.color);
        if 0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() > 0.179 {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    })
}

/// Only the in-process game's ConsoleOverlay: independent of editor appearance.
pub(crate) fn with_game_selection<R>(ctx: &Context, draw: impl FnOnce() -> R) -> R {
    let Some(accent) = current(ctx) else {
        return draw();
    };
    let editor = ctx.global_style();
    let base = accent.base(ctx.theme());
    ctx.global_style_mut(|style| style.visuals.selection = base);
    let result = draw();
    ctx.set_global_style(editor);
    result
}
