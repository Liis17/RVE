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
    RVE_PAD_CAP_ADAPTIVE_TRIGGERS, RVE_PAD_CAP_LIGHT, RVE_PAD_CAP_NAMES, RVE_PAD_CAP_PLAYER_LIGHTS,
    RVE_PAD_CAP_RUMBLE, RVE_PAD_CAP_TRIGGER_RUMBLE, RVE_TRIGGER_ZONES,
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
            let preset = &mut document.preset;
            let caps = preset.capabilities();
            ui.checkbox(&mut preset.keep_active, "Keep preset active after playback")
                .on_hover_text(
                    "Hold the last frame, including motors, until Stop or another preset.",
                );
            let available = !state.is_playing() && ui.input(|i| i.focused);
            if available {
                state.pad_test.visible = true;
                state.monitor_pad();
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(16));
            }
            if available {
                device_wizard(ui, state, preset);
            }
            let old_pad = state.pad_test.pad;
            ui.group(|ui| {
                ui.set_min_width(ui.available_width());
                ui.add_enabled_ui(available, |ui| test(ui, state, preset, validation.is_ok()));
                if !available {
                    ui.label("Focus the editor and stop Play to preview.");
                }
                ui.add(
                    egui::Slider::new(&mut state.pad_test.cursor, 0.0..=preset.length)
                        .text("Preview time")
                        .suffix(" s"),
                );
            });
            if state.pad_test.pad != old_pad {
                state.stop_pad_preset_test();
            }
            let time = state.pad_test.cursor;
            let lights = caps & (RVE_PAD_CAP_LIGHT | RVE_PAD_CAP_PLAYER_LIGHTS);
            let motors = caps & (RVE_PAD_CAP_RUMBLE | RVE_PAD_CAP_TRIGGER_RUMBLE);
            let triggers = caps & RVE_PAD_CAP_ADAPTIVE_TRIGGERS;
            let enabled = available && validation.is_ok();
            if lights != 0 {
                section(ui, state, preset, "Lighting", lights, enabled);
                if caps & RVE_PAD_CAP_LIGHT != 0 {
                    color_key(ui, preset, time);
                    ui.collapsing("RGB curves", |ui| curves(ui, preset, lights));
                }
                if caps & RVE_PAD_CAP_PLAYER_LIGHTS != 0 {
                    player_lights(ui, preset, &mut state.pad_test.cursor);
                }
            }
            if motors != 0 {
                section(ui, state, preset, "Vibration", motors, enabled);
                curves(ui, preset, motors);
            }
            if triggers != 0 {
                section(ui, state, preset, "Adaptive triggers", triggers, enabled);
                let pressure = pressure(state);
                trigger_effects(ui, preset, &mut state.pad_test.cursor, pressure);
            }
            if state.pad_test_session
                && let Some(pads) = &mut state.gamepads
            {
                let settings = state.pad_test;
                if enabled && (settings.live_lights || settings.live_triggers) {
                    pads.prepare_preset_mapping(preset);
                }
                let mut frame = preset.sample(settings.cursor);
                if !settings.live_lights || !enabled || lights == 0 {
                    frame.light = None;
                    frame.player_lights = None;
                }
                if !settings.live_triggers || !enabled || triggers == 0 {
                    frame.triggers = [None; 2];
                    frame.last_zones = [None; 2];
                }
                pads.preview_outputs(settings.pad, frame);
            }
            // Пока кнопка мыши зажата, строки не переставляются: иначе перетаскивание времени
            // ключа за соседний перешло бы на другую строку.
            if !ui.input(|input| input.pointer.any_down()) {
                pad_preset_edit::sort_keys(&mut document.preset);
            }
        });
    if reload {
        state.stop_pad_preset_test();
    }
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

