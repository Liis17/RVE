//! Окно «Tree Generator»: живое превью дерева `.rvetree` слева, параметры справа.

use super::asset_inspector::texture_field;
use super::material_preview::orbit_preview;
use crate::state::EditorState;
use crate::tree_edit::{self, TreeDocument, TreePreview};
use egui::{Key, KeyboardShortcut, Modifiers};
use engine_tree::{
    Branches, FoliageLayout, LeafShape, TreeAsset, TreeStyle, Trunk, limits, presets,
};
use std::ops::RangeInclusive;

const LABEL_WIDTH: f32 = 104.0;
/// Верхняя граница ползунка ветра превью, м/с.
const MAX_PREVIEW_WIND: f32 = 25.0;

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(mut document) = state.tree_document.take() else {
        ui.label("Double-click a .rvetree asset or create a Tree in Project.");
        return;
    };
    let embedded = state.viewing_tree();
    let action = egui::Panel::bottom("tree_editor_status")
        .show(ui, |ui| status(ui, state, &document))
        .inner;
    conflict_bar(ui, &mut document);
    if !embedded {
        egui::Panel::right("tree_editor_parameters")
            .resizable(true)
            .default_size(330.0)
            .size_range(260.0..=520.0)
            .show(ui, |ui| edit_parameters(ui, state, &mut document));
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| preview(ui, &mut state.tree_preview));
    let path = document.path.clone();
    match action {
        Some(BarAction::Revert) => document.revert(),
        Some(BarAction::Undo) => document.undo(),
        Some(BarAction::Redo) => document.redo(),
        Some(BarAction::Save | BarAction::Place) | None => {}
    }
    state.tree_document = Some(document);
    match action {
        // Ошибка сохранения остаётся в документе и видна в нижней строке окна.
        Some(BarAction::Save) => drop(tree_edit::save(state)),
        Some(BarAction::Place) => {
            let position = crate::viewport::placement::scene_position(state.camera.target);
            state.create_from_asset(&path, None, position);
            if let Some(id) = state.pending_frame.clone() {
                state.name_new_object(id);
            }
        }
        _ => {}
    }
}

pub(super) fn inspector(ui: &mut egui::Ui, state: &mut EditorState) {
    if let Some(mut document) = state.tree_document.take() {
        edit_parameters(ui, state, &mut document);
        state.tree_document = Some(document);
    }
}

fn edit_parameters(ui: &mut egui::Ui, state: &mut EditorState, document: &mut TreeDocument) {
    use crate::asset_viewer::Selection;
    let before = document.tree.clone();
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let tree = &mut document.tree;
            match state.viewer.as_ref().map(|v| v.selection) {
                Some(Selection::Trunk) => trunk(ui, &mut tree.trunk),
                Some(Selection::Branches) => {
                    branches(ui, tree.trunk.height == 0.0, &mut tree.branches)
                }
                Some(Selection::Foliage) => foliage(ui, tree),
                Some(Selection::Bark) => bark(ui, state, tree),
                Some(Selection::Leaves) => leaves(ui, state, tree),
                _ => parameters(ui, state, &document.path, tree),
            }
        });
    // Удержание кнопки мыши и ввод числа — один жест: их правки отменяются вместе.
    let editing =
        ui.input(|input| input.pointer.any_down()) || ui.ctx().egui_wants_keyboard_input();
    document.track(before, editing);
}

#[derive(Clone, Copy)]
enum BarAction {
    Save,
    Revert,
    Undo,
    Redo,
    Place,
}

