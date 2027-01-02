//! Панель Hierarchy: дерево объектов сцены.

use super::workspace_chrome as chrome;
use crate::icons::{IconCache, object_icon};
use crate::scene_edit::{EditorScene, NewObject};
use crate::state::{Action, AssetDrag, EditorState, ObjectDrag, RenameFocus};
use crate::ui::scene_view;
use egui::collapsing_header::{CollapsingState, paint_default_icon};
use engine_scene::SceneObject;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Состояние панели между кадрами: опорная строка диапазона, исходное выделение жеста рамкой,
/// строка с открытым контекстным меню и ширины подписей.
#[derive(Default)]
pub struct HierarchySelection {
    anchor: Option<String>,
    // Начало в координатах содержимого ScrollArea, а не окна.
    marquee: Option<(egui::Vec2, Vec<String>)>,
    /// Строка с открытым контекстным меню: egui закрывает меню, если его строка не построена.
    menu: Option<String>,
    widths: LabelWidths,
}

/// Ширины подписей: ширина содержимого учитывает и строки вне экрана, чтобы горизонтальная
/// прокрутка не менялась при вертикальной, а раскладывать весь текст каждый кадр дорого.
#[derive(Default)]
struct LabelWidths {
    /// Шрифт и масштаб, для которых измерены ширины.
    style: Option<(egui::FontId, f32)>,
    widths: HashMap<String, f32>,
}

impl LabelWidths {
    /// Сбрасывает ширины при смене шрифта или когда в кеше накопились устаревшие подписи.
    fn prepare(&mut self, ui: &egui::Ui, objects: usize) {
        let style = Some((
            egui::TextStyle::Button.resolve(ui.style()),
            ui.pixels_per_point(),
        ));
        if self.style != style || self.widths.len() > objects * 2 + 1024 {
            self.style = style;
            self.widths.clear();
        }
    }

    fn get(&mut self, ui: &egui::Ui, label: &str) -> f32 {
        if let Some(width) = self.widths.get(label) {
            return *width;
        }
        let font = egui::TextStyle::Button.resolve(ui.style());
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font, egui::Color32::WHITE);
        self.widths.insert(label.to_owned(), galley.size().x);
        galley.size().x
    }
}

impl HierarchySelection {
    fn click(
        &mut self,
        scene: &mut EditorScene,
        id: &str,
        modifiers: egui::Modifiers,
        rows: &[String],
    ) {
        let toggle = modifiers.command || modifiers.ctrl;
        if id.is_empty() {
            if !toggle && !modifiers.shift {
                scene.select(None);
                self.anchor = None;
            }
            return;
        }
        if modifiers.shift
            && let Some(from) = self
                .anchor
                .as_deref()
                .or(scene.selection())
                .and_then(|a| rows.iter().position(|row| row == a))
            && let Some(to) = rows.iter().position(|row| row == id)
        {
            let mut next = if toggle {
                scene.selected_ids().to_vec()
            } else {
                Vec::new()
            };
            let mut included: HashSet<String> = next.iter().cloned().collect();
            for row in &rows[from.min(to)..=from.max(to)] {
                if row != id && included.insert(row.clone()) {
                    next.push(row.clone());
                }
            }
            next.retain(|row| row != id);
            next.push(id.to_owned()); // Активна именно нажатая строка, даже при выборе вверх.
            self.anchor.get_or_insert_with(|| rows[from].clone());
            scene.select_many(next);
        } else {
            if toggle {
                scene.toggle_selection(id);
            } else if modifiers.shift {
                scene.add_to_selection(id);
            } else {
                scene.select(Some(id));
            }
            self.anchor = Some(id.to_owned());
        }
    }
}

/// Цвет экземпляров префабов и их объектов.
const PREFAB_COLOR: egui::Color32 = egui::Color32::from_rgb(110, 170, 255);

/// Подпись строки: имя или последний сегмент id, чтобы объекты экземпляра без имени
/// показывались как в префабе (`handle`, а не `door1.handle`).
fn row_name(object: &SceneObject) -> &str {
    match &object.name {
        Some(name) => name,
        None => object.id.rsplit('.').next().unwrap_or(&object.id),
    }
}

