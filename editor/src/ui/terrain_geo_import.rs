use crate::{
    state::EditorState,
    terrain_geo_import::{self, MAX_HEIGHT_FILES, Status, resolve_output},
};
use engine_terrain_gen::GeoClass;

/// Import window of the Terrain Generator.
pub(super) fn show(ctx: &egui::Context, state: &mut EditorState) {
    let Some(mut form) = state.terrain_geo_import.form.take() else {
        return;
    };
    form.poll();
    let target_exists = form.target.exists(state.scene.as_ref());
    if !target_exists && form.import.is_none() {
        return;
    }
    let running = state.terrain_geo_import.is_running();
    let mut open = true;
    let mut cancel = false;
    let mut start = None;
    let rect = state.scene_view.rect.unwrap_or(ctx.content_rect());
    egui::Window::new("Import Real World")
        .open(&mut open)
        .default_pos(rect.min + egui::vec2(660.0, 8.0))
        .default_width(400.0)
        .resizable(true)
        .show(ctx, |ui| {
            ui.add_enabled_ui(!running && !form.waiting, |ui| {
                ui.heading("Files");
                let full = form.heights.len() >= MAX_HEIGHT_FILES;
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!full, egui::Button::new("Add GeoTIFF…"))
                        .clicked()
                    {
                        form.pick_heights();
                    }
                    ui.label(format!(
                        "{} of {MAX_HEIGHT_FILES} height files",
                        form.heights.len()
                    ));
                });
                let mut removed = None;
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for (i, file) in form.heights.iter().enumerate() {
                            if file_row(ui, i, file) {
                                removed = Some(i);
                            }
                        }
                    });
                if let Some(i) = removed {
                    form.heights.remove(i);
                }
                if form.heights.len() > 1 {
                    ui.label("Where files overlap, the upper one wins.");
                }
                if ui.button("Choose OSM…").clicked() {
                    form.pick_osm();
                }
                if let Some(file) = &form.osm
                    && file_row(ui, MAX_HEIGHT_FILES, file)
                {
                    form.osm = None;
                }

                ui.heading("Area");
                for (label, value, limits) in [
                    ("Latitude (°)", &mut form.center.lat, -80.0..=84.0),
                    ("Longitude (°)", &mut form.center.lon, -180.0..=180.0),
                ] {
                    field(ui, label, |ui| {
                        ui.add(
                            egui::DragValue::new(value)
                                .range(limits)
                                .speed(0.001)
                                .min_decimals(4)
                                .max_decimals(6),
                        );
                    });
                }
                if ui
                    .add_enabled(
                        !form.heights.is_empty(),
                        egui::Button::new("Center of File"),
                    )
                    .on_disabled_hover_text("Add a GeoTIFF file first.")
                    .clicked()
                {
                    form.find_center();
                }
                field(ui, "Area Size (km)", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut form.size_km)
                            .range(1.0..=200.0)
                            .speed(0.1),
                    );
                });
                field(ui, "File in Assets", |ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut form.output)
                            .desired_width(ui.available_width()),
                    );
                    if r.changed() {
                        form.confirm_overwrite = false;
                    }
                });
            });
            ui.separator();

            if let Some(message) = &form.error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            let current = state
                .terrain_geo_import
                .current
                .as_ref()
                .filter(|current| form.import == Some(current.id));
            match current.map(|current| &current.status) {
                Some(Status::Running(progress)) => {
                    ui.add(egui::ProgressBar::new(*progress).show_percentage());
                    cancel = ui.button("Cancel").clicked();
                    return;
                }
                Some(Status::Cancelling) => {
                    ui.label("Cancelling");
                    return;
                }
                Some(Status::Cancelled) => {
                    ui.label("Import cancelled. No file was written.");
                }
                Some(Status::Failed(message)) => {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
                Some(Status::Done {
                    report,
                    heights,
                    osm,
                    settings_error,
                }) => {
                    let output = &current.unwrap().output;
                    match settings_error {
                        Some(message) => {
                            ui.colored_label(ui.visuals().warn_fg_color, message);
                        }
                        None => {
                            ui.label(format!("Imported {output}"));
                        }
                    }
                    if *heights {
                        ui.label(format!("Filled holes: {:.1}%", report.filled_percent));
                    }
                    if *osm {
                        ui.label(format!("Skipped objects: {}", report.skipped));
                        let counts: Vec<_> = GeoClass::ALL
                            .iter()
                            .zip(report.objects)
                            .filter(|(_, count)| *count > 0)
                            .map(|(class, count)| format!("{class:?} {count}"))
                            .collect();
                        ui.label(if counts.is_empty() {
                            "Objects: none in the area".to_owned()
                        } else {
                            format!("Objects: {}", counts.join(" · "))
                        });
                        ui.label("© OpenStreetMap contributors");
                        ui.label("Credit OpenStreetMap contributors in your game.");
                    }
                }
                None => {}
            }

            if form.confirm_overwrite {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "{} already exists. Undo does not restore the old file content.",
                        form.output.trim()
                    ),
                );
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!running, egui::Button::new("Overwrite"))
                        .clicked()
                    {
                        start = Some(true);
                    }
                    if ui.button("Keep File").clicked() {
                        form.confirm_overwrite = false;
                    }
                });
            } else {
                let ready = target_exists
                    && !running
                    && !form.waiting
                    && !(form.heights.is_empty() && form.osm.is_none());
                if ui
                    .add_enabled(ready, egui::Button::new("Import"))
                    .on_disabled_hover_text(if target_exists {
                        "Add GeoTIFF height files or an OSM file."
                    } else {
                        "The terrain is no longer open."
                    })
                    .clicked()
                {
                    start = Some(false);
                }
            }
        });

    if cancel || !open {
        state.terrain_geo_import.cancel();
    }
    if let Some(overwrite) = start {
        form.error = None;
        form.confirm_overwrite = !overwrite
            && state.project.as_ref().is_some_and(|project| {
                resolve_output(project, form.output.trim()).is_ok_and(|(file, _)| file.exists())
            });
        if !form.confirm_overwrite {
            match terrain_geo_import::start(state, form.target.slot, form.request(overwrite)) {
                Ok(id) => form.import = Some(id),
                Err(message) => form.error = Some(message),
            }
        }
    }
    if open {
        state.terrain_geo_import.form = Some(form);
    }
}

fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(110.0, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(label);
            },
        );
        add(ui);
    });
}

/// Returns true when Remove is clicked.
fn file_row(ui: &mut egui::Ui, id: usize, file: &std::path::Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    ui.push_id(id, |ui| {
        ui.horizontal(|ui| {
            let clicked = ui.small_button("Remove").clicked();
            ui.add(egui::Label::new(name).truncate())
                .on_hover_text(file.display().to_string());
            clicked
        })
        .inner
    })
    .inner
}