fn status(ui: &mut egui::Ui, state: &EditorState, document: &TreeDocument) -> Option<BarAction> {
    let mut action = None;
    ui.add_space(2.0);
    if let Some(error) = document
        .error
        .as_ref()
        .or(state.tree_preview.error.as_ref())
    {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    if document.missing {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "The file was deleted. Save creates it again.",
        );
    }
    ui.horizontal_wrapped(|ui| {
        let dirty = document.is_dirty();
        let can_save = dirty || document.missing;
        let can_place =
            !state.viewing_tree() && !can_save && !state.is_playing() && state.scene.is_some();
        let mut button = |ui: &mut egui::Ui, enabled, label, tooltip, value| {
            if ui
                .add_enabled(enabled, egui::Button::new(label))
                .on_hover_text(tooltip)
                .on_disabled_hover_text(tooltip)
                .clicked()
            {
                action = Some(value);
            }
        };
        button(
            ui,
            can_save,
            "Save",
            "Write the file and update its trees in the scene (Ctrl+S)",
            BarAction::Save,
        );
        button(
            ui,
            dirty,
            "Revert",
            "Return to the saved parameters",
            BarAction::Revert,
        );
        button(ui, document.can_undo(), "Undo", "Ctrl+Z", BarAction::Undo);
        button(ui, document.can_redo(), "Redo", "Ctrl+Y", BarAction::Redo);
        ui.separator();
        button(
            ui,
            can_place,
            "Place in Scene",
            "Add an object with this tree at the center of the Scene view. Save the tree first.",
            BarAction::Place,
        );
        ui.separator();
        if let Some(built) = &state.tree_preview.built {
            ui.label(format!(
                "{} triangles · {} vertices · {:.0} ms",
                built.triangles,
                built.vertices,
                built.time.as_secs_f64() * 1000.0
            ));
        }
        if state.tree_preview.is_building() {
            ui.weak("Generating…");
        }
    });
    ui.add_space(2.0);
    action
}

fn conflict_bar(ui: &mut egui::Ui, document: &mut TreeDocument) {
    if document.conflict.is_none() {
        return;
    }
    egui::Panel::top("tree_editor_conflict").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.colored_label(ui.visuals().warn_fg_color, "File changed externally");
            if ui.button("Reload from disk").clicked()
                && let Some(text) = document.conflict.take()
            {
                document.reload(text);
            }
            if ui.button("Keep edits").clicked() {
                document.keep_edits();
            }
        });
    });
}

fn preview(ui: &mut egui::Ui, preview: &mut TreePreview) {
    ui.horizontal_wrapped(|ui| {
        ui.add_space(4.0);
        for (label, speed) in [("Calm", 0.0), ("Breeze", 4.0), ("Strong", 12.0)] {
            if ui
                .selectable_label(preview.wind_strength == speed && preview.wind, label)
                .clicked()
            {
                preview.wind = true;
                preview.wind_strength = speed;
            }
        }
        ui.checkbox(&mut preview.wind, "Strength")
            .on_hover_text("Only for this preview: the scene uses its own Scene → Wind");
        ui.add_enabled(
            preview.wind,
            egui::Slider::new(&mut preview.wind_strength, 0.0..=MAX_PREVIEW_WIND).suffix(" m/s"),
        );
        if ui
            .button("Fit")
            .on_hover_text("Show the whole tree (double-click the preview)")
            .clicked()
        {
            preview.fit = true;
        }
    });
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
    let pixels_per_point = ui.ctx().pixels_per_point();
    preview.view.visible = rect.width() >= 1.0 && rect.height() >= 1.0;
    preview.view.size =
        [rect.width(), rect.height()].map(|side| (side * pixels_per_point).round().max(0.0) as u32);
    if let (Some(texture), true) = (preview.texture, preview.built.is_some()) {
        ui.painter().image(
            texture,
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    } else {
        let text = if preview.error.is_some() {
            "The tree cannot be generated"
        } else {
            "Generating…"
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(14.0),
            ui.visuals().weak_text_color(),
        );
    }
    if response.dragged() {
        (preview.yaw, preview.pitch) =
            orbit_preview(preview.yaw, preview.pitch, response.drag_delta());
        // Камера не опускается под землю.
        preview.pitch = preview.pitch.max(-0.05);
        ui.ctx().request_repaint();
    }
    if response.double_clicked() {
        preview.fit = true;
        ui.ctx().request_repaint();
    }
    if response.contains_pointer() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if scroll != 0.0 {
            preview.zoom = (preview.zoom * (-scroll * 0.002).exp()).clamp(0.15, 4.0);
            ui.ctx().request_repaint();
        }
    }
}

