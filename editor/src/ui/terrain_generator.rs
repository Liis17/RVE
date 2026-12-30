use crate::{
    state::EditorState,
    terrain_edit::GeneratorState,
    terrain_generate::{Input, Kind, Status},
    terrain_geo_import::{Form, Target, use_geo_base, weak_erosion},
};
use engine_terrain_gen::{
    BaseSettings, ErosionSettings, GeneratorSettings, GeoBase, GeoClass, GeoSettings, Grid,
    HeightmapSettings, NoiseSettings, RawEndian,
};
#[derive(Clone, Copy, PartialEq)]
enum Base {
    Noise,
    Heightmap,
    Geo,
}
pub(crate) struct Settings {
    draft: GeneratorSettings,
    published: GeneratorState,
    noise: NoiseSettings,
    heightmap: HeightmapSettings,
    geo: GeoBase,
    gesture: u64,
}
impl Settings {
    pub(crate) fn new(published: GeneratorState) -> Self {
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
        let geo = match &draft.base {
            BaseSettings::Geo(b) => b.clone(),
            _ => GeoBase::default(),
        };
        Self {
            draft,
            published,
            noise,
            heightmap,
            geo,
            gesture: 0,
        }
    }
    fn switch(&mut self, base: Base) {
        match &self.draft.base {
            BaseSettings::Noise(n) => self.noise = n.clone(),
            BaseSettings::Heightmap(h) => self.heightmap = h.clone(),
            BaseSettings::Geo(b) => {
                self.geo = b.clone();
                if base != Base::Geo && self.draft.erosion == weak_erosion() {
                    self.draft.erosion = ErosionSettings::default();
                }
            }
        }
        match base {
            Base::Noise => self.draft.base = BaseSettings::Noise(self.noise.clone()),
            Base::Heightmap => self.draft.base = BaseSettings::Heightmap(self.heightmap.clone()),
            Base::Geo => use_geo_base(&mut self.draft, self.geo.clone()),
        }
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
        ui.allocate_ui_with_layout(
            egui::vec2(150.0, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(label);
            },
        );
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
    let desc = crate::terrain_edit::pages::header(entry.desc());
    let occupied = entry.desc().chunks.len();
    let bounds = entry.data().bounds();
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
    let mut apply = None;
    let mut import = false;
    let importing = state.terrain_geo_import.is_running();
    let rect = state.scene_view.rect.unwrap_or(ctx.content_rect());
    let window = egui::Window::new("Terrain Generator")
        .open(&mut open)
        .default_pos(rect.min + egui::vec2(250.0, 8.0))
        .default_size([390.0, (rect.height() - 60.0).max(240.0)])
        .resizable(true);
    window.show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).max_height((ui.available_height() - 115.0).max(100.0)).show(ui, |ui| {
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

        let mut grid = settings.draft.grid.unwrap_or_else(|| match bounds {
            Some((lo, hi)) => Grid {
                origin: [lo.x, lo.z],
                size: [
                    hi.x.abs_diff(lo.x).saturating_add(1),
                    hi.z.abs_diff(lo.z).saturating_add(1),
                ],
            },
            None => Grid {
                origin: [0; 2],
                size: [1; 2],
            },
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
                1..=u32::MAX,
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
        let mut resolved = settings.draft.clone();
        resolved.grid = Some(grid);
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        if let Ok(cost) = resolved.estimate(threads) {
            ui.label(format!(
                "Working memory ≈ {} MiB · version up to {} MiB",
                cost.working_bytes.div_ceil(1 << 20),
                cost.version_bytes.div_ceil(1 << 20),
            ));
            if settings.draft.grid.is_none() && cost.chunks > occupied {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "Generate All fills {} gaps and removes 0 chunks. Click Preview to start.",
                        cost.chunks - occupied,
                    ),
                );
            }
        }
        if let Err(e) = grid.validate() {
            error(ui, e);
        }

        ui.heading("Base");
        ui.horizontal(|ui| {
            let current = match settings.draft.base {
                BaseSettings::Noise(_) => Base::Noise,
                BaseSettings::Heightmap(_) => Base::Heightmap,
                BaseSettings::Geo(_) => Base::Geo,
            };
            for (base, label) in [
                (Base::Noise, "Noise"),
                (Base::Heightmap, "Heightmap"),
                (Base::Geo, "Real World"),
            ] {
                let r = ui.selectable_label(current == base, label);
                if r.clicked() {
                    settings.switch(base);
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
                files(&state.asset_tree, &[".png", ".raw", ".r16"], &mut options);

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

            BaseSettings::Geo(b) => {
                number(ui, "Detail (m)", &mut b.detail, 0.0..=100.0, 0.1, &mut edit);
                ui.label("Heights come from the real world area below.");
            }
        }

        import |= geo_area(ui, &state.asset_tree, &mut settings.draft, importing, &mut edit);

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

        let has_area = settings.draft.geo.is_some();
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
                    if areas(ui, has_area, &mut r.areas, &mut r.exclude_areas, &mut edit) {
                        number(
                            ui,
                            "Area falloff (m)",
                            &mut r.area_falloff,
                            0.0..=64.0,
                            0.1,
                            &mut edit,
                        );
                    }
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
                    areas(ui, has_area, &mut r.areas, &mut r.exclude_areas, &mut edit);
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
            });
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
                    !matches!(published, GeneratorState::Invalid(_)) && settings.draft.validate().is_ok()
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

            Status::PreviewReady {
                exact,
                steep_vertices,
            } => {
                ui.label(if *exact { "Exact" } else { "Draft" });
                if *steep_vertices > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        crate::terrain_generate::steep_warning(*steep_vertices),
                    );
                }
            }

            Status::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }

