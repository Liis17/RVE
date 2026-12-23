use crate::{state::EditorState, terrain_generate::Status};
pub(super) fn show(ctx: &egui::Context, state: &mut EditorState) {
    if !state.terrain_generate.session_open() || state.is_playing() {
        return;
    }
    let manager = &mut state.terrain_generate;
    let mut open = true;
    let mut cancel = false;
    egui::Window::new("Terrain Generator")
        .open(&mut open)
        .show(ctx, |ui| {
            ui.heading("Preview");
            if let Some((grid, piece)) = manager.preview_grid()
                && (grid.size[0] > 16 || grid.size[1] > 16)
            {
                let mut tile = piece.origin;
                for (axis, label) in ["Preview Tile X", "Preview Tile Z"].iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(*label);
                        if ui.button("−").clicked() {
                            tile[axis] = tile[axis].saturating_sub(8);
                        }
                        ui.label(tile[axis].to_string());
                        if ui.button("+").clicked() {
                            tile[axis] = tile[axis].saturating_add(8);
                        }
                    });
                }
                let tile = crate::terrain_generate::preview_rect(grid, tile).origin;
                if tile != piece.origin {
                    manager.set_tile(tile);
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Preview").clicked() {
                    manager.refresh();
                }
                cancel = ui.button("Cancel").clicked();
            });
            match manager.status() {
                Status::Previewing { stage, fraction } => {
                    ui.label(
                        if manager.preview().is_some_and(|p| p.cell_multiplier == 1) {
                            "Exact"
                        } else {
                            "Draft"
                        },
                    );
                    ui.label(format!("{stage}: {:.0}%", fraction * 100.0));
                }
                Status::PreviewReady { exact } => {
                    ui.label(if *exact { "Exact" } else { "Draft" });
                }
                Status::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                _ => {
                    ui.label("Preview pending");
                }
            }
        });
    if !open || cancel {
        manager.close();
    }
}
