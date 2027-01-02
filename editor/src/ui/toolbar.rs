//! Верхнее меню, строка инструментов и горячие клавиши.

use crate::clipboard::{self, ClipboardCommand};
use crate::layout::{Tab, default_layout, is_open};
use crate::play_network::{NETWORK_DISABLED_HINT, PlayNetworkMode};
use crate::scene_edit::NewObject;
use crate::settings::McpSettings;
use crate::state::{Action, EditorState};
use crate::ui::preferences::Preferences;
use crate::ui::scene_view;
use crate::viewport::gizmo::{GizmoSpace, GizmoTool};
use egui::text_selection::LabelSelectionState;
use egui::{Key, KeyboardShortcut, Modifiers};
use egui_dock::DockState;

const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
/// Привычный для macOS redo; проверяется раньше `UNDO`, который игнорирует лишний Shift.
const REDO_SHIFT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
// Подписи меню: сами сочетания egui-winit превращает в события Cut, Copy и Paste.
const CUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::X);
const COPY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::C);
const PASTE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::V);
const DUPLICATE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::D);

pub fn handle_shortcuts(ctx: &egui::Context, state: &mut EditorState) {
    // Команды numpad забираются всегда: при модальном окне или вводе текста они отбрасываются.
    let view_commands = std::mem::take(&mut state.view_commands);
    // Модальное окно перекрывает указатель, но не клавиатуру: правки за ним запрещены.
    if state.editor_modal_open()
        || state.unsaved_prompt.is_some()
        || state.project_dialog.is_some()
        || state.recovery_prompt.is_some()
        || state.apply_prompt.is_some()
        || state.tree_pending_path.is_some()
        || state.console_open
    {
        return;
    }
    if super::tree_editor::shortcuts(ctx, state) || crate::ui_editor::shortcuts(ctx, state) {
        return;
    }
    if ctx.input_mut(|input| input.consume_shortcut(&SAVE)) {
        state.action(Action::Save);
    }
    if state.asset_preview() {
        return;
    }
    if ctx.input_mut(|input| input.consume_shortcut(&REDO_SHIFT)) {
        redo(state);
    }
    if ctx.input_mut(|input| input.consume_shortcut(&UNDO)) {
        undo(state);
    }
    if ctx.input_mut(|input| input.consume_shortcut(&REDO)) {
        redo(state);
    }
    // Одиночные клавиши не должны срабатывать при вводе текста и полёте камеры (ПКМ+WASD).
    // Esc снимает фокус поля ещё до этого кадра, поэтому учитывается и фокус прошлого кадра.
    if ctx.egui_wants_keyboard_input()
        || state.text_focused_last_frame
        || ctx.input(|input| input.pointer.secondary_down())
    {
        return;
    }
    for command in view_commands {
        scene_view::apply_view_command(state, command);
    }
    if ctx.input_mut(|input| input.consume_shortcut(&DUPLICATE)) {
        duplicate_selection(state);
    }
    // egui-winit превращает Ctrl/Cmd+X, +C и +V в события без события клавиши. Выделенный
    // текст подписей копирует сам egui: объекты при этом не трогаются.
    let label_selected = ctx
        .with_plugin(|labels: &mut LabelSelectionState| labels.has_selection())
        .unwrap_or(false);
    let commands = ctx.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::Cut if !label_selected => Some(ClipboardCommand::Cut),
                egui::Event::Copy if !label_selected => Some(ClipboardCommand::Copy),
                egui::Event::Paste(_) => Some(ClipboardCommand::Paste),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    for command in commands {
        state.action(Action::Clipboard(command));
    }
    let pressed = |key| ctx.input(|input| input.key_pressed(key) && input.modifiers.is_none());
    if pressed(Key::W) {
        state.tool = GizmoTool::Move;
    }
    if pressed(Key::E) {
        state.tool = GizmoTool::Rotate;
    }
    if pressed(Key::R) {
        state.tool = GizmoTool::Scale;
    }
    // В Play клавиша над Game принадлежит игре и не двигает камеру Scene.
    if pressed(Key::F) && !(state.is_playing() && state.pointer_over_game()) {
        scene_view::focus_selection(state);
    }
    if pressed(Key::Delete) {
        delete_selection(state);
    }
    if pressed(Key::F2) {
        rename_selection(state);
    }
    if pressed(Key::Escape) && scene_view::spline_tools::active(state) {
        scene_view::spline_tools::hide(state);
        return;
    }
    if pressed(Key::Escape) && state.terrain_generate.session_open() {
        state.terrain_generate.cancel_preview();
        return;
    }
    if pressed(Key::Escape) && (state.terrain_tools.tool != 0 || state.terrain_chunk_editing) {
        scene_view::terrain_tools::hide(state);
        return;
    }
    if pressed(Key::Escape)
        && !state.is_playing()
        && let Some(scene) = &mut state.scene
    {
        scene.select(None);
    }
}