fn parameters(ui: &mut egui::Ui, state: &mut EditorState, path: &str, tree: &mut TreeAsset) {
    ui.strong(path);
    ui.add_space(4.0);
    row(ui, "Preset", "Replaces every parameter", |ui| {
        let current = presets()
            .iter()
            .find(|preset| preset.tree == *tree)
            .map(|preset| preset.name);
        egui::ComboBox::from_id_salt("tree_preset")
            .selected_text(current.map_or("Custom", preset_label))
            .show_ui(ui, |ui| {
                for preset in presets() {
                    let selected = current == Some(preset.name);
                    if ui
                        .selectable_label(selected, preset_label(preset.name))
                        .clicked()
                    {
                        *tree = preset.tree.clone();
                        state.tree_preview.fit = true;
                    }
                }
            });
    });
    row(
        ui,
        "Style",
        "Realistic: a smooth mesh and high-resolution textures. PS1: few polygons and pixel \
         textures; PS1 presets also use larger leaf cards.",
        |ui| {
            ui.selectable_value(&mut tree.style, TreeStyle::Realistic, "Realistic");
            ui.selectable_value(&mut tree.style, TreeStyle::Ps1, "PS1");
        },
    );
    row(
        ui,
        "Seed",
        "Another seed is another tree of the same kind",
        |ui| {
            ui.add(egui::DragValue::new(&mut tree.seed));
            if ui.button("Randomize").clicked() {
                tree.seed = next_seed(tree.seed);
            }
        },
    );
    section(ui, "Trunk", |ui| trunk(ui, &mut tree.trunk));
    section(ui, "Branches", |ui| {
        branches(ui, tree.trunk.height == 0.0, &mut tree.branches);
    });
    section(ui, "Foliage", |ui| foliage(ui, tree));
    section(ui, "Bark", |ui| bark(ui, state, tree));
    section(ui, "Leaves", |ui| leaves(ui, state, tree));
    section(ui, "Falling leaves", |ui| {
        let leaves = &mut tree.leaves;
        ui.checkbox(&mut leaves.falling, "Falling leaves");
        slider(
            ui,
            "Rate",
            "Cards per second per tree",
            &mut leaves.fall_rate,
            limits::FALL_RATE,
        );
        slider(
            ui,
            "Lifetime",
            "Seconds",
            &mut leaves.lifetime,
            limits::LEAF_LIFETIME,
        );
        ui.checkbox(&mut leaves.collisions, "Collisions");
    });
    section(ui, "Wind", |ui| {
        slider(
            ui,
            "Sway",
            "How far the trunk and branches bend",
            &mut tree.wind.sway,
            limits::UNIT,
        );
        slider(
            ui,
            "Flutter",
            "How much single leaves tremble",
            &mut tree.wind.flutter,
            limits::UNIT,
        );
    });
}

fn trunk(ui: &mut egui::Ui, trunk: &mut Trunk) {
    let mut present = trunk.height > 0.0;
    row(
        ui,
        "Has Trunk",
        "Without a trunk branches grow from the ground: a bush",
        |ui| {
            if ui.checkbox(&mut present, "").changed() {
                trunk.height = if present {
                    Trunk::default().height
                } else {
                    0.0
                };
            }
        },
    );
    if present {
        log_slider(
            ui,
            "Height",
            "Meters",
            &mut trunk.height,
            limits::TRUNK_MIN_HEIGHT..=*limits::TRUNK_HEIGHT.end(),
        );
    }
    log_slider(
        ui,
        "Radius",
        "Meters, at the base. In a bush it is the reference radius of the branches.",
        &mut trunk.radius,
        limits::TRUNK_RADIUS,
    );
    slider(
        ui,
        "Taper",
        "Part of the radius that the trunk and branches lose towards the tip",
        &mut trunk.taper,
        limits::TRUNK_TAPER,
    );
    if present {
        slider(
            ui,
            "Bend",
            "Curvature of the trunk",
            &mut trunk.bend,
            limits::TRUNK_BEND,
        );
        slider(
            ui,
            "Flare",
            "Widening at the root, in trunk radii",
            &mut trunk.flare,
            limits::TRUNK_FLARE,
        );
    }
}

fn branches(ui: &mut egui::Ui, bush: bool, branches: &mut Vec<Branches>) {
    let mut removed = None;
    for (level, branch) in branches.iter_mut().enumerate() {
        ui.push_id(level, |ui| {
            ui.horizontal(|ui| {
                ui.strong(format!("Level {}", level + 1));
                if ui
                    .small_button("Remove")
                    .on_hover_text("Remove this branch level")
                    .clicked()
                {
                    removed = Some(level);
                }
            });
            branch_fields(ui, bush && level == 0, branch);
        });
        ui.separator();
    }
    if let Some(level) = removed {
        branches.remove(level);
    }
    if ui
        .add_enabled(
            branches.len() < limits::BRANCH_LEVELS,
            egui::Button::new("Add Level"),
        )
        .on_hover_text("New branches grow from the previous level")
        .on_disabled_hover_text(format!("At most {} levels", limits::BRANCH_LEVELS))
        .clicked()
    {
        branches.push(Branches::default());
    }
}

