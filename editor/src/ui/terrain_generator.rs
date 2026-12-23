use crate::{state::EditorState, terrain_edit::GeneratorState, terrain_generate::Status};
use engine_terrain_gen::{
    BaseSettings, GeneratorSettings, Grid, HeightmapSettings, NoiseSettings, RawEndian,
};
pub(crate) struct Settings {
    draft: GeneratorSettings,
    published: GeneratorState,
    noise: NoiseSettings,
    heightmap: HeightmapSettings,
    gesture: u64,
}
impl Settings {
    fn new(published: GeneratorState) -> Self {
        let draft = published.settings().unwrap_or_default();
        let noise = match &draft.base {
            BaseSettings::Noise(n) => n.clone(),
            _ => NoiseSettings::default(),
        };
        let heightmap = match &draft.base {
            BaseSettings::Heightmap(h) => h.clone(),
            _ => HeightmapSettings {
                path: engine_files::VirtualPath::parse("unselected").unwrap(),
                min_height: 0.0,
                max_height: 120.0,
                detail: 0.0,
                raw_size: Some([257, 257]),
                raw_endian: RawEndian::Little,
            },
        };
        Self {
            draft,
            published,
            noise,
            heightmap,
            gesture: 0,
        }
    }
    fn switch(&mut self, noise: bool) {
        match &self.draft.base {
            BaseSettings::Noise(n) => self.noise = n.clone(),
            BaseSettings::Heightmap(h) => self.heightmap = h.clone(),
        }
        self.draft.base = if noise {
            BaseSettings::Noise(self.noise.clone())
        } else {
            BaseSettings::Heightmap(self.heightmap.clone())
        };
    }
}
fn number<T: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    speed: f64,
    edit: &mut Option<egui::Id>,
) {
    ui.horizontal(|ui| {
        ui.add_sized([150.0, 18.0], egui::Label::new(label));
        let r = ui.add(egui::DragValue::new(value).range(range).speed(speed));
        if r.changed() {
            *edit = Some(r.id);
        }
    });
}
fn error(ui: &mut egui::Ui, message: impl AsRef<str>) {
    ui.colored_label(ui.visuals().error_fg_color, message.as_ref());
}
fn band(
    ui: &mut egui::Ui,
    height: &mut [f64; 2],
    slope: &mut [f64; 2],
    edit: &mut Option<egui::Id>,
) {
    let mut any = *height == [-1000000.0, 1000000.0];
    let r = ui.checkbox(&mut any, "Any height");
    if r.changed() {
        *height = if any {
            [-1000000.0, 1000000.0]
        } else {
            [0.0, 120.0]
        };
        *edit = Some(r.id);
    }
    if !any {
        number(ui, "Min height (m)", &mut height[0], -1e6..=1e6, 1.0, edit);
        number(ui, "Max height (m)", &mut height[1], -1e6..=1e6, 1.0, edit);
    }
    if height[0] > height[1] {
        error(ui, "Min height must not exceed max height");
    }
    if slope[0] > slope[1] {
        error(ui, "Min slope must not exceed max slope");
    }
    number(ui, "Min slope (°)", &mut slope[0], 0.0..=90.0, 0.1, edit);
    number(ui, "Max slope (°)", &mut slope[1], 0.0..=90.0, 0.1, edit);
}
fn buttons(
    ui: &mut egui::Ui,
    i: usize,
    count: usize,
    action: &mut Option<(usize, usize)>,
    edit: &mut Option<egui::Id>,
) {
    ui.horizontal(|ui| {
        for (label, to, enabled) in [
            ("Up", i.saturating_sub(1), i > 0),
            ("Down", i + 1, i + 1 < count),
            ("Remove", usize::MAX, true),
        ] {
            let r = ui.add_enabled(enabled, egui::Button::new(label));
            if r.clicked() {
                *action = Some((i, to));
                *edit = Some(r.id);
            }
        }
    });
}
fn reorder<T>(items: &mut Vec<T>, action: Option<(usize, usize)>) {
    if let Some((i, to)) = action {
        if to == usize::MAX {
            items.remove(i);
        } else {
            items.swap(i, to);
        }
    }
}
pub(super) fn show(ctx: &egui::Context, state: &mut EditorState) {
    let Some(slot) = state.terrain_generate.window_slot() else {
        return;
    };
    if state.is_playing() {
        state.terrain_generate.close();
        return;
    }
    let Some(entry) = state
        .scene
        .as_ref()
        .and_then(|s| s.terrains().by_slot(slot))
    else {
        state.terrain_generate.close();
        return;
    };
    let path = entry.path().to_owned();
    let published = entry.generator().clone();
    let desc = entry.terrain().desc().clone();
    let coords: Vec<_> = entry.terrain().chunks().map(|(c, _)| *c).collect();
    let mut settings = state
        .terrain_generate
        .window_settings
        .take()
        .unwrap_or_else(|| Settings::new(published.clone()));
    if settings.published != published {
        settings = Settings::new(published.clone());
    }
    let before = settings.draft.clone();
    let mut edit = None;
    let mut open = true;
    let mut cancel = false;
    let rect = state.scene_view.rect.unwrap_or(ctx.content_rect());
    let contents = |ui: &mut egui::Ui| {
        if let GeneratorState::Invalid(message) = &published {
            error(ui, message);
            ui.label("Invalid settings are read-only. Fix the source file and reload.");
            return;
        }

        number(
            ui,
            "Seed",
            &mut settings.draft.seed,
            0..=u32::MAX,
            1.0,
            &mut edit,
        );

        let r = ui.button("Randomize");
        if r.clicked() {
            settings.draft.seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos();
            edit = Some(r.id);
        }

        ui.heading("Grid");

        let mut grid = settings.draft.grid.unwrap_or_else(|| {
            let origin = [
                coords.iter().map(|c| c.x).min().unwrap_or(0),
                coords.iter().map(|c| c.z).min().unwrap_or(0),
            ];
            Grid {
                origin,
                size: [
                    coords
                        .iter()
                        .map(|c| i64::from(c.x) - i64::from(origin[0]) + 1)
                        .max()
                        .unwrap_or(1) as u32,
                    coords
                        .iter()
                        .map(|c| i64::from(c.z) - i64::from(origin[1]) + 1)
                        .max()
                        .unwrap_or(1) as u32,
                ],
            }
        });

        let previous = grid;
        for (a, axis) in ["X", "Z"].iter().enumerate() {
            number(
                ui,
                &format!("Origin {axis}"),
                &mut grid.origin[a],
                i32::MIN..=i32::MAX,
                1.0,
                &mut edit,
            );
            number(
                ui,
                &format!("Size {axis}"),
                &mut grid.size[a],
                1..=64,
                1.0,
                &mut edit,
            );
        }

        if previous != grid {
            settings.draft.grid = Some(grid);
        }

        ui.label(format!(
            "{} chunks · {:.0} × {:.0} m",
            u64::from(grid.size[0]) * u64::from(grid.size[1]),
            grid.size[0] as f64 * 256.0 * desc.cell_size,
            grid.size[1] as f64 * 256.0 * desc.cell_size
        ));
        if let Err(e) = grid.validate() {
            error(ui, e);
        }

        ui.heading("Base");
        ui.horizontal(|ui| {
            for (noise, label) in [(true, "Noise"), (false, "Heightmap")] {
                let r = ui.selectable_label(
                    matches!(settings.draft.base, BaseSettings::Noise(_)) == noise,
                    label,
                );
                if r.clicked() {
                    settings.switch(noise);
                    edit = Some(r.id);
                }
            }
        });

        match &mut settings.draft.base {
            BaseSettings::Noise(n) => {
                ui.horizontal(|ui| {
                    for label in ["Hills", "Mountains", "Plateaus"] {
                        let r = ui.button(label);
                        if r.clicked() {
                            *n = NoiseSettings::default();
                            match label {
                                "Hills" => {
                                    n.amplitude = 60.0;
                                    n.feature_size = 500.0;
                                }
                                "Mountains" => n.ridges = 0.6,
                                _ => n.plateaus = 0.7,
                            }
                            edit = Some(r.id);
                        }
                    }
                });

                number(
                    ui,
                    "Base height (m)",
                    &mut n.base_height,
                    -1e6..=1e6,
                    1.0,
                    &mut edit,
                );
                number(
                    ui,
                    "Amplitude (m)",
                    &mut n.amplitude,
                    0.0..=4000.0,
                    1.0,
                    &mut edit,
                );
                number(
                    ui,
                    "Feature size (m)",
                    &mut n.feature_size,
                    10.0..=20000.0,
                    1.0,
                    &mut edit,
                );
                number(ui, "Octaves", &mut n.octaves, 1..=12, 1.0, &mut edit);

                for (label, v) in [
                    ("Roughness", &mut n.roughness),
                    ("Ridges", &mut n.ridges),
                    ("Plateaus", &mut n.plateaus),
                    ("Warp", &mut n.warp),
                ] {
                    number(ui, label, v, 0.0..=1.0, 0.01, &mut edit);
                }

                ui.label("Feature size controls major forms; warp bends them.").on_hover_text("Octaves add fine detail. Roughness controls its amplitude; ridges sharpen peaks and plateaus flatten tops.");
            }

            BaseSettings::Heightmap(h) => {
                let mut options = Vec::new();
                heightmaps(&state.asset_tree, &mut options);

                if let Some(path) = super::inspector::asset_picker(
                    ui,
                    "generator_heightmap",
                    h.path.as_str(),
                    &options,
                ) && [".png", ".raw", ".r16"]
                    .iter()
                    .any(|e| path.to_ascii_lowercase().ends_with(e))
                    && let Ok(path) = engine_files::VirtualPath::parse(&path)
                {
                    h.path = path;
                    edit = Some(ui.id().with("heightmap"));
                }

                number(
                    ui,
                    "Min height (m)",
                    &mut h.min_height,
                    -1e6..=1e6,
                    1.0,
                    &mut edit,
                );
                number(
                    ui,
                    "Max height (m)",
                    &mut h.max_height,
                    -1e6..=1e6,
                    1.0,
                    &mut edit,
                );
                number(ui, "Detail (m)", &mut h.detail, 0.0..=100.0, 0.1, &mut edit);

                if h.min_height >= h.max_height {
                    error(ui, "Max height must exceed min height");
                }

                if ![".png", ".raw", ".r16"]
                    .iter()
                    .any(|ext| h.path.as_str().to_ascii_lowercase().ends_with(ext))
                {
                    error(ui, "Select a PNG, RAW or R16 heightmap in Assets");
                }

                if !h.path.as_str().ends_with(".png") {
                    let size = h.raw_size.get_or_insert([257, 257]);
                    number(ui, "RAW width", &mut size[0], 2..=16384, 1.0, &mut edit);
                    number(ui, "RAW height", &mut size[1], 2..=16384, 1.0, &mut edit);
                    ui.horizontal(|ui| {
                        for (v, label) in [
                            (RawEndian::Little, "Little endian"),
                            (RawEndian::Big, "Big endian"),
                        ] {
                            let r = ui.selectable_value(&mut h.raw_endian, v, label);
                            if r.changed() {
                                edit = Some(r.id);
                            }
                        }
                    });
                }
            }
        }

        ui.heading("Erosion");
        let e = &mut settings.draft.erosion;
        let r = ui.checkbox(&mut e.enabled, "Enabled");
        if r.changed() {
            edit = Some(r.id);
        }

        for (label, v) in [
            ("Strength", &mut e.strength),
            ("Duration", &mut e.duration),
            ("Rain", &mut e.rain),
            ("Thermal", &mut e.thermal),
        ] {
            number(ui, label, v, 0.0..=1.0, 0.01, &mut edit);
        }
        number(
            ui,
            "Talus angle (°)",
            &mut e.talus_angle,
            5.0..=85.0,
            0.1,
            &mut edit,
        );

        ui.label("Thermal controls loose material sliding above the talus angle.");

        ui.heading("Layers");
        let count = settings.draft.layers.len();
        let mut action = None;

        for (i, r) in settings.draft.layers.iter_mut().enumerate() {
            ui.push_id(("layer", i), |ui| {
                ui.group(|ui| {
                    if let Some(layer) = desc.layers.iter().find(|l| l.id == r.layer) {
                        swatch(ui, state, Some(&layer.albedo));
                    }

                    let name = desc
                        .layers
                        .iter()
                        .find(|l| l.id == r.layer)
                        .map(|l| l.name.as_str())
                        .unwrap_or("Missing layer");
                    egui::ComboBox::from_id_salt("layer")
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for l in &desc.layers {
                                let response = ui.selectable_value(&mut r.layer, l.id, &l.name);
                                if response.changed() {
                                    edit = Some(response.id);
                                }
                            }
                        });

                    if !desc.layers.iter().any(|l| l.id == r.layer) {
                        error(ui, format!("Missing layer id {}", r.layer));
                    }
                    band(ui, &mut r.height, &mut r.slope, &mut edit);

                    number(
                        ui,
                        "Height falloff (m)",
                        &mut r.height_falloff,
                        0.0..=1e6,
                        0.1,
                        &mut edit,
                    );
                    number(
                        ui,
                        "Slope falloff (°)",
                        &mut r.slope_falloff,
                        0.0..=90.0,
                        0.1,
                        &mut edit,
                    );
                    number(ui, "Noise", &mut r.noise, 0.0..=1.0, 0.01, &mut edit);
                    number(ui, "Strength", &mut r.strength, 0.0..=1.0, 0.01, &mut edit);
                    buttons(ui, i, count, &mut action, &mut edit);
                });
            });
        }
        reorder(&mut settings.draft.layers, action);

        let r = ui.add_enabled(count < 8, egui::Button::new("Add layer rule"));
        if r.clicked() {
            let layer = desc
                .layers
                .iter()
                .find(|l| !settings.draft.layers.iter().any(|r| r.layer == l.id))
                .map_or(0, |l| l.id);
            settings.draft.layers.push(engine_terrain_gen::LayerRule {
                layer,
                ..Default::default()
            });
            edit = Some(r.id);
        }

        ui.heading("Foliage");
        let count = settings.draft.foliage.len();
        let mut action = None;

        for (i, r) in settings.draft.foliage.iter_mut().enumerate() {
            ui.push_id(("foliage", i), |ui| {
                ui.group(|ui| {
                    if let Some(foliage) = desc.foliage_types.iter().find(|l| l.id == r.r#type) {
                        swatch(ui, state, foliage.texture.as_deref());
                    }

                    let name = desc
                        .foliage_types
                        .iter()
                        .find(|l| l.id == r.r#type)
                        .map(|l| l.name.as_str())
                        .unwrap_or("Missing type");
                    egui::ComboBox::from_id_salt("type")
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for l in &desc.foliage_types {
                                let response = ui.selectable_value(&mut r.r#type, l.id, &l.name);
                                if response.changed() {
                                    edit = Some(response.id);
                                }
                            }
                        });

                    if !desc.foliage_types.iter().any(|l| l.id == r.r#type) {
                        error(ui, format!("Missing foliage type id {}", r.r#type));
                    }
                    band(ui, &mut r.height, &mut r.slope, &mut edit);
                    number(ui, "Density", &mut r.density, 1..=255, 1.0, &mut edit);
                    number(ui, "Coverage", &mut r.coverage, 0.0..=1.0, 0.01, &mut edit);
                    number(
                        ui,
                        "Patch size (m)",
                        &mut r.patch_size,
                        0.01..=1e6,
                        0.1,
                        &mut edit,
                    );
                    buttons(ui, i, count, &mut action, &mut edit);
                });
            });
        }
        reorder(&mut settings.draft.foliage, action);

        let r = ui.add_enabled(count < 255, egui::Button::new("Add foliage rule"));
        if r.clicked() {
            settings
                .draft
                .foliage
                .push(engine_terrain_gen::FoliageRule {
                    r#type: desc.foliage_types.first().map_or(0, |f| f.id),
                    ..Default::default()
                });
            edit = Some(r.id);
        }

        if let Err(e) = settings.draft.validate() {
            error(ui, format!("Draft only — {e}"));
        }

        if let Err(e) = settings.draft.validate_rules(&desc) {
            error(ui, format!("Draft only — {e}"));
        }

        let manager = &mut state.terrain_generate;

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
            if ui
                .add_enabled(
                    settings.draft.validate().is_ok()
                        && settings.draft.validate_rules(&desc).is_ok(),
                    egui::Button::new("Preview"),
                )
                .clicked()
            {
                manager.start_preview();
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
    };
    egui::Window::new("Terrain Generator")
        .open(&mut open)
        .default_pos(rect.min + egui::vec2(250.0, 8.0))
        .default_size([390.0, 520.0])
        .resizable(true)
        .vscroll(true)
        .show(ctx, contents);

    if before != settings.draft
        && let Some(id) = edit
        && settings.draft.validate().is_ok()
        && settings.draft.validate_rules(&desc).is_ok()
    {
        let key = format!("terrain-generator:{id:?}:{}", settings.gesture);
        if let Some(scene) = &mut state.scene {
            let after = GeneratorState::Loaded(settings.draft.clone());
            if scene
                .set_terrain_generator_by_path(&path, after.clone(), Some(&key))
                .is_ok()
            {
                settings.published = after;
            }
        }
    }
    if !ctx.input(|i| i.pointer.primary_down()) {
        settings.gesture = settings.gesture.wrapping_add(1);
    }
    state.terrain_generate.window_settings = Some(settings);
    if !open {
        state.terrain_generate.close();
    } else if cancel {
        state.terrain_generate.cancel_preview();
    }
}

fn heightmaps(entries: &[crate::assets_fs::AssetEntry], paths: &mut Vec<String>) {
    for entry in entries {
        if entry.is_dir {
            heightmaps(&entry.children, paths);
        } else if [".png", ".raw", ".r16"]
            .iter()
            .any(|ext| entry.path.to_ascii_lowercase().ends_with(ext))
        {
            paths.push(entry.path.clone());
        }
    }
}

fn swatch(ui: &mut egui::Ui, state: &mut EditorState, path: Option<&str>) {
    if let Some(path) = path
        && let Some(texture) = super::asset_inspector::texture_preview(state, path)
    {
        ui.image((texture, egui::vec2(24.0, 24.0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kind_switch_retains_both_values() {
        let mut settings = Settings::new(GeneratorState::Missing);
        if let BaseSettings::Noise(n) = &mut settings.draft.base {
            n.amplitude = 345.0;
        }
        settings.switch(false);
        if let BaseSettings::Heightmap(h) = &mut settings.draft.base {
            h.detail = 12.0;
        }
        settings.switch(true);
        assert!(matches!(&settings.draft.base,BaseSettings::Noise(n) if n.amplitude==345.0));
        settings.switch(false);
        assert!(matches!(&settings.draft.base,BaseSettings::Heightmap(h) if h.detail==12.0));
        assert_eq!(settings.published, GeneratorState::Missing);
    }
    #[test]
    fn rules_reorder_remove_and_invalid_grid_remains_draft() {
        let mut rules = vec![1, 2, 3];
        reorder(&mut rules, Some((0, 1)));
        assert_eq!(rules, [2, 1, 3]);
        reorder(&mut rules, Some((1, usize::MAX)));
        assert_eq!(rules, [2, 3]);
        let mut settings = Settings::new(GeneratorState::Missing);
        settings.draft.grid = Some(Grid {
            origin: [0, 0],
            size: [64, 64],
        });
        assert!(settings.draft.validate().is_err());
        assert!(settings.draft.to_toml().is_err());
        assert_eq!(settings.published, GeneratorState::Missing);
    }
}
