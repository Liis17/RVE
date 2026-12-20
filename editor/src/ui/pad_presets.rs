//! Окно «Pad Presets»: правка пресета геймпада — устройство, кривые каналов, световые индикаторы
//! игрока, эффекты курков — и тест на подключённом паде.

use crate::pad_preset_edit::{self, DeviceChoice, PadPresetDocument};
use crate::state::EditorState;
use egui::{Color32, Pos2, Sense, Stroke, pos2, vec2};
use engine_input::{
    BUILT_IN_DEVICES, CurveKey, Interpolation, MAX_PRESET_SECONDS, MAX_TRIGGER_STRENGTH, PadPreset,
    PlayerLightsKey, PresetChannel, PresetTrack, PresetTrigger, TriggerEffectKey, TriggerMode,
    sample_curve,
};
use rve_sdk::abi::{
    RVE_PAD_CAP_ADAPTIVE_TRIGGERS, RVE_PAD_CAP_NAMES, RVE_PAD_CAP_PLAYER_LIGHTS, RVE_TRIGGER_ZONES,
};
use std::sync::Arc;

const CURVE_HEIGHT: f32 = 90.0;
/// Радиус захвата ключа кривой курсором, в точках.
const KEY_PICK_RADIUS: f32 = 7.0;

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(mut document) = state.pad_preset.take() else {
        ui.label("Double-click a .rvepadpreset asset or create a Pad Preset in Project.");
        return;
    };
    let mut save = false;
    let mut reload = false;
    ui.horizontal(|ui| {
        ui.strong(&document.path);
        save = ui
            .add_enabled(document.is_dirty(), egui::Button::new("Save"))
            .clicked();
        reload = ui
            .button("Reload")
            .on_hover_text("Перечитать файл; несохранённые правки будут потеряны")
            .clicked();
        if document.is_dirty() {
            ui.label("несохранённые правки");
        }
    });
    let validation = document.preset.validate();
    if let Err(error) = &validation {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt("pad_preset_scroll")
        .show(ui, |ui| {
            general(ui, &mut document.preset);
            let caps = document.preset.capabilities();
            ui.add_space(6.0);
            curves(ui, &mut document.preset, caps);
            if caps & RVE_PAD_CAP_PLAYER_LIGHTS != 0 {
                ui.add_space(6.0);
                player_lights(ui, &mut document.preset);
            }
            if caps & RVE_PAD_CAP_ADAPTIVE_TRIGGERS != 0 {
                ui.add_space(6.0);
                trigger_effects(ui, &mut document.preset);
            }
            // Пока кнопка мыши зажата, строки не переставляются: иначе перетаскивание времени
            // ключа за соседний перешло бы на другую строку.
            if !ui.input(|input| input.pointer.any_down()) {
                pad_preset_edit::sort_keys(&mut document.preset);
            }
            ui.add_space(6.0);
            test(ui, state, &document.preset, validation.is_ok());
        });
    if let Some(project) = state.project.as_ref() {
        if save {
            match document.save(&project.assets_dir) {
                Ok(()) => state.log.info(format!("Сохранён {}", document.path)),
                Err(error) => state.log.error(error),
            }
        }
        if reload {
            match PadPresetDocument::open(&project.assets_dir, &document.path) {
                Ok(reopened) => document = reopened,
                Err(error) => state.log.error(error),
            }
        }
    }
    state.pad_preset = Some(document);
}

fn general(ui: &mut egui::Ui, preset: &mut PadPreset) {
    egui::Grid::new("pad_preset_general")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut preset.name);
            ui.end_row();

            ui.label("Device");
            let current = DeviceChoice::of(preset);
            let mut choice = current;
            egui::ComboBox::from_id_salt("pad_preset_device")
                .selected_text(device_label(current))
                .show_ui(ui, |ui| {
                    for kind in BUILT_IN_DEVICES {
                        let option = DeviceChoice::BuiltIn(kind);
                        ui.selectable_value(&mut choice, option, device_label(option));
                    }
                    ui.selectable_value(&mut choice, DeviceChoice::Custom, "Custom device…");
                });
            pad_preset_edit::set_device(preset, choice);
            ui.end_row();

            ui.label("Length");
            let mut length = preset.length;
            ui.add(
                egui::DragValue::new(&mut length)
                    .speed(0.01)
                    .range(0.05..=MAX_PRESET_SECONDS)
                    .suffix(" s"),
            );
            if length != preset.length {
                pad_preset_edit::set_length(preset, length);
            }
            ui.end_row();
        });
    custom_device(ui, preset);
}

fn device_label(choice: DeviceChoice) -> &'static str {
    match choice {
        DeviceChoice::BuiltIn(kind) => kind.name(),
        DeviceChoice::Custom => "Custom device",
    }
}