/// Изменения, собранные при обходе дерева и применяемые после него.
enum Command {
    /// Щелчок по строке с модификаторами; пустой id — щелчок мимо объектов.
    Select(String, egui::Modifiers),
    BoxSelect(Vec<String>),
    SetParent(String, Option<String>),
    CreateFromAsset(String, Option<String>),
    CreateChild(NewObject, String),
    Delete(String),
    Duplicate(String),
    BeginRename(String, String),
    /// Изменение текста в открытом поле переименования.
    EditRename(String, String),
    /// Поле переименования получило фокус; повторно его запрашивать не нужно.
    RenameFocused,
    CommitRename(String, String),
    CancelRename,
    /// Двойной щелчок: выделить объект и навести на него камеру Scene.
    Frame(String),
    CreatePrefab(String),
    Unpack(String),
    OpenPrefab(String),
}

/// Дети каждого объекта в порядке документа; ключ `None` — корневые объекты.
fn children_map(objects: &[SceneObject]) -> HashMap<Option<&str>, Vec<&SceneObject>> {
    let mut children: HashMap<Option<&str>, Vec<&SceneObject>> = HashMap::new();
    for object in objects {
        children
            .entry(object.parent.as_deref())
            .or_default()
            .push(object);
    }
    children
}

/// Объекты, видимые при фильтре: совпадения по имени или id без учёта регистра и их предки.
fn filter_visible(objects: &[SceneObject], query: &str) -> HashSet<String> {
    let query = query.to_lowercase();
    let parents = objects
        .iter()
        .map(|object| (object.id.as_str(), object.parent.as_deref()))
        .collect::<HashMap<_, _>>();
    let mut visible = HashSet::new();
    for object in objects {
        let matches = object.display_name().to_lowercase().contains(&query)
            || object.id.to_lowercase().contains(&query);
        if !matches {
            continue;
        }
        let mut current = Some(object.id.as_str());
        // Предки добавляются до первого уже видимого; цикл родителей схема не допускает.
        while let Some(id) = current {
            if !visible.insert(id.to_owned()) {
                break;
            }
            current = parents.get(id).copied().flatten();
        }
    }
    visible
}