/// `from_ground` — первый уровень куста: участка родителя у него нет, а длина задана в метрах.
fn branch_fields(ui: &mut egui::Ui, from_ground: bool, branch: &mut Branches) {
    row(ui, "Count", "Branches on every parent", |ui| {
        ui.add(egui::Slider::new(&mut branch.count, limits::BRANCH_COUNT).logarithmic(true));
    });
    if !from_ground {
        slider(
            ui,
            "Start",
            "Where branches begin, as a part of the parent length",
            &mut branch.start,
            limits::BRANCH_POSITION,
        );
        // Формат не допускает начала участка за его концом: двигается и вторая граница.
        branch.end = branch.end.max(branch.start);
        slider(
            ui,
            "End",
            "Where branches stop, as a part of the parent length",
            &mut branch.end,
            limits::BRANCH_POSITION,
        );
        branch.start = branch.start.min(branch.end);
    }
    log_slider(
        ui,
        "Length",
        if from_ground {
            "Meters"
        } else {
            "Part of the parent length"
        },
        &mut branch.length,
        limits::BRANCH_LENGTH,
    );
    slider(
        ui,
        "Tip Length",
        "Length multiplier of the last branch: below 1 makes a cone, as in a pine",
        &mut branch.tip_length,
        limits::BRANCH_TIP_LENGTH,
    );
    slider(
        ui,
        "Radius",
        "Part of the parent radius at the joint",
        &mut branch.radius,
        limits::BRANCH_RADIUS,
    );
    slider(
        ui,
        "Angle",
        "Degrees from the parent direction",
        &mut branch.angle,
        limits::BRANCH_ANGLE,
    );
    slider(
        ui,
        "Upturn",
        "Above 0 branches turn up, below 0 they hang",
        &mut branch.upturn,
        limits::BRANCH_UPTURN,
    );
    slider(
        ui,
        "Bend",
        "Random curvature",
        &mut branch.bend,
        limits::BRANCH_BEND,
    );
}

fn foliage(ui: &mut egui::Ui, tree: &mut TreeAsset) {
    let foliage = &mut tree.foliage;
    row(
        ui,
        "Layout",
        "Clusters: round caps on branch tips. Branches: leaves along the last branches.",
        |ui| {
            ui.selectable_value(&mut foliage.layout, FoliageLayout::Clusters, "Clusters");
            ui.selectable_value(&mut foliage.layout, FoliageLayout::Branches, "Branches");
        },
    );
    slider(
        ui,
        "Density",
        "Layers of leaves; 0 is a bare tree",
        &mut foliage.density,
        limits::FOLIAGE_DENSITY,
    );
    log_slider(
        ui,
        "Leaf Size",
        "Length of one leaf card, meters",
        &mut foliage.leaf_size,
        limits::LEAF_SIZE,
    );
    slider(
        ui,
        "Size Variation",
        "Random difference between leaf sizes",
        &mut foliage.size_variation,
        limits::SIZE_VARIATION,
    );
    slider(
        ui,
        "Tilt",
        "Degrees between a leaf and the cap surface or the branch",
        &mut foliage.tilt,
        limits::LEAF_TILT,
    );
    match foliage.layout {
        FoliageLayout::Clusters => {
            log_slider(
                ui,
                "Cap Radius",
                "Meters",
                &mut foliage.cluster_radius,
                limits::CLUSTER_RADIUS,
            );
            slider(
                ui,
                "Cap Flatten",
                "Vertical flattening of the caps",
                &mut foliage.cluster_flatten,
                limits::CLUSTER_FLATTEN,
            );
        }
        FoliageLayout::Branches => slider(
            ui,
            "Bare Part",
            "Part of the branch without leaves, from its base",
            &mut foliage.start,
            limits::FOLIAGE_START,
        ),
    }
}