/// Поля своего устройства; встроенному устройству они не нужны.
fn custom_device(ui: &mut egui::Ui, preset: &mut PadPreset) {
    let PadPreset { device, custom, .. } = preset;
    let Some(custom) = custom.as_mut() else {
        return;
    };
    egui::CollapsingHeader::new("Custom device")
        .default_open(true)
        .show(ui, |ui| {
            egui::Grid::new("pad_preset_custom")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Name");
                    if ui.text_edit_singleline(&mut custom.name).changed() {
                        device.clone_from(&custom.name);
                    }
                    ui.end_row();
                    ui.label("Icon");
                    ui.add(egui::TextEdit::singleline(&mut custom.icon).hint_text("icons/pad.png"));
                    ui.end_row();
                    ui.label("Capabilities");
                    ui.horizontal_wrapped(|ui| {
                        for (name, _) in RVE_PAD_CAP_NAMES {
                            let mut on = custom.capabilities.iter().any(|cap| cap == name);
                            if ui.checkbox(&mut on, name.to_owned()).changed() {
                                if on {
                                    custom.capabilities.push((*name).to_owned());
                                } else {
                                    custom.capabilities.retain(|cap| cap != name);
                                }
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("SDL mapping");
                    ui.add(
                        egui::TextEdit::multiline(&mut custom.mapping)
                            .desired_rows(2)
                            .hint_text("GUID,Name,a:b0,b:b1,…"),
                    );
                    ui.end_row();
                });
        });
}

fn curves(ui: &mut egui::Ui, preset: &mut PadPreset, caps: u32) {
    ui.heading("Curves");
    let length = preset.length;
    for channel in PresetChannel::ALL {
        if channel.capability() & caps == 0 {
            continue;
        }
        let index = preset
            .tracks
            .iter()
            .position(|track| track.channel == channel);
        let mut enabled = index.is_some();
        ui.horizontal(|ui| {
            ui.checkbox(&mut enabled, channel_label(channel));
        });
        match (enabled, index) {
            (true, None) => preset.tracks.push(PresetTrack {
                channel,
                keys: vec![CurveKey {
                    time: 0.0,
                    value: 0.0,
                    curve: Interpolation::Linear,
                }],
            }),
            (false, Some(index)) => {
                preset.tracks.remove(index);
            }
            (true, Some(index)) => {
                let id = ui.make_persistent_id(("pad_preset_curve", channel_label(channel)));
                curve_editor(
                    ui,
                    id,
                    &mut preset.tracks[index].keys,
                    length,
                    channel_color(channel),
                );
            }
            (false, None) => {}
        }
    }
}

fn channel_label(channel: PresetChannel) -> &'static str {
    match channel {
        PresetChannel::StrongMotor => "Strong motor",
        PresetChannel::WeakMotor => "Weak motor",
        PresetChannel::LeftTriggerMotor => "Left trigger motor",
        PresetChannel::RightTriggerMotor => "Right trigger motor",
        PresetChannel::LightRed => "Light red",
        PresetChannel::LightGreen => "Light green",
        PresetChannel::LightBlue => "Light blue",
    }
}

fn channel_color(channel: PresetChannel) -> Color32 {
    match channel {
        PresetChannel::LightRed => Color32::from_rgb(230, 80, 80),
        PresetChannel::LightGreen => Color32::from_rgb(80, 200, 100),
        PresetChannel::LightBlue => Color32::from_rgb(90, 140, 240),
        _ => Color32::from_rgb(230, 180, 70),
    }
}

/// Кривая канала: клик по пустому месту добавляет ключ, перетаскивание двигает, правый клик
/// удаляет (последний ключ остаётся). Под кривой — поля выбранного ключа.
fn curve_editor(
    ui: &mut egui::Ui,
    id: egui::Id,
    keys: &mut Vec<CurveKey>,
    length: f32,
    color: Color32,
) {
    let width = ui.available_width().max(160.0);
    let (response, painter) =
        ui.allocate_painter(vec2(width, CURVE_HEIGHT), Sense::click_and_drag());
    let rect = response.rect.shrink(4.0);
    let to_screen = |time: f32, value: f32| {
        pos2(
            rect.left() + time / length * rect.width(),
            rect.bottom() - value * rect.height(),
        )
    };
    let from_screen = |point: Pos2| {
        (
            ((point.x - rect.left()) / rect.width() * length).clamp(0.0, length),
            ((rect.bottom() - point.y) / rect.height()).clamp(0.0, 1.0),
        )
    };
    let visuals = ui.visuals();
    painter.rect_filled(response.rect, 2.0, visuals.extreme_bg_color);
    let grid = Stroke::new(1.0, visuals.faint_bg_color);
    for step in 1..4 {
        let fraction = step as f32 / 4.0;
        let y = rect.bottom() - fraction * rect.height();
        painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], grid);
        let x = rect.left() + fraction * rect.width();
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], grid);
    }
    let samples = (rect.width() / 3.0).max(16.0) as usize;
    let points = (0..=samples)
        .map(|step| {
            let time = length * step as f32 / samples as f32;
            to_screen(time, sample_curve(keys, time))
        })
        .collect();
    painter.line(points, Stroke::new(2.0, color));

    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let nearest = pointer.and_then(|pointer| {
        keys.iter()
            .enumerate()
            .map(|(index, key)| (index, to_screen(key.time, key.value).distance(pointer)))
            .filter(|(_, distance)| *distance <= KEY_PICK_RADIUS)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    });
    let drag_id = id.with("drag");
    let selected_id = id.with("selected");
    let mut selected: Option<usize> = ui.data(|data| data.get_temp(selected_id));
    if response.drag_started() {
        ui.data_mut(|data| data.insert_temp(drag_id, nearest));
        selected = nearest.or(selected);
    }
    let dragged: Option<usize> = ui.data(|data| data.get_temp(drag_id)).flatten();
    if response.dragged()
        && let (Some(index), Some(pointer)) = (dragged, pointer)
        && index < keys.len()
    {
        let (time, value) = from_screen(pointer);
        let moved = pad_preset_edit::move_key(keys, index, time, value);
        ui.data_mut(|data| data.insert_temp(drag_id, Some(moved)));
        selected = Some(moved);
    }
    if response.drag_stopped() {
        ui.data_mut(|data| data.remove::<Option<usize>>(drag_id));
    }
    if response.clicked()
        && let Some(pointer) = pointer
    {
        selected = Some(nearest.unwrap_or_else(|| {
            let (time, value) = from_screen(pointer);
            pad_preset_edit::add_key(keys, time, value)
        }));
    }
    if response.secondary_clicked()
        && let Some(index) = nearest
        && keys.len() > 1
    {
        keys.remove(index);
        selected = None;
    }
    let selected = selected.filter(|index| *index < keys.len());
    for (index, key) in keys.iter().enumerate() {
        let radius = if Some(index) == selected { 5.0 } else { 3.5 };
        painter.circle_filled(to_screen(key.time, key.value), radius, color);
    }
    ui.data_mut(|data| data.insert_temp(selected_id, selected));

    if let Some(index) = selected {
        ui.horizontal(|ui| {
            let key = &mut keys[index];
            let mut time = key.time;
            ui.label("Key");
            ui.add(
                egui::DragValue::new(&mut time)
                    .speed(0.01)
                    .range(0.0..=length)
                    .prefix("t ")
                    .suffix(" s"),
            );
            ui.add(
                egui::DragValue::new(&mut key.value)
                    .speed(0.01)
                    .range(0.0..=1.0)
                    .prefix("v "),
            );
            egui::ComboBox::from_id_salt(id.with("curve"))
                .selected_text(format!("{:?}", key.curve))
                .show_ui(ui, |ui| {
                    for curve in [
                        Interpolation::Linear,
                        Interpolation::Step,
                        Interpolation::Smooth,
                    ] {
                        ui.selectable_value(&mut key.curve, curve, format!("{curve:?}"));
                    }
                });
            if time != key.time {
                let value = key.value;
                let moved = pad_preset_edit::move_key(keys, index, time, value);
                ui.data_mut(|data| data.insert_temp(selected_id, Some(moved)));
            }
        });
    }
}