/// Индексы строк высотой `pitch`, пересекающих полосу `top..bottom` в координатах списка.
fn visible_rows(top: f32, bottom: f32, pitch: f32, count: usize) -> Range<usize> {
    // Приведение к usize насыщается: отрицательные значения дают 0.
    let end = ((bottom / pitch).ceil() as usize).min(count);
    ((top / pitch).floor() as usize).min(end)..end
}

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    if state.scene.is_none() {
        ui.label("Сцена не открыта");
        return;
    }
    ui.add_space(3.0);
    chrome::search(ui, &mut state.hierarchy_filter, ui.available_width());
    chrome::section(
        ui,
        if state.viewer.is_some() {
            "Prefab"
        } else {
            "Scene objects"
        },
    );
    let Some(scene) = state.scene.as_ref() else {
        return;
    };
    let editable = !state.is_playing();
    let mut commands = Vec::new();
    // Порядок строк нужен для Shift-диапазона, в том числе через строки вне экрана.
    let mut order = Vec::new();
    let rename = state.hierarchy_rename.clone();
    let rename_focus = state.hierarchy_rename_focus;
    // Поле остаётся доступным даже при поиске и свёрнутом родителе.
    let mut rename_path = HashSet::new();
    let mut current = rename.as_ref().map(|(id, _)| id.as_str());
    while let Some(id) = current {
        rename_path.insert(id);
        current = scene.object(id).and_then(|object| object.parent.as_deref());
    }
    let query = state.hierarchy_filter.trim();
    let visible = (!query.is_empty()).then(|| filter_visible(&scene.view().objects, query));
    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        chrome::tree_spacing(ui);
        ui.add_enabled_ui(editable, |ui| {
            // Регистрируем фон ДО строк: подпись/иконка по-прежнему начинает ObjectDrag,
            // а пустое место справа или под деревом начинает выделение рамкой.
            let background = ui.interact(
                ui.clip_rect(),
                ui.make_persistent_id("hierarchy_background"),
                egui::Sense::click_and_drag(),
            );
            let children = children_map(&scene.view().objects);
            let tree = TreeContext {
                materials: &state.materials,
                scene,
                icons: &state.icons,
                children: &children,
                rename: rename.as_ref(),
                rename_focus,
                rename_path: &rename_path,
                visible: visible.as_ref(),
            };
            let panel = &mut state.hierarchy_selection;
            panel.widths.prepare(ui, scene.view().objects.len());
            let mut rows = Vec::new();
            let mut guides = Vec::new();
            tree.flatten(ui, None, 0, false, &mut rows, &mut guides);

            let origin = ui.min_rect().min;
            let indent = ui.spacing().indent;
            let height = chrome::tree_row_height(ui);
            let pitch = height + ui.spacing().item_spacing.y;
            // Иконки загружаются вместе, поэтому место под них есть у всех строк или ни у одной.
            let icons = state.icons.get("prefab").is_some();
            let row_rects = rows
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let label = panel.widths.get(ui, &tree.label_text(row.object));
                    egui::Rect::from_min_size(
                        origin + egui::vec2(indent * (row.depth + 1) as f32, index as f32 * pitch),
                        egui::vec2(chrome::tree_row_width(ui, label, icons), height),
                    )
                })
                .collect::<Vec<_>>();
            if let Some(last) = row_rects.last() {
                let right = row_rects
                    .iter()
                    .map(|rect| rect.right())
                    .fold(0.0, f32::max);
                ui.allocate_space(egui::pos2(right, last.bottom()) - origin);
            }

            // Строятся видимые строки, а также поле переименования и строка с открытым меню:
            // за экраном они должны сохранять фокус и ввод.
            let clip = ui.clip_rect();
            let on_screen = visible_rows(
                clip.top() - origin.y,
                clip.bottom() - origin.y,
                pitch,
                rows.len(),
            );
            let is_renaming = |id: &str| rename.as_ref().is_some_and(|(row, _)| row == id);
            let open_menu = panel.menu.take();
            for (index, row) in rows.iter().enumerate() {
                let id = &row.object.id;
                if !on_screen.contains(&index) && !is_renaming(id) && open_menu.as_ref() != Some(id)
                {
                    continue;
                }
                let left = origin.x + indent * row.depth as f32;
                let rect = egui::Rect::from_min_max(
                    egui::pos2(left, row_rects[index].top()),
                    egui::pos2(ui.max_rect().right().max(left), row_rects[index].bottom()),
                );
                // Явный Id не зависит от прокрутки и числа построенных строк.
                let mut row_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id(ui.make_persistent_id(("hierarchy_row", id)))
                        .max_rect(rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                if tree.row(&mut row_ui, row, &mut commands) {
                    panel.menu = Some(id.clone());
                }
                ui.expand_to_include_rect(row_ui.min_rect());
            }
            // Вертикальные линии вложенности раскрытых узлов.
            if ui.visuals().indent_has_left_vline {
                let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
                for guide in &guides {
                    let top = row_rects[guide.rows.start].top().max(clip.top());
                    let bottom = (row_rects[guide.rows.end - 1].bottom() - 2.0).min(clip.bottom());
                    if top < bottom {
                        let x = origin.x + indent * (guide.depth as f32 + 0.5);
                        ui.painter().vline(x, top..=bottom, stroke);
                    }
                }
            }
            // Оставшаяся область принимает объекты, делая их корневыми, и ресурсы.
            let rest = ui.allocate_response(
                egui::vec2(ui.available_width(), ui.available_height().max(24.0)),
                egui::Sense::hover(),
            );
            if let Some(dragged) = rest.dnd_release_payload::<ObjectDrag>() {
                commands.push(Command::SetParent(dragged.0.clone(), None));
            }
            if let Some(asset) = rest.dnd_release_payload::<AssetDrag>() {
                commands.push(Command::CreateFromAsset(asset.0.clone(), None));
            }
            if background.clicked() {
                commands.push(Command::Select(
                    String::new(),
                    ui.input(|input| input.modifiers),
                ));
            }
            if background.drag_started_by(egui::PointerButton::Primary)
                && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            {
                let additive =
                    ui.input(|i| i.modifiers.command || i.modifiers.ctrl || i.modifiers.shift);
                state.hierarchy_selection.marquee = Some((
                    origin - ui.min_rect().min,
                    if additive {
                        scene.selected_ids().to_vec()
                    } else {
                        Vec::new()
                    },
                ));
                state.hierarchy_selection.anchor = None;
            }
            if let Some((offset, base)) = &state.hierarchy_selection.marquee
                && let Some(pointer) = ui.input(|i| i.pointer.interact_pos())
            {
                let rect = egui::Rect::from_two_pos(ui.min_rect().min + *offset, pointer);
                super::paint_marquee(ui, rect);
                let mut next = base.clone();
                let mut included: HashSet<&str> = base.iter().map(String::as_str).collect();
                for (row, row_rect) in rows.iter().zip(&row_rects) {
                    let id = &row.object.id;
                    if row_rect.intersects(rect) && !is_renaming(id) && included.insert(id) {
                        next.push(id.clone());
                    }
                }
                if next != scene.selected_ids() {
                    commands.push(Command::BoxSelect(next));
                }
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                state.hierarchy_selection.marquee = None;
            }
            commands.extend(super::context_menu::show(&background, || {
                create_menu(
                    &state.materials,
                    "",
                    scene.view().objects.iter().any(|o| o.environment.is_some()),
                )
            }));
            if commands
                .iter()
                .any(|command| matches!(command, Command::Select(..)))
            {
                order = rows
                    .iter()
                    .map(|row| row.object.id.clone())
                    .filter(|id| !is_renaming(id))
                    .collect();
            }
        });
    });
    for command in commands {
        apply(state, command, &order);
    }
}