fn bark(ui: &mut egui::Ui, state: &mut EditorState, tree: &mut TreeAsset) {
    let bark = &mut tree.bark;
    color(ui, "Color", "Multiplies the texture", &mut bark.color);
    slider(
        ui,
        "Roughness",
        "0 is polished, 1 is matte",
        &mut bark.roughness,
        limits::UNIT,
    );
    log_slider(
        ui,
        "Tile Size",
        "Meters covered by one texture repeat",
        &mut bark.tile_size,
        limits::TILE_SIZE,
    );
    texture(
        ui,
        state,
        "Texture",
        "PNG instead of the generated bark; it must tile",
        ("bark", &mut bark.texture),
    );
    texture(
        ui,
        state,
        "Normal Map",
        "Tangent-space PNG. A custom texture without a normal map gives smooth bark.",
        ("bark-normal", &mut bark.normal_texture),
    );
}

fn leaves(ui: &mut egui::Ui, state: &mut EditorState, tree: &mut TreeAsset) {
    let leaves = &mut tree.leaves;
    texture(
        ui,
        state,
        "Texture",
        "PNG with alpha: one card, base at the bottom, tip at the top",
        ("leaves", &mut leaves.texture),
    );
    // Своя текстура сама задаёт рисунок карточки.
    ui.add_enabled_ui(leaves.texture.is_none(), |ui| {
        row(
            ui,
            "Texture Color",
            "sRGB baked into the generated atlas",
            |ui| {
                ui.color_edit_button_srgb(&mut leaves.texture_color);
            },
        );
        ui.horizontal(|ui| {
            for (label, rgb) in [("Green", [118, 186, 62]), ("Autumn", [244, 124, 32])] {
                if ui.button(label).clicked() {
                    leaves.texture_color = rgb;
                    leaves.color_light = [1.0; 3];
                    leaves.color_dark = [0.42; 3];
                }
            }
        });
        row(ui, "Shape", "Outline of a generated leaf", |ui| {
            egui::ComboBox::from_id_salt("tree_leaf_shape")
                .selected_text(shape_label(leaves.shape))
                .show_ui(ui, |ui| {
                    for shape in [
                        LeafShape::Round,
                        LeafShape::Oval,
                        LeafShape::Pointed,
                        LeafShape::Needle,
                    ] {
                        ui.selectable_value(&mut leaves.shape, shape, shape_label(shape));
                    }
                });
        });
        row(
            ui,
            "Per Card",
            "1 draws one leaf on a card, more draw a twig or a bunch",
            |ui| {
                ui.add(egui::Slider::new(
                    &mut leaves.per_card,
                    limits::LEAVES_PER_CARD,
                ));
            },
        );
        slider(
            ui,
            "Outline",
            "Dark edge around every leaf",
            &mut leaves.outline,
            limits::UNIT,
        );
    });
    color(
        ui,
        "Light Color",
        "Upper and outer leaves; multiplies the texture",
        &mut leaves.color_light,
    );
    color(
        ui,
        "Dark Color",
        "Lower and inner leaves; multiplies the texture",
        &mut leaves.color_dark,
    );
    slider(
        ui,
        "Color Variation",
        "Random difference between leaves",
        &mut leaves.color_variation,
        limits::UNIT,
    );
    slider(
        ui,
        "Translucency",
        "How much light passes through the leaves",
        &mut leaves.translucency,
        limits::UNIT,
    );
    slider(
        ui,
        "Alpha Cutoff",
        "Texture alpha below this value is cut out",
        &mut leaves.alpha_cutoff,
        limits::ALPHA_CUTOFF,
    );
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, body);
}

fn row(ui: &mut egui::Ui, label: &str, tooltip: &str, body: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        let size = egui::vec2(LABEL_WIDTH, ui.spacing().interact_size.y);
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(size, layout, |ui| {
            ui.set_min_width(LABEL_WIDTH);
            ui.label(label).on_hover_text(tooltip);
        });
        // Справа от ползунка остаётся место для числа.
        ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(60.0);
        body(ui);
    });
}

fn slider(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
) {
    row(ui, label, tooltip, |ui| {
        drag(ui, value, |value| egui::Slider::new(value, range));
    });
}

/// Ползунок для величин, у которых важны и сантиметры, и десятки метров.
fn log_slider(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
) {
    row(ui, label, tooltip, |ui| {
        drag(ui, value, |value| {
            egui::Slider::new(value, range).logarithmic(true)
        });
    });
}

/// Ползунок округляет число и без правки: файл с точным значением оказался бы изменённым.
fn drag(
    ui: &mut egui::Ui,
    value: &mut f32,
    slider: impl for<'a> FnOnce(&'a mut f32) -> egui::Slider<'a>,
) {
    let mut edited = *value;
    if ui.add(slider(&mut edited).max_decimals(3)).changed() {
        *value = edited;
    }
}