            _ => {
                ui.label("Preview pending");
            }
        }

        let valid = !matches!(published, GeneratorState::Invalid(_))
            && settings.draft.validate().is_ok() && settings.draft.validate_rules(&desc).is_ok();
        ui.horizontal(|ui| {
            let can_apply_layers = occupied > 0 && !settings.draft.layers.is_empty();
            let can_apply_foliage = occupied > 0 && !settings.draft.foliage.is_empty();
            for (kind, label, useful) in [
                (Kind::Generate, "Generate All", true),
                (Kind::Layers, "Apply Layers", can_apply_layers),
                (Kind::Foliage, "Apply Foliage", can_apply_foliage),
            ] {
                let reason = if importing {
                    "Wait for the real-world import to finish."
                } else {
                    "Valid settings and at least one rule are required for partial application."
                };
                if ui.add_enabled(valid && useful && !importing, egui::Button::new(label))
                    .on_disabled_hover_text(reason)
                    .clicked()
                {
                    apply = Some(kind);
                }
            }
        });
        if let Some(entry) = state.scene.as_mut().and_then(|s| s.terrains_mut().iter_mut().find(|e| e.slot() == slot))
            && let Some(message) = entry.render_error().map(str::to_owned) {
                error(ui, message);
                if ui.button("Retry").clicked() { entry.retry_render(); }
        }
        });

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
    if let Some(kind) = apply {
        state.terrain_generate.confirmation = Some(kind);
        state.terrain_generate.confirmation_cost = None;
    }
    if import {
        let scene = state.scene.as_ref().unwrap();
        let form = &mut state.terrain_geo_import.form;
        if form
            .as_ref()
            .is_none_or(|form| form.target != Target::new(scene, slot))
        {
            match Form::new(scene, slot) {
                Ok(new) => *form = Some(new),
                Err(message) => state.log.error(message),
            }
        }
    }
    if !open {
        state.terrain_generate.close();
    } else if cancel {
        state.terrain_generate.cancel_preview();
    }
}