fn create_menu(
    materials: &crate::materials::MaterialLibrary,
    parent: &str,
    has_environment: bool,
) -> Vec<super::context_menu::Entry<Command>> {
    use super::context_menu::Entry::*;
    use crate::primitive_assets::Primitive;
    let make = |name, kind| Item(name, Command::CreateChild(kind, parent.to_owned()));
    let mut models = vec![if parent.is_empty() {
        make("Terrain", NewObject::Terrain)
    } else {
        Disabled("Terrain", "Terrain must be a root object")
    }];
    models.extend(Primitive::ALL.map(|p| make(p.name(), NewObject::Primitive(p))));
    let mut items = vec![
        make(
            if parent.is_empty() {
                "Create Empty"
            } else {
                "Create Child"
            },
            NewObject::Empty,
        ),
        make("Camera", NewObject::Camera),
        match materials.decal_paths().into_iter().next() {
            Some(path) => make("Decal", NewObject::Decal(path)),
            None => Disabled("Decal", "Requires a built-in Lit material"),
        },
        Group(
            "Lights",
            vec![
                make("Directional Light", NewObject::DirectionalLight),
                make("Reflection Probe", NewObject::ReflectionProbe),
                make("Point Light", NewObject::PointLight),
                make("Spot Light", NewObject::SpotLight),
                make("Projector", NewObject::Projector),
            ],
        ),
        Group("3D", models),
        make("Volumetric Fog", NewObject::VolumetricFog),
    ];
    if parent.is_empty() {
        for role in crate::scene_edit::CharacterRole::ALL {
            items.push(make(role.name(), NewObject::Character(role)));
        }
    }
    if parent.is_empty() && !has_environment {
        items.push(make("Environment", NewObject::Environment));
    }
    items
}

/// Строка раскрытого дерева; строится, только если видна.
struct Row<'a> {
    object: &'a SceneObject,
    depth: usize,
    /// Состояние раскрытия узла с видимыми детьми.
    node: Option<CollapsingState>,
    /// Объект неактивен сам или через предка; его подпись приглушена.
    inactive: bool,
}

/// Линия вложенности: глубина раскрытого узла и строки его потомков.
struct Guide {
    depth: usize,
    rows: Range<usize>,
}

