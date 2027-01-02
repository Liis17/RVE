//! Shared commands for native AppKit menus and editor-rendered Windows menus.
#[cfg(all(target_os = "macos", not(test)))]
mod mac;

pub(crate) enum Entry<T> {
    Item(&'static str, T),
    Disabled(&'static str, &'static str),
    Group(&'static str, Vec<Self>),
    Separator,
}

pub(crate) fn show<T>(
    response: &egui::Response,
    entries: impl FnOnce() -> Vec<Entry<T>>,
) -> Option<T> {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        if response.enabled() && response.secondary_clicked() {
            return mac::show(entries());
        }
        None
    }
    #[cfg(any(not(target_os = "macos"), test))]
    {
        let popup = egui::Popup::context_menu(response);
        if !popup.is_open() && !response.secondary_clicked() {
            return None;
        }
        let mut style = (*response.ctx.global_style()).clone();
        windows::style(&mut style);
        popup
            .frame(egui::Frame::menu(&style))
            .style(windows::style)
            .show(|ui| windows::rows(ui, entries()))
            .and_then(|r| r.inner)
    }
}

#[cfg(any(not(target_os = "macos"), test))]
mod windows {
    use super::Entry;
    use egui::containers::menu::{MenuConfig, SubMenu};
    use egui::{Button, Color32, RichText, Stroke, vec2};

    pub(super) fn style(style: &mut egui::Style) {
        egui::containers::menu::menu_style(style);
        style.spacing.button_padding = vec2(11.0, 5.0);
        style.spacing.item_spacing = vec2(11.0, 1.0);
        style.spacing.menu_margin = egui::Margin::same(5);
        let v = &mut style.visuals;
        v.menu_corner_radius = 9.into();
        v.window_fill = if v.dark_mode {
            Color32::from_rgba_unmultiplied(41, 41, 43, 249)
        } else {
            Color32::from_rgba_unmultiplied(249, 249, 249, 249)
        };
        v.window_stroke = Stroke::new(
            1.0,
            if v.dark_mode {
                Color32::from_white_alpha(32)
            } else {
                Color32::from_black_alpha(35)
            },
        );
        v.popup_shadow = egui::epaint::Shadow {
            offset: [0, 5],
            blur: 18,
            spread: 1,
            color: Color32::from_black_alpha(78),
        };
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = 5.into();
            w.expansion = 0.0;
            w.bg_stroke = Stroke::NONE;
            w.weak_bg_fill = if v.dark_mode {
                Color32::from_white_alpha(22)
            } else {
                Color32::from_black_alpha(15)
            };
        }
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.noninteractive.bg_stroke = v.window_stroke;
    }

    fn glyph(label: &str) -> char {
        match label {
            "Rename" => '\u{e8ac}',
            "Delete" => '\u{e74d}',
            "Duplicate" | "Copy" => '\u{e8c8}',
            "Paste" => '\u{e77f}',
            "Reset" => '\u{e72c}',
            "Camera" => '\u{e722}',
            "Lights" | "Point Light" => '\u{ea80}',
            "Directional Light" => '\u{e706}',
            "Spot Light" => '\u{e754}',
            "Projector" => '\u{e95d}',
            "Volumetric Fog" => '\u{e753}',
            "Environment" => '\u{e774}',
            "3D" | "Cube" | "Create Prefab" => '\u{f158}',
            "Unpack" => '\u{e8b7}',
            "Open Prefab" | "Show in Explorer" => '\u{e838}',
            "Terrain" | "Scene" => '\u{e8b9}',
            "Import…" => '\u{e8b5}',
            "Folder" => '\u{e8f4}',
            "Pin" => '\u{e718}',
            "Unpin" => '\u{e77a}',
            "Close" => '\u{e711}',
            "Eject" => '\u{e8a7}',
            "Camera Settings" => '\u{e713}',
            "Post Processing" => '\u{e9e9}',
            "Material" | "Physics Material" => '\u{e790}',
            "Acoustic Material" => '\u{e767}',
            "Shader" => '\u{e943}',
            "Pad Preset" => '\u{e7fc}',
            "UI Canvas" => '\u{e8a5}',
            "Tree" => '\u{e8be}',
            "Sphere" => '\u{ea3a}',
            "Pyramid" => '\u{e7ba}',
            "Capsule" => '\u{ecca}',
            _ => '\u{e710}',
        }
    }

    pub(super) fn rows<T>(ui: &mut egui::Ui, entries: Vec<Entry<T>>) -> Option<T> {
        ui.set_min_width(234.0);
        let icons = egui::FontFamily::Name("Menu icons".into());
        let has_icons = ui.fonts(|f| f.definitions().families.contains_key(&icons));
        for entry in entries {
            let label = match &entry {
                Entry::Separator => {
                    ui.add(egui::Separator::default().spacing(9.0));
                    continue;
                }
                Entry::Item(label, _) | Entry::Disabled(label, _) | Entry::Group(label, _) => {
                    *label
                }
            };
            let text = RichText::new(label).size(14.0);
            let mut button = if has_icons {
                Button::new((
                    RichText::new(glyph(label)).family(icons.clone()).size(16.0),
                    text,
                ))
            } else {
                Button::new(text)
            }
            .min_size(vec2(234.0, 32.0));
            let hint = match label {
                "Duplicate" => "Ctrl+D",
                "Delete" => "Del",
                "Rename" => "F2",
                _ if matches!(entry, Entry::Group(..)) => "›",
                _ => "",
            };
            if !hint.is_empty() {
                button = button.right_text(
                    RichText::new(hint)
                        .size(if hint == "›" { 19.0 } else { 12.0 })
                        .weak(),
                );
            }
            let response = ui.add_enabled(!matches!(entry, Entry::Disabled(..)), button);
            match entry {
                Entry::Disabled(_, reason) => {
                    response.on_disabled_hover_text(reason);
                }
                Entry::Item(_, value) if response.clicked() => {
                    ui.close();
                    return Some(value);
                }
                Entry::Group(_, children) => {
                    if let Some(value) = SubMenu::new()
                        .config(MenuConfig::new().style(style))
                        .show(ui, &response, |ui| rows(ui, children))
                        .and_then(|r| r.inner)
                    {
                        return Some(value);
                    }
                }
                _ => {}
            }
        }
        None
    }
}