/// Начинает переименование выделенного объекта в Hierarchy.
pub fn rename_selection(state: &mut EditorState) {
    state.inspected_asset = None;
    if state.is_playing() {
        return;
    }
    let selected = state
        .scene
        .as_ref()
        .and_then(|scene| scene.selected_object())
        .map(|object| (object.id.clone(), object.display_name().to_owned()));
    if let Some((id, text)) = selected {
        state.begin_hierarchy_rename(id, text);
    }
}

pub fn undo(state: &mut EditorState) {
    state.edit_scene(|scene| Ok(scene.undo()));
    state.gizmo_drag = None;
    scene_view::spline_tools::cancel_drag(state);
}

pub fn redo(state: &mut EditorState) {
    state.edit_scene(|scene| Ok(scene.redo()));
    state.gizmo_drag = None;
    scene_view::spline_tools::cancel_drag(state);
}

/// Удаляет выделенные объекты, а в режиме Edit Points — выбранную точку сплайна.
pub fn delete_selection(state: &mut EditorState) {
    if scene_view::spline_tools::active(state) {
        scene_view::spline_tools::delete_selected(state);
        return;
    }
    state.edit_scene(|scene| scene.delete_selection());
}

pub fn duplicate_selection(state: &mut EditorState) {
    state.edit_scene(|scene| scene.duplicate_selection());
}

#[cfg(test)]
pub fn show(ui: &mut egui::Ui, state: &mut EditorState, dock: &mut DockState<Tab>) {
    show_with_mcp(
        ui,
        state,
        dock,
        &mut Preferences::default(),
        &McpSettings::default(),
    );
}

pub fn show_with_mcp(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    dock: &mut DockState<Tab>,
    preferences: &mut Preferences,
    mcp_settings: &McpSettings,
) {
    egui::Panel::top("menu_bar").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            show_menus(ui, state, dock, preferences, mcp_settings)
        });
    });
    if state.project.is_some() {
        egui::Panel::top("tool_bar").show(ui, |ui| {
            ui.horizontal(|ui| show_tools(ui, state));
        });
    }
}