fn device_wizard(ui: &mut egui::Ui, state: &mut EditorState, preset: &mut PadPreset) {
    use pad_preset_edit::Wizard;
    const TARGETS: &[&str] = &[
        "a",
        "b",
        "x",
        "y",
        "back",
        "guide",
        "start",
        "leftstick",
        "rightstick",
        "leftshoulder",
        "rightshoulder",
        "dpup",
        "dpdown",
        "dpleft",
        "dpright",
        "leftx",
        "lefty",
        "rightx",
        "righty",
        "lefttrigger",
        "righttrigger",
        "touchpad",
        "misc1",
    ];
    let Some(pads) = &mut state.gamepads else {
        return;
    };
    if state.pad_wizard.is_none() {
        if ui.button("Add device…").clicked() {
            state.pad_wizard = Some(Wizard {
                devices: pads.joysticks(),
                ..Default::default()
            });
        }
        return;
    }
    let Some(mut w) = state.pad_wizard.take() else {
        return;
    };
    let mut done = false;
    ui.group(|ui| {
        ui.strong("Add device");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Refresh").clicked() {
                pads.cancel_capture();
                w = Wizard {
                    devices: pads.joysticks(),
                    ..Default::default()
                };
            }
            if ui.button("Cancel").clicked() {
                done = true;
            }
        });
        if w.devices.is_empty() {
            ui.label("Connect a joystick and refresh.");
            return;
        }
        let old = w.selected;
        egui::ComboBox::from_label("Joystick")
            .selected_text(&w.devices[old].name)
            .show_ui(ui, |ui| {
                for (i, d) in w.devices.iter().enumerate() {
                    ui.selectable_value(&mut w.selected, i, format!("{} · #{}", d.name, d.id));
                }
            });
        if old != w.selected {
            pads.cancel_capture();
            w.listening = false;
            w.bindings.clear();
            w.target = 0;
            w.error = None;
        }
        let previous = w.target;
        egui::ComboBox::from_label("Control")
            .selected_text(TARGETS[w.target])
            .show_ui(ui, |ui| {
                for (i, &t) in TARGETS.iter().enumerate() {
                    let binding = w.bindings.get(t).map(String::as_str).unwrap_or("—");
                    ui.selectable_value(&mut w.target, i, format!("{t}   {binding}"));
                }
            });
        if previous != w.target {
            pads.cancel_capture();
            w.listening = false;
        }
        let target = TARGETS[w.target];
        ui.label("Release controls before Record. Move sticks right for X and down for Y.");
        if w.listening {
            ui.label(format!("Waiting for {target}…"));
            match pads.captured_control(target) {
                Ok(None) => {}
                Ok(Some(value)) => {
                    w.listening = false;
                    if w.bindings.iter().any(|(&t, b)| t != target && b == &value) {
                        w.error = Some(format!("{value} is already assigned"));
                    } else {
                        w.bindings.insert(target, value);
                        w.target = (w.target + 1).min(TARGETS.len() - 1);
                    }
                }
                Err(e) => {
                    w.listening = false;
                    w.error = Some(e);
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Record").clicked() {
                w.error = pads.listen_for_control(w.devices[w.selected].id).err();
                w.listening = w.error.is_none();
            }
            if ui.button("Clear").clicked() {
                pads.cancel_capture();
                w.listening = false;
                w.bindings.remove(target);
            }
            ui.label(format!("{} assigned", w.bindings.len()));
            if ui
                .add_enabled(
                    !w.listening && !w.bindings.is_empty(),
                    egui::Button::new("Use mapping"),
                )
                .clicked()
            {
                let name = &w.devices[w.selected].name;
                match w.mapping(name).and_then(|mapping| {
                    pads.add_mapping(&mapping)?;
                    Ok(mapping)
                }) {
                    Ok(mapping) => {
                        pad_preset_edit::set_device(preset, DeviceChoice::Custom);
                        if let Some(custom) = &mut preset.custom {
                            custom.name = name.clone();
                            preset.device = name.clone();
                            if preset.built_in_device().is_some() {
                                preset.device.push_str(" Custom");
                            }
                            let custom = preset.custom.as_mut().unwrap();
                            custom.name = preset.device.clone();
                            custom.mapping = mapping;
                        }
                        done = true;
                    }
                    Err(e) => w.error = Some(e),
                }
            }
        });
        if let Some(e) = &w.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
    });
    if done {
        pads.cancel_capture();
    } else {
        state.pad_wizard = Some(w);
    }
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

