//! Interactive export entry point; explicit paths from MCP remain non-interactive.

use crate::build::{BuildProfile, BuildSettings};
use crate::state::{Action, EditorState};

pub(super) fn show(ctx: &egui::Context, state: &mut EditorState) {
    if let Some(job) = state.build.as_ref() {
        egui::Modal::new(egui::Id::new("player_build_running")).show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.heading("Building Player");
            ui.label(format!("{} · {}", host_name(), state.build_profile.label()));
            ui.label(job.output.display().to_string());
            ui.add_space(8.0);
            if let Some(stage) = job.stage {
                // A phase count, not a prediction of how many seconds are left.
                let (number, label) = stage.display();
                ui.label(format!("Stage {number}/5: {label}"));
                ui.add(egui::ProgressBar::new((number - 1) as f32 / 5.0).animate(true));
            } else {
                ui.label("Build running…");
                busy_bar(ui);
            }
        });
        return; // Never close a running job on Escape or an outside click.
    }
    let Some(mut settings) = state.build_settings.take() else {
        return;
    };
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let mut cancel = false;
    let mut confirmed = None;
    let response = egui::Modal::new(egui::Id::new("player_build_settings")).show(ctx, |ui| {
        ui.set_min_width(350.0);
        ui.heading("Build Settings");
        ui.label(if settings.with_server {
            "Player with dedicated server"
        } else {
            "Player"
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Platform");
            platform_option(ui, "Windows");
            platform_option(ui, "macOS");
        });
        ui.weak(format!(
            "Native export only. Use {} for a {} build.",
            if cfg!(windows) {
                "a Mac or macOS CI"
            } else {
                "Windows or Windows CI"
            },
            if cfg!(windows) { "macOS" } else { "Windows" }
        ));
        ui.horizontal(|ui| {
            ui.label("Configuration");
            ui.selectable_value(&mut settings.profile, BuildProfile::Release, "Release");
            ui.add_enabled_ui(settings.debug_error.is_none(), |ui| {
                ui.selectable_value(&mut settings.profile, BuildProfile::Debug, "Debug");
            });
        });
        if let Some(reason) = &settings.debug_error {
            ui.weak(reason);
        } else if settings.profile == BuildProfile::Debug {
            ui.weak("Standalone Debug game with the in-game console (~).");
        }

        ui.add_space(4.0);
        ui.label("Parent folder");
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 78.0).max(120.0);
            if ui
                .add(egui::TextEdit::singleline(&mut settings.folder).desired_width(width))
                .changed()
            {
                settings.error = None;
            }
            if ui.button("Browse…").clicked() {
                let mut dialog = rfd::FileDialog::new();
                let path = std::path::Path::new(&settings.folder);
                if path.is_dir() {
                    dialog = dialog.set_directory(path);
                }
                if let Some(folder) = dialog.pick_folder() {
                    settings.folder = folder.to_string_lossy().into_owned();
                    settings.error = None;
                }
            }
        });
        let output = settings.output(&project.settings.id);
        match &output {
            Ok(path) => {
                ui.label(format!("Build output: {}", path.display()));
            }
            Err(reason) => {
                ui.weak(reason);
            }
        }
        if let Some(error) = settings.tool_error.as_ref().or(settings.error.as_ref()) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if state.scripts_job.is_some() {
            ui.weak("Waiting for the current scripts build to finish…");
        }
        let enabled = output.is_ok()
            && settings.tool_error.is_none()
            && state.scripts_job.is_none()
            && host_supported();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(enabled, egui::Button::new("Build"))
                .clicked()
                && let Ok(path) = output
            {
                match confirm(&settings, path) {
                    Ok(action) => confirmed = Some(action),
                    Err(error) => settings.error = Some(error),
                }
            }
            cancel = ui.button("Cancel").clicked();
        });
    });
    if let Some(action) = confirmed {
        state.action(action);
    } else if !cancel && !response.should_close() {
        state.build_settings = Some(settings);
    }
}

fn confirm(settings: &BuildSettings, output: std::path::PathBuf) -> Result<Action, String> {
    // Never open the save/discard prompt for a destination we already know cannot be used.
    match std::fs::symlink_metadata(&output) {
        Ok(_) => {
            return Err(format!(
                "{} already exists. Choose a new destination.",
                output.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", output.display())),
    }
    Ok(Action::BuildPlayerAt {
        output,
        with_server: settings.with_server,
        profile: settings.profile,
    })
}

fn host_supported() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

fn host_name() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Unsupported host"
    }
}

fn platform_option(ui: &mut egui::Ui, name: &str) {
    // The build tool packages native artifacts only. Never produce a file for the wrong target.
    let native = name == host_name();
    ui.add_enabled(native, egui::Button::selectable(native, name))
        .on_disabled_hover_text(format!("Run RVE on {name} to build for {name}."));
}

fn busy_bar(ui: &mut egui::Ui) {
    // A legacy CLI exposes no stages. An indeterminate bar makes no completion claim.
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let width = rect.width() * 0.22;
    let t = ui.input(|i| (i.time * 2.5).sin() as f32 * 0.5 + 0.5);
    let head = rect.left() + (rect.width() - width) * t;
    let pulse = egui::Rect::from_min_size(
        egui::pos2(head, rect.top()),
        egui::vec2(width, rect.height()),
    );
    ui.painter()
        .rect_filled(pulse, 4.0, ui.visuals().selection.bg_fill);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(50));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_rejects_existing_output_and_preserves_the_exact_new_path() {
        let root = std::env::temp_dir();
        let output = root.join(format!(
            "rve-confirm-build-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let settings = BuildSettings {
            folder: root.display().to_string(),
            with_server: true,
            profile: BuildProfile::Debug,
            tool_error: None,
            debug_error: None,
            error: None,
        };
        assert!(
            confirm(&settings, root)
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(
            confirm(&settings, output.clone()),
            Ok(Action::BuildPlayerAt {
                output,
                with_server: true,
                profile: BuildProfile::Debug
            })
        );
    }
}