fn show_menus(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    dock: &mut DockState<Tab>,
    preferences: &mut Preferences,
    mcp_settings: &McpSettings,
) {
    let has_project = state.project.is_some();
    let editing = has_project && !state.is_playing();
    let editable = editing && !state.asset_preview();
    let has_selection = state
        .scene
        .as_ref()
        .is_some_and(|scene| scene.selection().is_some());
    ui.menu_button("File", |ui| {
        if ui
            .add_enabled(!state.is_playing(), egui::Button::new("New Project…"))
            .clicked()
        {
            state.action(Action::NewProject);
        }
        if ui
            .add_enabled(editing, egui::Button::new("New Scene"))
            .clicked()
        {
            state.action(Action::NewScene);
        }
        if ui
            .add_enabled(!state.is_playing(), egui::Button::new("Open Project…"))
            .clicked()
        {
            state.action(Action::OpenProject);
        }
        ui.add_enabled_ui(
            !state.is_playing() && !state.recent_projects.is_empty(),
            |ui| ui.menu_button("Open Recent", |ui| super::recent_projects(ui, state, true)),
        );
        if ui
            .add_enabled(editing, egui::Button::new("Open Scene…"))
            .clicked()
        {
            state.action(Action::OpenScene(None));
        }
        ui.separator();
        let save = egui::Button::new("Save").shortcut_text(ui.ctx().format_shortcut(&SAVE));
        if ui.add_enabled(editing, save).clicked() {
            state.action(Action::Save);
        }
        if ui
            .add_enabled(editable, egui::Button::new("Save As…"))
            .clicked()
        {
            state.action(Action::SaveAs);
        }
        ui.separator();
        if ui
            .add_enabled(
                editing && !state.pending_play && state.build.is_none(),
                egui::Button::new("Build Player…"),
            )
            .clicked()
        {
            state.action(Action::BuildPlayer { with_server: false });
        }
        if ui
            .add_enabled(
                editing && !state.pending_play && state.build.is_none(),
                egui::Button::new("Build Player with Server…"),
            )
            .clicked()
        {
            state.action(Action::BuildPlayer { with_server: true });
        }
        ui.separator();
        if ui.button("Exit").clicked() {
            state.action(Action::Exit);
        }
    });
    let edit_menu = ui.menu_button("Edit", |ui| {
        if ui.button("Editor Settings…").clicked() {
            preferences.open(mcp_settings);
        }
        ui.separator();
        ui.menu_button("Scene Navigation", |ui| {
            use crate::gestures::ScrollNavigation;
            for (mode, hint) in [
                (ScrollNavigation::Auto, "Point scroll: orbit/pan; line scroll: zoom. On Windows select Trackpad manually if needed."),
                (ScrollNavigation::Trackpad, "Swipe to orbit, Shift+swipe to pan, pinch or Cmd/Ctrl+swipe to zoom."),
                (ScrollNavigation::Mouse, "Scroll wheel zooms the scene."),
            ] {
                ui.selectable_value(&mut state.scroll_navigation, mode, mode.label()).on_hover_text(hint);
            }
        });
        let scene = state.scene.as_ref();
        let can_undo = editing && scene.is_some_and(|scene| scene.can_undo());
        let can_redo = editing && scene.is_some_and(|scene| scene.can_redo());
        let undo_button = egui::Button::new("Undo").shortcut_text(ui.ctx().format_shortcut(&UNDO));
        if ui.add_enabled(can_undo, undo_button).clicked() {
            undo(state);
        }
        let redo_button = egui::Button::new("Redo").shortcut_text(ui.ctx().format_shortcut(&REDO));
        if ui.add_enabled(can_redo, redo_button).clicked() {
            redo(state);
        }
        ui.separator();
        use ClipboardCommand::{Copy, Cut, Paste};
        for (label, shortcut, enabled, command) in [
            ("Cut", CUT, clipboard::can_cut(state), Cut),
            ("Copy", COPY, clipboard::can_copy(state), Copy),
            ("Paste", PASTE, clipboard::can_paste(state), Paste),
        ] {
            let item = egui::Button::new(label).shortcut_text(ui.ctx().format_shortcut(&shortcut));
            if ui.add_enabled(enabled, item).clicked() {
                state.action(Action::Clipboard(command));
            }
        }
        let can_change = editable && has_selection;
        if ui
            .add_enabled(can_change, egui::Button::new("Delete").shortcut_text("Del"))
            .clicked()
        {
            delete_selection(state);
        }
        let duplicate =
            egui::Button::new("Duplicate").shortcut_text(ui.ctx().format_shortcut(&DUPLICATE));
        if ui.add_enabled(can_change, duplicate).clicked() {
            duplicate_selection(state);
        }
        if ui
            .add_enabled(can_change, egui::Button::new("Rename").shortcut_text("F2"))
            .clicked()
        {
            rename_selection(state);
        }
    });
    // Буфер проверяется один раз при открытии меню, а не каждый кадр.
    let edit_menu_open = edit_menu.inner.is_some();
    if edit_menu_open && !state.edit_menu_open {
        state.action(Action::Clipboard(ClipboardCommand::Refresh));
    }
    state.edit_menu_open = edit_menu_open;
    ui.menu_button("GameObject", |ui| {
        ui.add_enabled_ui(editable, |ui| {
            let items = [
                ("Create Empty", NewObject::Empty),
                ("Camera", NewObject::Camera),
                ("Directional Light", NewObject::DirectionalLight),
                ("Reflection Probe", NewObject::ReflectionProbe),
                ("Point Light", NewObject::PointLight),
                ("Spot Light", NewObject::SpotLight),
                ("Projector", NewObject::Projector),
                ("Volumetric Fog", NewObject::VolumetricFog),
                ("Terrain", NewObject::Terrain),
            ];
            for (label, kind) in items {
                if ui.button(label).clicked() {
                    state.create_object(&kind, None);
                }
            }
            for role in crate::scene_edit::CharacterRole::ALL {
                if ui.button(role.name()).clicked() {
                    state.create_object(&NewObject::Character(role), None);
                }
            }
            let material = state.materials.decal_paths().into_iter().next();
            if ui
                .add_enabled(material.is_some(), egui::Button::new("Decal"))
                .on_disabled_hover_text("Requires a built-in Lit material")
                .clicked()
                && let Some(path) = material
            {
                state.create_object(&NewObject::Decal(path), None);
            }
            let already_has_environment = state.scene.as_ref().is_some_and(|scene| {
                scene
                    .view()
                    .objects
                    .iter()
                    .any(|object| object.environment.is_some())
            });
            if ui
                .add_enabled(!already_has_environment, egui::Button::new("Environment"))
                .on_disabled_hover_text("В сцене уже есть Environment")
                .clicked()
            {
                state.create_object(&NewObject::Environment, None);
            }
            ui.menu_button("Mesh", |ui| {
                let models = state.assets_of_kind(crate::assets_fs::AssetKind::Model);
                if models.is_empty() {
                    ui.label("В Assets нет .fbx, .gltf, .glb и .rvetree");
                }
                for model in models {
                    if ui.button(&model).clicked() {
                        let position =
                            crate::viewport::placement::scene_position(state.camera.target);
                        state.create_from_asset(&model, None, position);
                        if let Some(id) = state.pending_frame.clone() {
                            state.name_new_object(id);
                        }
                    }
                }
            });
        });
    });
    ui.menu_button("Reflections", |ui| {
        for (i, name) in ["Scene", "Game"].into_iter().enumerate() {
            let status = &state.probes.status[i];
            let label = if state.probes.requested[i] {
                "Queued (open view)"
            } else if status.stale {
                "Stale"
            } else if status.ready == 0 {
                "Missing"
            } else {
                "Ready"
            };
            ui.label(format!("{name}: {label} ({})", status.ready));
            if status.omitted > 0 {
                ui.label(format!("Skipped: {}", status.omitted));
            }
            if let Some(error) = &status.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if ui.button(format!("Bake {name}")).clicked() {
                state.probes.requested[i] = true;
            }
        }
    });
    ui.menu_button("Window", |ui| {
        for tab in Tab::ALL {
            let open = is_open(dock, tab);
            if ui
                .add_enabled(!open, egui::Button::selectable(open, tab.title()))
                .clicked()
            {
                if tab == Tab::TreeEditor {
                    // Окно с превью открывается плавающим, а не вкладкой в первой панели.
                    state.tree_editor_requested = true;
                } else {
                    dock.push_to_first_leaf(tab);
                }
            }
        }
        ui.separator();
        if ui.button("Reset Layout").clicked() {
            *dock = default_layout();
            state.dock_pins = Default::default();
        }
    });
}