fn player_lights(ui: &mut egui::Ui, preset: &mut PadPreset, cursor: &mut f32) {
    ui.strong("Player lights");
    let length = preset.length;
    let mut remove = None;
    for (index, key) in preset.player_lights.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::DragValue::new(&mut key.time)
                        .speed(0.01)
                        .range(0.0..=length)
                        .suffix(" s"),
                )
                .changed()
            {
                *cursor = key.time;
            }
            for light in 0..5 {
                let bit = 1 << light;
                let on = key.mask & bit != 0;
                if ui
                    .selectable_label(on, if on { "●" } else { "○" })
                    .clicked()
                {
                    key.mask ^= bit;
                    *cursor = key.time;
                }
            }
            if ui.small_button("Remove").clicked() {
                remove = Some(index);
            }
        });
    }
    if let Some(index) = remove {
        preset.player_lights.remove(index);
    }
    if ui
        .add_enabled(
            !preset.player_lights.iter().any(|k| k.time == *cursor),
            egui::Button::new(format!("Add lights at {:.2} s", *cursor)),
        )
        .clicked()
    {
        let time = *cursor;
        preset.player_lights.push(PlayerLightsKey {
            time,
            mask: 0b00100,
        });
    }
}

fn test(ui: &mut egui::Ui, state: &mut EditorState, preset: &PadPreset, valid: bool) {
    ui.strong("Preview");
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
    ui.horizontal_wrapped(|ui| {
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
            .add_enabled(valid && !playing, egui::Button::new("Test preset"))
            .on_disabled_hover_text(hint)
            .clicked()
        {
            state.test_pad_preset(Arc::new(preset.clone()));
        }
        if ui.button("Stop all").clicked() {
            state.stop_pad_preset_test();
        }
    });
}

fn isolated(preset: &PadPreset, caps: u32) -> PadPreset {
    let mut part = preset.clone();
    part.keep_active = false;
    part.tracks
        .retain(|track| track.channel.capability() & caps != 0);
    if caps & RVE_PAD_CAP_PLAYER_LIGHTS == 0 {
        part.player_lights.clear();
    }
    if caps & RVE_PAD_CAP_ADAPTIVE_TRIGGERS == 0 {
        part.trigger_effects.clear();
    }
    part
}

fn section(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    preset: &PadPreset,
    title: &str,
    caps: u32,
    enabled: bool,
) {
    ui.add_space(10.0);
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.heading(title);
        ui.add_enabled_ui(enabled, |ui| {
            if ui
                .button(format!("Test {}", title.to_lowercase()))
                .clicked()
            {
                state.test_pad_preset(Arc::new(isolated(preset, caps)));
            }
            let live = if caps & RVE_PAD_CAP_ADAPTIVE_TRIGGERS != 0 {
                Some(&mut state.pad_test.live_triggers)
            } else if caps & (RVE_PAD_CAP_LIGHT | RVE_PAD_CAP_PLAYER_LIGHTS) != 0 {
                Some(&mut state.pad_test.live_lights)
            } else {
                None
            };
            if let Some(live) = live
                && ui
                    .checkbox(live, "Live")
                    .on_hover_text("Apply edits at the preview time until switched off.")
                    .changed()
                && let Some(pads) = &mut state.gamepads
            {
                pads.stop_preset(0);
            }
        });
    });
}

fn color_key(ui: &mut egui::Ui, preset: &mut PadPreset, time: f32) {
    ui.horizontal(|ui| {
        let mut rgb = preset.sample(time).light.unwrap_or_default();
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            for (channel, byte) in [
                PresetChannel::LightRed,
                PresetChannel::LightGreen,
                PresetChannel::LightBlue,
            ]
            .into_iter()
            .zip(rgb)
            {
                let index = preset
                    .tracks
                    .iter()
                    .position(|t| t.channel == channel)
                    .unwrap_or_else(|| {
                        preset.tracks.push(PresetTrack {
                            channel,
                            keys: vec![],
                        });
                        preset.tracks.len() - 1
                    });
                let keys = &mut preset.tracks[index].keys;
                let value = f32::from(byte) / 255.0;
                if let Some(key) = keys.iter_mut().rev().find(|k| k.time == time) {
                    key.value = value;
                } else {
                    pad_preset_edit::add_key(keys, time, value);
                }
            }
        }
        ui.label(format!("Light color at {time:.2} s"));
    });
}

fn pressure(state: &mut EditorState) -> Option<[f32; 2]> {
    use rve_sdk::GamepadAxis;
    if !state.pad_test_session {
        return None;
    }
    let snapshot = state.gamepads.as_mut()?.snapshot();
    let pad = match state.pad_test.pad {
        0 => snapshot.iter().find(|p| p.connected)?,
        n => snapshot.get(usize::from(n - 1)).filter(|p| p.connected)?,
    };
    Some([GamepadAxis::LeftTrigger, GamepadAxis::RightTrigger].map(|axis| pad.axes[axis as usize]))
}