struct TreeContext<'a> {
    materials: &'a crate::materials::MaterialLibrary,
    scene: &'a EditorScene,
    icons: &'a IconCache,
    children: &'a HashMap<Option<&'a str>, Vec<&'a SceneObject>>,
    rename: Option<&'a (String, String)>,
    /// Полю переименования нужно передать фокус в этом кадре.
    rename_focus: Option<RenameFocus>,
    rename_path: &'a HashSet<&'a str>,
    /// Видимые при фильтре объекты; `None` — фильтра нет.
    visible: Option<&'a HashSet<String>>,
}

impl<'a> TreeContext<'a> {
    fn is_visible(&self, object: &SceneObject) -> bool {
        self.visible
            .is_none_or(|visible| visible.contains(&object.id))
            || self.rename_path.contains(object.id.as_str())
    }

    /// Дописывает в `rows` строки детей `parent` с их раскрытыми потомками сверху вниз.
    fn flatten(
        &self,
        ui: &egui::Ui,
        parent: Option<&str>,
        depth: usize,
        parent_inactive: bool,
        rows: &mut Vec<Row<'a>>,
        guides: &mut Vec<Guide>,
    ) {
        let Some(objects) = self.children.get(&parent) else {
            return;
        };
        for &object in objects.iter().filter(|object| self.is_visible(object)) {
            let id = object.id.as_str();
            let inactive = parent_inactive || !object.active;
            let node = self
                .children
                .get(&Some(id))
                .filter(|children| children.iter().any(|child| self.is_visible(child)))
                .map(|_| {
                    // При фильтре узлы раскрыты, а свёрнутость обычного дерева не меняется.
                    let salt = if self.visible.is_some() {
                        "hierarchy_filtered"
                    } else {
                        "hierarchy"
                    };
                    let mut node = CollapsingState::load_with_default_open(
                        ui.ctx(),
                        ui.make_persistent_id((salt, id)),
                        true,
                    );
                    if self.rename_focus.is_some() && self.rename_path.contains(id) {
                        node.set_open(true);
                        node.store(ui.ctx());
                    }
                    node
                });
            let open = node.as_ref().is_some_and(CollapsingState::is_open);
            rows.push(Row {
                object,
                depth,
                node,
                inactive,
            });
            if open {
                let first = rows.len();
                self.flatten(ui, Some(id), depth + 1, inactive, rows, guides);
                guides.push(Guide {
                    depth,
                    rows: first..rows.len(),
                });
            }
        }
    }

    /// Строит строку; `true` — открыто её контекстное меню.
    fn row(&self, ui: &mut egui::Ui, row: &Row, commands: &mut Vec<Command>) -> bool {
        if let Some(node) = &row.node {
            let mut node = node.clone();
            let spacing = std::mem::take(&mut ui.spacing_mut().item_spacing.x);
            if node.show_toggle_button(ui, paint_default_icon).clicked() {
                node.store(ui.ctx());
            }
            ui.spacing_mut().item_spacing.x = spacing;
        } else {
            // Отступ совпадает с шириной стрелки сворачивания.
            ui.add_space(ui.spacing().indent);
        }
        self.label(ui, row, commands)
    }