fn color(ui: &mut egui::Ui, label: &str, tooltip: &str, value: &mut [f32; 3]) {
    row(ui, label, tooltip, |ui| {
        // Кнопка пересчитывает цвет через HSV в каждом кадре и сдвигает его без правки.
        let mut edited = *value;
        if ui.color_edit_button_rgb(&mut edited).changed() {
            *value = edited;
        }
    });
}

fn texture(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    label: &str,
    tooltip: &str,
    (salt, value): (&str, &mut Option<String>),
) {
    row(ui, label, tooltip, |ui| {
        let current = value
            .as_deref()
            .map_or("", |path| path.trim_start_matches('/'))
            .to_owned();
        if let Some(next) = texture_field(ui, salt, &current, state) {
            *value = (!next.is_empty()).then(|| format!("/{}", next.trim_start_matches('/')));
        }
    });
}

fn preset_label(name: &'static str) -> &'static str {
    match name {
        "round_tree" => "Round Tree",
        "bush" => "Bush",
        "oak" => "Oak",
        "pine" => "Pine",
        "ps1_tree" => "PS1 Tree",
        "ps1_bush" => "PS1 Bush",
        "ps1_pine" => "PS1 Pine",
        other => other,
    }
}

fn shape_label(shape: LeafShape) -> &'static str {
    match shape {
        LeafShape::Round => "Round",
        LeafShape::Oval => "Oval",
        LeafShape::Pointed => "Pointed",
        LeafShape::Needle => "Needle",
    }
}

/// Следующее число последовательности с большим периодом: короткое и не повторяет текущее.
fn next_seed(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223) % 1_000_000
}

/// Вызывается до горячих клавиш сцены: при фокусе окна Ctrl+S, Ctrl+Z и Ctrl+Y относятся к дереву.
pub fn shortcuts(ctx: &egui::Context, state: &mut EditorState) -> bool {
    if !state.tree_editor_active || state.tree_document.is_none() {
        return false;
    }
    let pressed = |modifiers, key| {
        ctx.input_mut(|input| input.consume_shortcut(&KeyboardShortcut::new(modifiers, key)))
    };
    if pressed(Modifiers::COMMAND, Key::S) {
        // Ошибка сохранения остаётся в документе и видна в нижней строке окна.
        drop(tree_edit::save(state));
    }
    if !ctx.egui_wants_keyboard_input()
        && let Some(document) = &mut state.tree_document
    {
        // Shift проверяется раньше: сочетание без него подходит и к Ctrl+Shift+Z.
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) {
            document.redo();
        }
        if pressed(Modifiers::COMMAND, Key::Z) {
            document.undo();
        }
        if pressed(Modifiers::COMMAND, Key::Y) {
            document.redo();
        }
    }
    true
}

/// Вопрос о несохранённом дереве перед открытием другого.
pub fn pending_dialog(ctx: &egui::Context, state: &mut EditorState) {
    let Some(path) = state.tree_pending_path.clone() else {
        return;
    };
    let current = state
        .tree_document
        .as_ref()
        .map_or_else(String::new, |document| document.path.clone());
    let mut open = false;
    egui::Modal::new(egui::Id::new("tree_unsaved")).show(ctx, |ui| {
        ui.heading("Unsaved Tree");
        ui.label(format!("Save {current} before opening {path}?"));
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                match tree_edit::save(state) {
                    Ok(()) => open = true,
                    // Ошибка и внешний конфликт показаны в окне дерева: там же и решаются.
                    Err(_) => state.tree_pending_path = None,
                }
            }
            if ui.button("Discard").clicked() {
                open = true;
            }
            if ui.button("Cancel").clicked() {
                state.tree_pending_path = None;
            }
        });
    });
    if open {
        state.tree_pending_path = None;
        state.tree_document = None;
        state.action(crate::state::Action::OpenAsset(path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_has_a_label_and_seeds_do_not_repeat_soon() {
        for preset in presets() {
            assert_ne!(preset_label(preset.name), preset.name);
        }
        let mut seen = std::collections::HashSet::new();
        let mut seed = TreeAsset::default().seed;
        for _ in 0..100 {
            seed = next_seed(seed);
            assert!(seen.insert(seed));
        }
    }
}