/// Поле шага привязки; шаг всегда положительный.
fn snap_step<'a>(value: &'a mut f32, prefix: &str, suffix: &str) -> egui::DragValue<'a> {
    egui::DragValue::new(value)
        .speed(0.01)
        .range(0.001..=f32::MAX)
        .max_decimals(3)
        .prefix(prefix)
        .suffix(suffix)
}

/// Подпись фазы Play в отдельном процессе для тулбара.
fn play_process_label(phase: crate::play_process::Phase) -> &'static str {
    use crate::play_process::Phase;
    match phase {
        Phase::Launching | Phase::Loading => "rve-player: загрузка",
        Phase::Running => "rve-player: запущен",
        Phase::Stopping => "rve-player: остановка",
        Phase::Killing => "rve-player: завершение",
        Phase::Exited => "rve-player: выход",
    }
}

/// Сетевой режим следующего Play и его параметры. Во время Play меню закрыто для изменений.
fn show_play_network(ui: &mut egui::Ui, state: &mut EditorState, playing: bool) {
    let network = state
        .project
        .as_ref()
        .map(|project| &project.settings.network);
    let enabled = network.is_some_and(|network| network.enabled);
    let default_port = network.map_or(7777, |network| network.port);
    let form = &mut state.play_network;
    ui.add_enabled_ui(!playing, |ui| {
        ui.menu_button(format!("Network: {}", form.mode.label()), |ui| {
            for mode in PlayNetworkMode::ALL {
                let allowed = mode == PlayNetworkMode::Offline || enabled;
                let option = ui
                    .add_enabled(
                        allowed,
                        egui::Button::selectable(form.mode == mode, mode.label()),
                    )
                    .on_disabled_hover_text(NETWORK_DISABLED_HINT);
                if option.clicked() {
                    form.mode = mode;
                }
            }
            match form.mode {
                PlayNetworkMode::Offline => {}
                PlayNetworkMode::Host => {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Port");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.port)
                                .hint_text(default_port.to_string())
                                .desired_width(72.0),
                        );
                    });
                }
                PlayNetworkMode::Client => {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Address");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.address)
                                .hint_text("127.0.0.1:7777")
                                .desired_width(180.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Fingerprint");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.fingerprint)
                                .hint_text("64 hex-символа из Console хоста")
                                .desired_width(300.0),
                        );
                    });
                    ui.checkbox(&mut form.insecure_no_pin, "Insecure: no pin");
                    ui.horizontal(|ui| {
                        ui.label("Password");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.password)
                                .password(true)
                                .hint_text("необязательно")
                                .desired_width(180.0),
                        );
                    });
                }
            }
        });
    });
}