    fn label_text<'b>(&self, object: &'b SceneObject) -> Cow<'b, str> {
        if self.icons.get("prefab").is_none() && self.scene.instance(&object.id).is_some() {
            Cow::Owned(format!("📦 {}", row_name(object)))
        } else {
            Cow::Borrowed(row_name(object))
        }
    }

    fn label(&self, ui: &mut egui::Ui, row: &Row, commands: &mut Vec<Command>) -> bool {
        let object = row.object;
        if let Some((renaming, text)) = self.rename
            && renaming == &object.id
        {
            let mut text = text.clone();
            // Явный id: поле должно оставаться тем же виджетом между кадрами.
            let mut output = egui::TextEdit::singleline(&mut text)
                .id(egui::Id::new(("hierarchy_rename", &object.id)))
                .show(ui);
            if let Some(focus) = self.rename_focus {
                match focus {
                    RenameFocus::Edit => output.response.request_focus(),
                    RenameFocus::SelectAll => super::select_name(&mut output),
                }
                output.response.scroll_to_me(None);
                commands.push(Command::RenameFocused);
            }
            let response = output.response;
            if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                commands.push(Command::CancelRename);
            } else if response.lost_focus() {
                if text == object.display_name() {
                    commands.push(Command::CancelRename);
                } else {
                    commands.push(Command::CommitRename(object.id.clone(), text));
                }
            } else if response.changed() {
                commands.push(Command::EditRename(object.id.clone(), text));
            }
            return false;
        }
        let selected = self.scene.is_selected(&object.id);
        let instance = self.scene.instance(&object.id);
        let part = self.scene.is_prefab_part(&object.id);
        // Корень экземпляра помечен значком, объекты префаба — цветом, как в Unity.
        let prefab_icon = instance.and_then(|_| self.icons.get("prefab"));
        let mut text = egui::RichText::new(self.label_text(object));
        if selected {
            text = text.color(chrome::selected_ink(ui));
            if instance.is_some() || part {
                // Keep a prefab cue even when its usual blue would disappear into the accent.
                text = text.underline();
            }
        } else if instance.is_some() || part {
            // Preserve prefab semantics with an ink that also reads on light surfaces.
            text = text.color(if ui.visuals().dark_mode {
                PREFAB_COLOR
            } else {
                ui.visuals().hyperlink_color
            });
        }
        if row.inactive {
            text = if selected {
                text.italics()
            } else {
                text.weak()
            };
        }
        let image = prefab_icon.or_else(|| self.icons.get(object_icon(object)));
        let response = chrome::tree_row(ui, image, text, selected);
        let response = match instance {
            Some(instance) => response.on_hover_text(format!("/{}", instance.prefab.as_str())),
            None => response,
        };
        if response.clicked() {
            let modifiers = ui.input(|input| input.modifiers);
            commands.push(Command::Select(object.id.clone(), modifiers));
        }
        if response.double_clicked() && !ui.input(|i| i.modifiers.any()) {
            commands.push(Command::Frame(object.id.clone()));
        }
        // Объекты внутри экземпляра не перетаскиваются: менять им родителя нельзя.
        if !part {
            response.dnd_set_drag_payload(ObjectDrag(object.id.clone()));
        }
        if let Some(dragged) = response.dnd_release_payload::<ObjectDrag>()
            && dragged.0 != object.id
        {
            commands.push(Command::SetParent(
                dragged.0.clone(),
                Some(object.id.clone()),
            ));
        }
        if let Some(asset) = response.dnd_release_payload::<AssetDrag>() {
            commands.push(Command::CreateFromAsset(
                asset.0.clone(),
                Some(object.id.clone()),
            ));
        }
        commands.extend(super::context_menu::show(&response, || {
            use super::context_menu::Entry::*;
            let id = &object.id;
            let mut items = vec![
                Item(
                    "Rename",
                    Command::BeginRename(id.clone(), object.display_name().to_owned()),
                ),
                Separator,
            ];
            items.extend(create_menu(
                self.materials,
                id,
                self.scene
                    .view()
                    .objects
                    .iter()
                    .any(|o| o.environment.is_some()),
            ));
            if !part {
                items.extend([
                    Separator,
                    Item("Duplicate", Command::Duplicate(id.clone())),
                    Item("Delete", Command::Delete(id.clone())),
                ]);
            }
            if let Some(instance) = instance {
                items.extend([
                    Separator,
                    Item("Unpack", Command::Unpack(id.clone())),
                    Item(
                        "Open Prefab",
                        Command::OpenPrefab(instance.prefab.as_str().to_owned()),
                    ),
                ]);
            } else if !part {
                items.extend([
                    Separator,
                    Item("Create Prefab", Command::CreatePrefab(id.clone())),
                ]);
            }
            items
        }));
        egui::Popup::context_menu(&response).is_open()
    }
}

