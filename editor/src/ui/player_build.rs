//! Interactive export entry point; explicit paths from MCP remain non-interactive.

use super::workspace_chrome as chrome;
use crate::build::{BuildJob, BuildProfile, BuildSettings};
use crate::state::{Action, EditorState};

pub(super) fn show(ctx: &egui::Context, state: &mut EditorState) {
    if let Some(job) = state.build.as_ref() {
        egui::Modal::new(egui::Id::new("player_build_running")).show(ctx, |ui| {
            modal_size(ui);
            running(ui, job, state.build_profile);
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
        modal_size(ui);
        let body_height = (ctx.content_rect().height() - 84.0).max(96.0);
        let output = egui::ScrollArea::vertical()
            .id_salt("player_build_form")
            .max_height(body_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                setup(
                    ui,
                    &mut settings,
                    &project.settings.id,
                    state.scripts_job.is_some(),
                )
            })
            .inner;

        let enabled = output.is_ok()
            && settings.tool_error.is_none()
            && state.scripts_job.is_none()
            && host_supported();
        ui.add_space(4.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            chrome::quiet_controls(ui);
            let selected = ui.visuals().selection;
            let response = ui.add_enabled(enabled, chrome::action("Build").fill(selected.bg_fill));
            chrome::focus(ui, &response);
            if response.clicked()
                && let Ok(path) = output
            {
                match confirm(&settings, path) {
                    Ok(action) => confirmed = Some(action),
                    Err(error) => settings.error = Some(error),
                }
            }
            let response = ui.add(chrome::action("Cancel"));
            chrome::focus(ui, &response);
            cancel = response.clicked();
        });
    });
    if let Some(action) = confirmed {
        state.action(action);
    } else if !cancel && !response.should_close() {
        state.build_settings = Some(settings);
    }
}

fn modal_size(ui: &mut egui::Ui) {
    // Keep a single width for Setup and running, including on a small/high-DPI viewport.
    ui.set_width((ui.ctx().content_rect().width() - 32.0).clamp(1.0, 428.0));
    ui.spacing_mut().item_spacing.y = 6.0;
}

fn setup(
    ui: &mut egui::Ui,
    settings: &mut BuildSettings,
    project_id: &str,
    scripts_busy: bool,
) -> Result<std::path::PathBuf, String> {
    chrome::banner(
        ui,
        "Build Settings",
        if settings.with_server {
            "Player with dedicated server"
        } else {
            "Standalone player"
        },
    );
    chrome::section(ui, "Target");
    ui.horizontal_wrapped(|ui| {
        chrome::quiet_controls(ui);
        ui.label("Platform");
        platform_option(ui, "Windows");
        platform_option(ui, "macOS");
    });
    let native = if cfg!(windows) {
        "Native export only. Use a Mac or macOS CI for a macOS build."
    } else if cfg!(target_os = "macos") {
        "Native export only. Use Windows or Windows CI for a Windows build."
    } else {
        "Export is available only on a Windows or macOS host."
    };
    ui.small(native);

    ui.horizontal_wrapped(|ui| {
        chrome::quiet_controls(ui);
        ui.label("Configuration");
        for profile in [BuildProfile::Release, BuildProfile::Debug] {
            let response = ui.add_enabled(
                profile != BuildProfile::Debug || settings.debug_error.is_none(),
                chrome::choice(profile.label(), settings.profile == profile),
            );
            chrome::focus(ui, &response);
            if response.clicked() {
                settings.profile = profile;
            }
        }
    });
    if let Some(reason) = &settings.debug_error {
        ui.small(reason);
    } else if settings.profile == BuildProfile::Debug {
        ui.small("Standalone Debug game with the in-game console (~).");
    }

    ui.add_space(4.0);
    chrome::section(ui, "Export location");
    let parent = ui.label("Parent folder");
    ui.horizontal(|ui| {
        let width = ui.available_width();
        let color = chrome::Surfaces::new(ui).shelf;
        if ui
            .add(
                egui::TextEdit::singleline(&mut settings.folder)
                    .background_color(color)
                    .margin(egui::Margin::symmetric(6, 4))
                    .desired_width((width - 90.0).max(0.0)),
            )
            .labelled_by(parent.id)
            .changed()
        {
            settings.error = None;
        }
        if ui.add(chrome::action("Browse…")).clicked() {
            browse(settings);
        }
    });

    let output = settings.output(project_id);
    chrome::shelf(ui, |ui| {
        ui.small("Build output");
        match &output {
            Ok(path) => {
                ui.add(
                    egui::Label::new(egui::RichText::new(path.display().to_string()).monospace())
                        .wrap(),
                );
            }
            Err(reason) => {
                ui.label(reason);
            }
        }
    });
    if let Some(error) = settings.tool_error.as_ref().or(settings.error.as_ref()) {
        let v = ui.visuals();
        ui.colored_label(chrome::readable_ink(v.error_fg_color, v.panel_fill), error);
    }
    if scripts_busy {
        ui.small("Waiting for the current scripts build to finish…");
    }
    output
}

fn browse(settings: &mut BuildSettings) {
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

fn running(ui: &mut egui::Ui, job: &BuildJob, profile: BuildProfile) {
    chrome::banner(
        ui,
        "Building Player",
        format!("{} · {}", host_name(), profile.label()),
    );
    chrome::section(ui, "Progress");
    if let Some(stage) = job.stage {
        // A phase count, not a prediction of how many seconds are left.
        let (number, label) = stage.display();
        ui.strong(format!("Stage {number}/5: {label}"));
        ui.add(
            egui::ProgressBar::new((number - 1) as f32 / 5.0)
                .desired_height(8.0)
                .corner_radius(4)
                .fill(progress_ink(ui))
                .animate(true),
        );
    } else {
        ui.strong("Build running…");
        busy_bar(ui);
    }
    chrome::shelf(ui, |ui| {
        ui.small("Build output");
        let path = job.output.display().to_string();
        ui.add(egui::Label::new(egui::RichText::new(&path).monospace()).truncate())
            .on_hover_text(path);
    });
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
    let response = ui
        .add_enabled(native, chrome::choice(name, native))
        .on_disabled_hover_text(format!("Run RVE on {name} to build for {name}."));
    chrome::focus(ui, &response);
}

fn progress_ink(ui: &egui::Ui) -> egui::Color32 {
    super::appearance::item_fill(ui.ctx()).lerp_to_gamma(ui.visuals().strong_text_color(), 0.27)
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
    ui.painter().rect_filled(pulse, 4.0, progress_ink(ui));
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