fn player_lights(ui: &mut egui::Ui, preset: &mut PadPreset) {
    ui.heading("Player lights");
    let length = preset.length;
    let mut remove = None;
    for (index, key) in preset.player_lights.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut key.time)
                    .speed(0.01)
                    .range(0.0..=length)
                    .suffix(" s"),
            );
            for light in 0..5 {
                let bit = 1 << light;
                let on = key.mask & bit != 0;
                if ui
                    .selectable_label(on, if on { "●" } else { "○" })
                    .clicked()
                {
                    key.mask ^= bit;
                }
            }
            if ui.small_button("✕").clicked() {
                remove = Some(index);
            }
        });
    }
    if let Some(index) = remove {
        preset.player_lights.remove(index);
    }
    if ui.button("Add player lights key").clicked() {
        let time = preset.player_lights.last().map_or(0.0, |key| key.time);
        preset.player_lights.push(PlayerLightsKey {
            time,
            mask: 0b00100,
        });
    }
}

fn trigger_effects(ui: &mut egui::Ui, preset: &mut PadPreset) {
    ui.heading("Trigger effects");
    let length = preset.length;
    let mut remove = None;
    for (index, key) in preset.trigger_effects.iter_mut().enumerate() {
        ui.push_id(("pad_trigger_effect", index), |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut key.time)
                        .speed(0.01)
                        .range(0.0..=length)
                        .suffix(" s"),
                );
                egui::ComboBox::from_id_salt("trigger")
                    .selected_text(format!("{:?}", key.trigger))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut key.trigger, PresetTrigger::Left, "Left");
                        ui.selectable_value(&mut key.trigger, PresetTrigger::Right, "Right");
                    });
                egui::ComboBox::from_id_salt("mode")
                    .selected_text(format!("{:?}", key.mode))
                    .show_ui(ui, |ui| {
                        for mode in [
                            TriggerMode::Off,
                            TriggerMode::Feedback,
                            TriggerMode::Weapon,
                            TriggerMode::Vibration,
                            TriggerMode::Zones,
                        ] {
                            ui.selectable_value(&mut key.mode, mode, format!("{mode:?}"));
                        }
                    });
                if ui.small_button("✕").clicked() {
                    remove = Some(index);
                }
            });
            trigger_parameters(ui, key);
        });
    }
    if let Some(index) = remove {
        preset.trigger_effects.remove(index);
    }
    if ui.button("Add trigger effect key").clicked() {
        let time = preset.trigger_effects.last().map_or(0.0, |key| key.time);
        preset.trigger_effects.push(TriggerEffectKey {
            time,
            trigger: PresetTrigger::Right,
            mode: TriggerMode::Feedback,
            start: 2,
            end: 6,
            strength: MAX_TRIGGER_STRENGTH,
            frequency: 30,
            zones: [0; RVE_TRIGGER_ZONES],
        });
    }
}