fn apply(state: &mut EditorState, command: Command, rows: &[String]) {
    match command {
        Command::Select(id, modifiers) => {
            state.inspected_asset = None;
            if let Some(scene) = &mut state.scene {
                state.hierarchy_selection.click(scene, &id, modifiers, rows);
            }
        }
        Command::BoxSelect(ids) => {
            state.inspected_asset = None;
            if let Some(scene) = &mut state.scene {
                scene.select_many(ids);
            }
        }
        Command::SetParent(id, parent) => {
            state.edit_scene(|scene| scene.set_parent(&id, parent.as_deref()));
        }
        Command::CreateFromAsset(path, parent) => {
            // Корневой объект появляется в центре вида, дочерний — в начале координат родителя.
            let position = match parent {
                Some(_) => Default::default(),
                None => crate::viewport::placement::scene_position(state.camera.target),
            };
            state.create_from_asset(&path, parent.as_deref(), position);
        }
        Command::CreateChild(kind, parent) => {
            let parent = (!parent.is_empty()).then_some(parent.as_str());
            state.create_object(&kind, parent);
        }
        Command::Delete(id) => {
            state.edit_scene(|scene| scene.delete_object(&id));
        }
        Command::Duplicate(id) => {
            state.edit_scene(|scene| scene.duplicate_object(&id));
        }
        Command::BeginRename(id, text) => state.begin_hierarchy_rename(id, text),
        Command::EditRename(id, text) => state.hierarchy_rename = Some((id, text)),
        Command::RenameFocused => state.hierarchy_rename_focus = None,
        Command::Frame(id) => {
            state.inspected_asset = None;
            if let Some(scene) = &mut state.scene {
                scene.select(Some(id.as_str()));
            }
            scene_view::focus_selection(state);
        }
        Command::CommitRename(id, text) => {
            state.hierarchy_rename = None;
            state.edit_scene(|scene| {
                scene.edit_object(&id, None, |object| {
                    object.name = (!text.is_empty()).then_some(text);
                    Ok(())
                })
            });
        }
        Command::CancelRename => state.hierarchy_rename = None,
        Command::CreatePrefab(id) => state.action(Action::CreatePrefab(id)),
        Command::Unpack(id) => {
            state.edit_scene(|scene| scene.unpack(&id));
        }
        Command::OpenPrefab(path) => state.action(Action::OpenAsset(path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn children_are_grouped_by_parent_in_document_order() {
        let mut scene = EditorScene::new_untitled().unwrap();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let first = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        let second = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        let map = children_map(&scene.view().objects);
        assert_eq!(map[&None].len(), 3);
        let children = map[&Some(parent.as_str())]
            .iter()
            .map(|object| object.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(children, [first, second]);
    }

    #[test]
    fn visible_rows_cover_the_viewport_and_stay_inside_the_list() {
        assert_eq!(visible_rows(0.0, 240.0, 24.0, 10_000), 0..10);
        // Частично видимые строки сверху и снизу входят в диапазон.
        assert_eq!(visible_rows(25.0, 241.0, 24.0, 10_000), 1..11);
        // Размер диапазона не зависит от числа строк, пока список выше окна.
        assert_eq!(visible_rows(2_400.0, 2_640.0, 24.0, 1_000).len(), 10);
        assert_eq!(visible_rows(2_400.0, 2_640.0, 24.0, 10_000).len(), 10);
        // Короткий список, область выше списка, прокрутка дальше конца и пустой список.
        assert_eq!(visible_rows(-50.0, 240.0, 24.0, 3), 0..3);
        assert_eq!(visible_rows(-50.0, -10.0, 24.0, 3), 0..0);
        assert!(visible_rows(500.0, 740.0, 24.0, 3).is_empty());
        assert!(visible_rows(0.0, 240.0, 24.0, 0).is_empty());
    }

    #[test]
    fn filter_keeps_matches_and_their_ancestors_ignoring_case() {
        let mut scene = EditorScene::new_untitled().unwrap();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        scene
            .edit_object(&child, None, |object| {
                object.name = Some("Wheel Front".to_owned());
                Ok(())
            })
            .unwrap();
        let objects = &scene.document().objects;
        let visible = filter_visible(objects, "wheel");
        assert_eq!(visible, HashSet::from([parent.clone(), child.clone()]));
        // Совпадение по id тоже учитывается; соседние ветки не показываются.
        assert_eq!(
            filter_visible(objects, "SUN"),
            HashSet::from(["sun".to_owned()])
        );
        assert!(filter_visible(objects, "missing").is_empty());
    }
}