/// Placement of a `.rvegeo` area and roads. Returns true when Import… is clicked.
fn geo_area(
    ui: &mut egui::Ui,
    tree: &[crate::assets_fs::AssetEntry],
    draft: &mut GeneratorSettings,
    importing: bool,
    edit: &mut Option<egui::Id>,
) -> bool {
    ui.heading("Real World Area");
    let mut import = false;
    ui.horizontal(|ui| {
        let mut options = Vec::new();
        files(tree, &[".rvegeo"], &mut options);
        let current = draft.geo.as_ref().map_or("None", |geo| geo.path.as_str());
        if let Some(path) = super::inspector::asset_picker(ui, "generator_geo", current, &options)
            && crate::assets_fs::is_geo_area(&path)
            && let Ok(path) = engine_files::VirtualPath::parse(&path)
        {
            match &mut draft.geo {
                Some(geo) => geo.path = path,
                None => draft.geo = Some(Box::new(GeoSettings::new(path))),
            }
            *edit = Some(ui.id().with("geo"));
        }
        import = ui
            .add_enabled(!importing, egui::Button::new("Import…"))
            .clicked();
    });
    let is_base = matches!(draft.base, BaseSettings::Geo(_));
    let Some(geo) = &mut draft.geo else {
        if is_base {
            error(ui, "Import an area or select a .rvegeo file");
        } else {
            ui.label("Import real heights and OpenStreetMap objects, or select a .rvegeo file.");
        }
        return import;
    };

    number(ui, "Scale", &mut geo.scale, 0.01..=10.0, 0.01, edit);
    let mut height_scale = geo.height_scale.unwrap_or(geo.scale);
    let shown = height_scale;
    ui.horizontal(|ui| {
        number(
            ui,
            "Height scale",
            &mut height_scale,
            0.01..=10.0,
            0.01,
            edit,
        );
        if height_scale != shown {
            geo.height_scale = Some(height_scale);
        }
        if geo.height_scale.is_none() {
            ui.weak("same as Scale");
        } else {
            let r = ui.button("Follow Scale");
            if r.clicked() {
                geo.height_scale = None;
                *edit = Some(r.id);
            }
        }
    });
    number(
        ui,
        "Base height (m)",
        &mut geo.base_height,
        -1e6..=1e6,
        1.0,
        edit,
    );
    for (axis, label) in ["Offset X (m)", "Offset Z (m)"].iter().enumerate() {
        number(
            ui,
            label,
            &mut geo.offset[axis],
            -100_000.0..=100_000.0,
            1.0,
            edit,
        );
    }
    ui.label("Base height and offset are real metres.").on_hover_text("Base height is the real height placed at Y = 0. Offset is the point of the area, east and south of its center, placed at the terrain origin.");

    let roads = &mut geo.roads;
    let r = ui.checkbox(&mut roads.enabled, "Grade roads");
    if r.changed() {
        *edit = Some(r.id);
    }
    number(
        ui,
        "Road width scale",
        &mut roads.width_scale,
        0.25..=4.0,
        0.01,
        edit,
    );
    number(
        ui,
        "Road smoothing (m)",
        &mut roads.smoothing,
        0.0..=500.0,
        1.0,
        edit,
    );
    number(
        ui,
        "Roadside slope (°)",
        &mut roads.slope,
        10.0..=60.0,
        0.1,
        edit,
    );
    number(
        ui,
        "Roadside reach (m)",
        &mut roads.reach,
        0.0..=128.0,
        1.0,
        edit,
    );
    let r = ui
        .add_enabled(!is_base, egui::Button::new("Remove Area"))
        .on_disabled_hover_text("Choose another base first.");
    if r.clicked() {
        draft.geo = None;
        *edit = Some(r.id);
    }
    import
}

/// Class lists of a rule; shown when there is an area or they are not empty.
fn areas(
    ui: &mut egui::Ui,
    has_area: bool,
    inside: &mut Vec<GeoClass>,
    except: &mut Vec<GeoClass>,
    edit: &mut Option<egui::Id>,
) -> bool {
    if !has_area && inside.is_empty() && except.is_empty() {
        return false;
    }
    for (label, empty, list) in [
        ("Inside", "everywhere", inside),
        ("Except", "nothing", except),
    ] {
        let names = if list.is_empty() {
            empty.to_owned()
        } else {
            let names: Vec<_> = list.iter().map(|class| format!("{class:?}")).collect();
            names.join(", ")
        };
        egui::CollapsingHeader::new(format!("{label}: {names}"))
            .id_salt(label)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for class in GeoClass::ALL {
                        let mut on = list.contains(&class);
                        let r = ui.checkbox(&mut on, format!("{class:?}"));
                        if r.changed() {
                            if on {
                                list.push(class);
                                list.sort();
                            } else {
                                list.retain(|v| *v != class);
                            }
                            *edit = Some(r.id);
                        }
                    }
                });
            });
    }
    true
}