/// Поля режима курка с диапазонами, которые принимает DualSense.
fn trigger_parameters(ui: &mut egui::Ui, key: &mut TriggerEffectKey) {
    let strength = 1..=MAX_TRIGGER_STRENGTH;
    ui.horizontal_wrapped(|ui| match key.mode {
        TriggerMode::Off => {}
        TriggerMode::Feedback => {
            ui.add(egui::Slider::new(&mut key.start, 0..=9).text("start zone"));
            ui.add(egui::Slider::new(&mut key.strength, strength).text("strength"));
        }
        TriggerMode::Weapon => {
            ui.add(egui::Slider::new(&mut key.start, 2..=7).text("start zone"));
            let end = (key.start + 1)..=8;
            key.end = key.end.clamp(*end.start(), *end.end());
            ui.add(egui::Slider::new(&mut key.end, end).text("end zone"));
            ui.add(egui::Slider::new(&mut key.strength, strength).text("strength"));
        }
        TriggerMode::Vibration => {
            ui.add(egui::Slider::new(&mut key.start, 0..=9).text("start zone"));
            ui.add(egui::Slider::new(&mut key.strength, strength).text("amplitude"));
            ui.add(egui::Slider::new(&mut key.frequency, 1..=255).text("Hz"));
        }
        TriggerMode::Zones => {
            ui.label("zone force");
            for zone in &mut key.zones {
                ui.add(egui::Slider::new(zone, 0..=MAX_TRIGGER_STRENGTH).vertical());
            }
        }
    });
}

fn test(ui: &mut egui::Ui, state: &mut EditorState, preset: &PadPreset, valid: bool) {
    ui.heading("Test");
    let infos: Vec<Option<engine_input::PadInfo>> = (1..=4)
        .map(|pad| state.gamepads.as_ref().and_then(|g| g.pad_info(pad)))
        .collect();
    let label = |pad: u8| match pad {
        0 => "All pads".to_owned(),
        pad => match infos[usize::from(pad) - 1] {
            Some(info) => format!("Pad {pad} ({})", info.kind.name()),
            None => format!("Pad {pad}"),
        },
    };
    let settings = &mut state.pad_test;
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("pad_preset_test_pad")
            .selected_text(label(settings.pad))
            .show_ui(ui, |ui| {
                for pad in 0..=4 {
                    ui.selectable_value(&mut settings.pad, pad, label(pad));
                }
            });
        ui.add(
            egui::DragValue::new(&mut settings.delay)
                .speed(0.05)
                .range(0.0..=10.0)
                .prefix("delay ")
                .suffix(" s"),
        );
        ui.add(
            egui::DragValue::new(&mut settings.repeats)
                .range(1..=100)
                .prefix("repeats "),
        );
    });
    ui.horizontal(|ui| {
        let playing = state.play.is_some();
        let hint = if playing {
            "Остановите Play: в Play выходы падов принадлежат игре и держатся без фокуса Game"
        } else {
            "Исправьте ошибку пресета"
        };
        if ui
            .add_enabled(valid && !playing, egui::Button::new("▶ Test"))
            .on_disabled_hover_text(hint)
            .clicked()
        {
            state.test_pad_preset(Arc::new(preset.clone()));
        }
        if ui.button("■ Stop").clicked() {
            state.stop_pad_preset_test();
        }
    });
}
