//! Project Settings → Splash: сплешскрины перед первой сценой игры.

use crate::project_splash::ProjectSplashDraft;
use crate::state::EditorState;
use engine_project::{
    MAX_SPLASH_SCALE, MAX_SPLASH_SECONDS, SplashEffect, SplashItem, SplashMedia, SplashSkip,
};

enum ItemCommand {
    Up(usize),
    Down(usize),
    Remove(usize),
}

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let root = project.root.clone();
    let mut draft = match state.project_splash.take() {
        Some(draft) if draft.root() == root => draft,
        _ => ProjectSplashDraft::open(&root, &project.settings),
    };
    let dirty = draft.is_dirty();
    let mut save = false;
    ui.horizontal(|ui| {
        save = ui.add_enabled(dirty, egui::Button::new("Save")).clicked();
        if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
            draft.revert();
        }
    });
    if let Some(error) = &draft.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.separator();

    let splash = draft.splash_mut();
    ui.checkbox(&mut splash.enabled, "Show splash screens");
    let mut dropped = None;
    let mut command = None;
    ui.add_enabled_ui(splash.enabled, |ui| {
        ui.horizontal(|ui| {
            ui.label("Skip");
            ui.radio_value(&mut splash.skip, SplashSkip::All, "All at once");
            ui.radio_value(&mut splash.skip, SplashSkip::One, "One item per press");
            ui.radio_value(&mut splash.skip, SplashSkip::None, "Cannot skip");
        });
        ui.checkbox(
            &mut splash.preload_scene,
            "Preload the start scene during splash screens",
        );
        ui.checkbox(
            &mut splash.show_in_start_scene,
            "Show in editor Play when the start scene is open",
        );
        ui.separator();

        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let count = splash.items.len();
                for (index, item) in splash.items.iter_mut().enumerate() {
                    ui.push_id(index, |ui| {
                        item_editor(ui, index, count, item, &mut command);
                    });
                }
                dropped = super::prefab_drop_zone(
                    ui,
                    "Drag a PNG image or an MP4, M4V or MOV video here from Project",
                );
            });
    });

    match command {
        Some(ItemCommand::Up(index)) if index > 0 => splash.items.swap(index, index - 1),
        Some(ItemCommand::Down(index)) if index + 1 < splash.items.len() => {
            splash.items.swap(index, index + 1);
        }
        Some(ItemCommand::Remove(index)) => {
            splash.items.remove(index);
        }
        _ => {}
    }
    if let Some(asset) = dropped
        && let Err(error) = draft.add_item(&asset)
    {
        state.log.error(error);
    }
    if save && let Some(project) = state.project.as_mut() {
        match draft.save(&project.settings) {
            Ok(settings) => project.settings = settings,
            Err(error) => state.log.error(error),
        }
    }
    state.project_splash = Some(draft);
}

fn item_editor(
    ui: &mut egui::Ui,
    index: usize,
    count: usize,
    item: &mut SplashItem,
    command: &mut Option<ItemCommand>,
) {
    let media = item.media();
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let kind = match media {
                Some(SplashMedia::Video) => "Video",
                _ => "Image",
            };
            ui.strong(format!("{}. {kind}", index + 1));
            ui.label(item.path.as_str());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Удалить").clicked() {
                    *command = Some(ItemCommand::Remove(index));
                }
                if ui
                    .add_enabled(index + 1 < count, egui::Button::new("Вниз"))
                    .clicked()
                {
                    *command = Some(ItemCommand::Down(index));
                }
                if ui
                    .add_enabled(index > 0, egui::Button::new("Вверх"))
                    .clicked()
                {
                    *command = Some(ItemCommand::Up(index));
                }
            });
        });
        egui::Grid::new("splash_item")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.label("Size");
                ui.add(
                    egui::DragValue::new(&mut item.scale)
                        .speed(0.01)
                        .range(0.01..=MAX_SPLASH_SCALE),
                );
                ui.end_row();

                ui.label("Position");
                ui.horizontal(|ui| {
                    for (axis, value) in ["X", "Y"].into_iter().zip(&mut item.position) {
                        ui.label(axis);
                        ui.add(egui::DragValue::new(value).speed(0.01).range(-1.0..=1.0));
                    }
                    if ui.button("Center").clicked() {
                        item.position = [0.0, 0.0];
                    }
                });
                ui.end_row();

                ui.label("Rotation");
                ui.add(
                    egui::DragValue::new(&mut item.rotation)
                        .speed(0.5)
                        .suffix("°"),
                );
                ui.end_row();

                ui.label("Background");
                ui.color_edit_button_rgb(&mut item.background);
                ui.end_row();

                effect_row(ui, "Appear", &mut item.appear, &mut item.appear_seconds);
                if media == Some(SplashMedia::Image) {
                    ui.label("Duration");
                    seconds(ui, &mut item.duration_seconds);
                    ui.end_row();
                }
                effect_row(ui, "Transition", &mut item.exit, &mut item.exit_seconds);
                if media == Some(SplashMedia::Video) {
                    ui.label("Sound");
                    ui.checkbox(&mut item.mute, "Mute");
                    ui.end_row();
                }
            });
    });
}

fn effect_row(ui: &mut egui::Ui, label: &str, effect: &mut SplashEffect, value: &mut f32) {
    ui.label(label);
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(label)
            .selected_text(effect_name(*effect))
            .show_ui(ui, |ui| {
                for option in [SplashEffect::None, SplashEffect::Fade, SplashEffect::Zoom] {
                    ui.selectable_value(effect, option, effect_name(option));
                }
            });
        seconds(ui, value);
    });
    ui.end_row();
}

fn seconds(ui: &mut egui::Ui, value: &mut f32) {
    ui.add(
        egui::DragValue::new(value)
            .speed(0.05)
            .range(0.0..=MAX_SPLASH_SECONDS)
            .suffix(" s"),
    );
}

fn effect_name(effect: SplashEffect) -> &'static str {
    match effect {
        SplashEffect::None => "None",
        SplashEffect::Fade => "Fade",
        SplashEffect::Zoom => "Zoom",
    }
}