fn trigger_effects(
    ui: &mut egui::Ui,
    preset: &mut PadPreset,
    time: &mut f32,
    pressure: Option<[f32; 2]>,
) {
    ui.small("Select a time to add a change. Zones 0–9 run from released to fully pressed.");
    if pressure.is_none() {
        ui.label("No pad connected");
    }
    let card = |ui: &mut egui::Ui, index: usize, preset: &mut PadPreset, time: &mut f32| {
        let (side, title) = [
            (PresetTrigger::Left, "L2  /  Left"),
            (PresetTrigger::Right, "R2  /  Right"),
        ][index];
        ui.push_id(index, |ui| {
            ui.group(|ui| {
                ui.set_min_width(ui.available_width());
                ui.strong(title);
                let keys = &mut preset.trigger_effects;
                ui.horizontal_wrapped(|ui| {
                    for k in keys.iter().filter(|k| k.trigger == side) {
                        if ui
                            .selectable_label(k.time == *time, format!("{:.2} s", k.time))
                            .clicked()
                        {
                            *time = k.time;
                        }
                    }
                });
                let active = keys
                    .iter()
                    .rposition(|k| k.trigger == side && k.time <= *time);
                let mut key = active.map(|i| keys[i]).unwrap_or(TriggerEffectKey {
                    trigger: side,
                    time: *time,
                    mode: TriggerMode::Off,
                    start: 2,
                    end: 6,
                    last_zone: None,
                    strength: 4,
                    frequency: 30,
                    zones: [0; RVE_TRIGGER_ZONES],
                });
                let mut remove = false;
                let mut insert = false;
                ui.horizontal_wrapped(|ui| {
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
                                if ui
                                    .selectable_value(&mut key.mode, mode, format!("{mode:?}"))
                                    .changed()
                                {
                                    key.last_zone = None;
                                }
                            }
                        });
                    if let Some(i) = active {
                        if keys[i].time != *time {
                            insert = ui
                                .small_button(format!("+ Key at {:.2} s", *time))
                                .clicked();
                        }
                        remove = ui.small_button("Remove key").clicked();
                    }
                });
                trigger_parameters(ui, &mut key, pressure.map(|p| p[index]));
                if let Some(i) = active
                    && remove
                {
                    keys.remove(i);
                } else if insert || (active.is_none() && key.mode != TriggerMode::Off) {
                    key.time = *time;
                    keys.push(key);
                    pad_preset_edit::sort_keys(preset);
                } else if let Some(i) = active {
                    keys[i] = key;
                }
            })
        });
    };
    if ui.available_width() >= 550.0 {
        ui.columns(2, |cols| {
            for (i, col) in cols.iter_mut().enumerate() {
                card(col, i, preset, time);
            }
        });
    } else {
        for i in 0..2 {
            card(ui, i, preset, time);
        }
    }
}