fn files(entries: &[crate::assets_fs::AssetEntry], extensions: &[&str], paths: &mut Vec<String>) {
    for entry in entries {
        if entry.is_dir {
            files(&entry.children, extensions, paths);
        } else if extensions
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

pub(crate) fn modal(ctx: &egui::Context, state: &mut EditorState) {
    if let Some(kind) = state.terrain_generate.confirmation {
        let input = state
            .terrain_generate
            .window_slot()
            .ok_or_else(|| "Terrain window closed".to_owned())
            .and_then(|slot| {
                Input::for_action(
                    state.scene.as_ref().ok_or("No scene")?,
                    slot,
                    state
                        .project
                        .as_ref()
                        .ok_or("No project")?
                        .assets_dir
                        .root()
                        .to_owned(),
                    kind,
                )
            });
        // Read the PNG header once per confirmation. The worker repeats the
        // preflight before applying, including when inputs changed meanwhile.
        let cost = input.as_ref().ok().map(|input| {
            state
                .terrain_generate
                .confirmation_cost
                .get_or_insert_with(|| input.requirements(kind))
                .clone()
        });
        let ready = matches!(cost, Some(Ok(_)));
        let mut confirm = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("terrain_confirm")).show(ctx, |ui| {
            ui.set_width(410.0);
            ui.heading("Apply terrain generator?");
            match &input {
                Ok(input) => {
                    let summary = input.summary(kind);
                    if kind == Kind::Generate {
                        ui.label(format!(
                            "Overwrite {} chunks, create {}, remove {}.",
                            summary.overwritten, summary.created, summary.removed
                        ));
                    } else {
                        ui.label(format!(
                            "Replace {} in {} chunks. Other terrain data stays unchanged.",
                            if kind == Kind::Layers {
                                "layer weights"
                            } else {
                                "foliage"
                            },
                            summary.overwritten
                        ));
                    }
                    match cost.expect("valid generator input has an estimate") {
                        Ok((working, staging)) => {
                            ui.label(format!(
                                "Estimated working memory {} MiB. Allow up to {} MiB of free space for snapshots and Save.",
                                working.div_ceil(1 << 20),
                                staging.div_ceil(1 << 20),
                            ));
                        }
                        Err(message) => error(ui, message),
                    }
                    ui.label(
                        "Brush edits in the replaced data will be overwritten. Undo restores them.",
                    );
                }
                Err(message) => error(ui, message),
            }
            ui.horizontal(|ui| {
                let label = match kind {
                    Kind::Generate => "Generate",
                    Kind::Layers => "Apply Layers",
                    Kind::Foliage => "Apply Foliage",
                    Kind::RemoveLayer(_) | Kind::RemoveFoliage(_) => "Remove",
                };
                confirm = ui
                    .add_enabled(ready, egui::Button::new(label))
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        cancel |= ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if cancel {
            state.terrain_generate.confirmation = None;
        }
        if confirm && !cancel {
            state.terrain_generate.confirmation = None;
            if let Ok(input) = input
                && let Err(message) =
                    state
                        .terrain_generate
                        .start(state.scene.as_mut().unwrap(), input, kind)
            {
                state.terrain_generate.report_error(message.clone());
                state.log.error(message);
            }
        }
    } else if state.terrain_generate.modal_slot.is_some() {
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("terrain_progress")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Updating terrain");
            match state.terrain_generate.status() {
                Status::Done(_) => {
                    ui.label("Uploading");
                    if let Some((uploaded, total, waiting)) = state.terrain_generate.upload_progress
                    {
                        ui.label(if waiting {
                            "Waiting for GPU memory".to_owned()
                        } else {
                            format!("{uploaded} / {total} chunks")
                        });
                        ui.add(
                            egui::ProgressBar::new(uploaded as f32 / total.max(1) as f32)
                                .show_percentage(),
                        );
                    } else {
                        ui.spinner();
                    }
                }
                Status::Running {
                    stage, fraction, ..
                } => {
                    ui.label(match *stage {
                        "prepare" => "Preparing terrain",
                        "draft" => "Calculating draft relief",
                        "coarse" => "Calculating large terrain forms",
                        "tile" => "Calculating detailed relief",
                        "roads" => "Grading roads",
                        "chunks" | "cached chunks" => "Building terrain chunks",
                        "snapshots" => "Preparing Undo snapshots",
                        "layers" => "Applying layer weights",
                        "foliage" => "Applying foliage",
                        stage => stage,
                    });
                    ui.add(egui::ProgressBar::new(*fraction).show_percentage());
                    cancel = ui.button("Cancel").clicked();
                }
                _ => {
                    ui.label("Finishing calculation");
                    cancel = ui.button("Cancel").clicked();
                }
            }
        });
        if cancel {
            state.terrain_generate.cancel();
        }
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
        settings.switch(Base::Heightmap);
        if let BaseSettings::Heightmap(h) = &mut settings.draft.base {
            h.detail = 12.0;
        }
        settings.switch(Base::Noise);
        assert!(matches!(&settings.draft.base,BaseSettings::Noise(n) if n.amplitude==345.0));
        settings.switch(Base::Heightmap);
        assert!(matches!(&settings.draft.base,BaseSettings::Heightmap(h) if h.detail==12.0));
        assert_eq!(settings.published, GeneratorState::Missing);
        settings.switch(Base::Geo);
        assert_eq!(settings.draft.erosion, weak_erosion());
        if let BaseSettings::Geo(b) = &mut settings.draft.base {
            b.detail = 3.0;
        }
        settings.switch(Base::Noise);
        assert_eq!(settings.draft.erosion, ErosionSettings::default());
        settings.draft.erosion.rain = 0.9;
        let custom = settings.draft.erosion.clone();
        settings.switch(Base::Geo);
        assert!(matches!(&settings.draft.base, BaseSettings::Geo(b) if b.detail == 3.0));
        assert_eq!(settings.draft.erosion, custom);
        settings.switch(Base::Noise);
        assert_eq!(settings.draft.erosion, custom);
    }
    #[test]
    fn window_keeps_loaded_settings() {
        keeps(
            "[geo]\npath='a.rvegeo'\nscale=0.5\n[base]\nkind='geo'\ndetail=2.0\n\
             [[layers]]\nareas=['forest']\n[[foliage]]\nexclude_areas=['road']",
        );
        // Written before geo areas existed.
        let old = "seed = 7\n\n[grid]\norigin = [-1, 0]\nsize = [2, 1]\n\n[base]\n\
                   kind = \"heightmap\"\npath = \"height.png\"\nmin_height = 0.0\n\
                   max_height = 80.0\n\n[erosion]\nrain = 0.7\n\n[[layers]]\nnoise = 0.2\n\n\
                   [[foliage]]\ndensity = 9\n";
        let saved = keeps(old).to_toml().unwrap();
        assert_eq!(
            saved.parse::<toml::Table>().unwrap(),
            old.parse::<toml::Table>().unwrap()
        );
    }
    fn keeps(text: &str) -> GeneratorSettings {
        let settings = GeneratorSettings::from_toml(text).unwrap();
        let mut scene = crate::scene_edit::EditorScene::new_untitled().unwrap();
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0, "Ground", "a.png",
        )]);
        desc.foliage_types = vec![engine_terrain::TerrainFoliageType::new(0, "Grass")];
        let slot = scene
            .terrains_mut()
            .add_loaded(
                "Terrain.rveterrain".into(),
                engine_terrain::Terrain::new(desc).unwrap(),
            )
            .unwrap();
        let loaded = GeneratorState::Loaded(settings);
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", loaded.clone(), None)
            .unwrap();
        let mut state = EditorState::new(None);
        state.scene = Some(scene);
        state.terrain_generate.open(slot);
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| show(ui.ctx(), &mut state));
            output.textures_delta.clear();
        }
        let terrains = state.scene.as_ref().unwrap().terrains();
        assert_eq!(terrains.by_slot(slot).unwrap().generator(), &loaded);
        let window = state.terrain_generate.window_settings.as_ref().unwrap();
        assert_eq!(window.draft, loaded.settings().unwrap());
        window.draft.clone()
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
        settings.draft.validate().unwrap();
        assert!(settings.draft.to_toml().is_ok());
        settings.draft.grid.as_mut().unwrap().origin[0] = i32::MAX;
        assert!(settings.draft.validate().is_err());
        assert!(settings.draft.to_toml().is_err());
        assert_eq!(settings.published, GeneratorState::Missing);
    }
}