/// Кнопка инструмента с иконкой из `IconsPack`; без загруженных иконок — только подпись.
fn tool_button(
    ui: &mut egui::Ui,
    state: &EditorState,
    icon: &str,
    label: &str,
    selected: bool,
) -> egui::Response {
    ui.add(state.icons.button(ui, icon, label).selected(selected))
}

fn show_tools(ui: &mut egui::Ui, state: &mut EditorState) {
    let [
        move_icon,
        rotate_icon,
        scale_icon,
        world_icon,
        local_icon,
        snap_icon,
    ] = crate::icons::TOOL_ICONS;
    for (tool, icon, label, tip) in [
        (GizmoTool::Move, move_icon, "Move", "Перемещение (W)"),
        (GizmoTool::Rotate, rotate_icon, "Rotate", "Вращение (E)"),
        (GizmoTool::Scale, scale_icon, "Scale", "Масштаб (R)"),
    ] {
        if tool_button(ui, state, icon, label, state.tool == tool)
            .on_hover_text(tip)
            .clicked()
        {
            state.tool = tool;
        }
    }
    ui.separator();
    for (space, icon, label) in [
        (GizmoSpace::Global, world_icon, "Global"),
        (GizmoSpace::Local, local_icon, "Local"),
    ] {
        if tool_button(ui, state, icon, label, state.space == space).clicked() {
            state.space = space;
        }
    }
    ui.separator();
    if tool_button(ui, state, snap_icon, "Snap", state.snap.enabled)
        .on_hover_text("Привязка к шагу; без неё действует при удержании Ctrl")
        .clicked()
    {
        state.snap.enabled = !state.snap.enabled;
    }
    let snap = &mut state.snap;
    ui.add(snap_step(&mut snap.move_step, "Move ", ""));
    ui.add(snap_step(&mut snap.rotate_step_deg, "Rotate ", "°"));
    ui.add(snap_step(&mut snap.scale_step, "Scale ", ""));
    ui.separator();
    let playing = state.is_playing();
    let bake_enabled = !state.asset_preview()
        && !playing
        && !state.pending_play
        && state.acoustic_bake_unavailable.is_none();
    let bake_button = ui.add_enabled(
        bake_enabled,
        state.icons.button(ui, "bake-acoustics", "Bake acoustics"),
    );
    let bake_clicked = bake_button.clicked();
    if let Some(reason) = &state.acoustic_bake_unavailable {
        bake_button.on_hover_text(reason);
    } else if bake_clicked {
        state.action(Action::BakeAcoustics);
    }
    match &state.acoustic_bake_status {
        crate::acoustic_bake::AcousticBakeStatus::Running(progress) => {
            ui.add(egui::ProgressBar::new(*progress).desired_width(100.0));
            if ui.button("Cancel bake").clicked() {
                state.action(Action::CancelAcousticBake);
            }
        }
        crate::acoustic_bake::AcousticBakeStatus::Cancelling => {
            ui.label("Cancelling bake…");
        }
        crate::acoustic_bake::AcousticBakeStatus::UpToDate => {
            ui.label("Acoustics up to date");
        }
        crate::acoustic_bake::AcousticBakeStatus::Succeeded => {
            ui.label("Acoustics baked");
        }
        crate::acoustic_bake::AcousticBakeStatus::Failed(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        _ => {}
    }
    ui.separator();
    let play_pending = state.pending_play;
    let can_stop = playing || play_pending;
    if state
        .icons
        .compact(ui, "play", "Play", "Play", true, Some(can_stop))
        .clicked()
    {
        state.action(if can_stop { Action::Stop } else { Action::Play });
    }
    let _ = ui.add_enabled_ui(!can_stop, |ui| {
        ui.toggle_value(&mut state.play_in_process, "Process")
            .on_hover_text(
                "Play в отдельном окне rve-player: зависший скрипт не блокирует редактор",
            )
    });
    if let Some(process) = &state.play_process {
        ui.label(play_process_label(process.phase()));
    }
    show_play_network(ui, state, can_stop);
    let paused = state.play.as_ref().is_some_and(|play| play.is_paused());
    if state
        .icons
        .compact(
            ui,
            "pause",
            "Pause",
            "Pause",
            state.play.is_some(),
            Some(paused),
        )
        .clicked()
        && let Some(play) = &mut state.play
    {
        play.set_paused(!paused);
    }
    if state
        .icons
        .compact(ui, "stop", "Stop", "Stop", can_stop, None)
        .clicked()
    {
        state.action(Action::Stop);
    }
}