fn trigger_parameters(ui: &mut egui::Ui, key: &mut TriggerEffectKey, pressure: Option<f32>) {
    let weapon = key.mode == TriggerMode::Weapon;
    let ranged = matches!(
        key.mode,
        TriggerMode::Feedback | TriggerMode::Weapon | TriggerMode::Vibration
    );
    ui.horizontal_top(|ui| {
        ui.spacing_mut().slider_width = 112.0;
        if ranged {
            ui.vertical(|ui| {
                ui.label(if key.mode == TriggerMode::Vibration {
                    "Amplitude"
                } else {
                    "Force"
                });
                ui.add(egui::Slider::new(&mut key.strength, 1..=MAX_TRIGGER_STRENGTH).vertical());
            });
        }
        ui.vertical(|ui| {
            ui.label("Press");
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 112.0), Sense::hover());
            ui.painter()
                .rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
            if let Some(value) = pressure {
                let mut fill = rect;
                fill.set_top(rect.bottom() - value.clamp(0.0, 1.0) * rect.height());
                ui.painter()
                    .rect_filled(fill, 4.0, Color32::from_rgb(65, 190, 163));
                ui.label(format!("{:.0}%", value * 100.0));
            } else {
                ui.label("—");
            }
        });
        if ranged {
            ui.vertical(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 50.0).clamp(60.0, 140.0);
                ui.label("From zone");
                ui.add(egui::Slider::new(
                    &mut key.start,
                    if weapon { 2..=7 } else { 0..=9 },
                ));
                ui.label("Through zone");
                if weapon {
                    ui.add(egui::Slider::new(&mut key.end, key.start + 1..=8));
                } else {
                    let mut end = key.last_zone.unwrap_or(9).max(key.start);
                    ui.add(egui::Slider::new(&mut end, key.start..=9));
                    key.last_zone = (end < 9).then_some(end);
                }
                if key.mode == TriggerMode::Vibration {
                    ui.label("Frequency (Hz)");
                    ui.add(egui::Slider::new(&mut key.frequency, 1..=255));
                }
            });
        } else if key.mode == TriggerMode::Off {
            ui.label("No resistance");
        } else {
            ui.vertical(|ui| {
                ui.label("Force per zone");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for (i, value) in key.zones.iter_mut().enumerate() {
                        ui.vertical(|ui| {
                            ui.label(i.to_string());
                            ui.add(
                                egui::Slider::new(value, 0..=MAX_TRIGGER_STRENGTH)
                                    .vertical()
                                    .show_value(false),
                            );
                            ui.label(value.to_string());
                        });
                    }
                });
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_cards_fit_stacked_and_side_by_side_without_changing_keys() {
        let mut p = PadPreset::new(
            engine_input::new_guid(),
            "Test".into(),
            rve_sdk::GamepadKind::DualSense,
        );
        for (trigger, mode) in [
            (PresetTrigger::Left, TriggerMode::Vibration),
            (PresetTrigger::Right, TriggerMode::Zones),
        ] {
            p.trigger_effects.push(TriggerEffectKey {
                time: 0.0,
                trigger,
                mode,
                start: 3,
                end: 6,
                last_zone: None,
                strength: 5,
                frequency: 25,
                zones: [4; 10],
            });
        }
        let before = p.clone();
        for width in [320.0, 560.0, 820.0] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(width, 1200.0))),
                ..Default::default()
            };
            let mut cursor = 0.0;
            let mut output = ctx.run_ui(input, |ui| {
                trigger_effects(ui, &mut p, &mut cursor, Some([0.5, 1.0]));
                assert!(
                    ui.min_rect().width() <= width + 1.0,
                    "{} > {width}",
                    ui.min_rect().width()
                );
            });
            output.textures_delta.clear();
            assert_eq!(p, before);
        }
    }

    #[test]
    fn section_tests_only_play_their_own_outputs_once_per_pass() {
        let mut p = PadPreset::new(
            engine_input::new_guid(),
            "Test".into(),
            rve_sdk::GamepadKind::DualSense,
        );
        p.keep_active = true;
        for channel in [PresetChannel::LightRed, PresetChannel::StrongMotor] {
            p.tracks.push(PresetTrack {
                channel,
                keys: vec![CurveKey {
                    time: 0.0,
                    value: 1.0,
                    curve: Interpolation::Linear,
                }],
            });
        }
        p.player_lights.push(PlayerLightsKey { time: 0.0, mask: 7 });
        p.trigger_effects.push(TriggerEffectKey {
            time: 0.0,
            trigger: PresetTrigger::Right,
            mode: TriggerMode::Feedback,
            start: 1,
            end: 6,
            last_zone: Some(4),
            strength: 5,
            frequency: 25,
            zones: [0; 10],
        });
        for caps in [
            RVE_PAD_CAP_LIGHT | RVE_PAD_CAP_PLAYER_LIGHTS,
            RVE_PAD_CAP_RUMBLE,
            RVE_PAD_CAP_ADAPTIVE_TRIGGERS,
        ] {
            let part = isolated(&p, caps);
            let frame = part.sample(0.0);
            assert_eq!(frame.light.is_some(), caps & RVE_PAD_CAP_LIGHT != 0);
            assert_eq!(
                frame.player_lights.is_some(),
                caps & RVE_PAD_CAP_PLAYER_LIGHTS != 0
            );
            assert_eq!(frame.motors.is_some(), caps & RVE_PAD_CAP_RUMBLE != 0);
            assert_eq!(
                frame.triggers[1].is_some(),
                caps & RVE_PAD_CAP_ADAPTIVE_TRIGGERS != 0
            );
            assert!(!part.keep_active);
        }
        assert!(p.keep_active);
    }
}
