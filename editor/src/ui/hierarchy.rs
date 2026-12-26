//! Панель Hierarchy: дерево объектов сцены.

use super::workspace_chrome as chrome;
use crate::icons::{IconCache, object_icon};
use crate::scene_edit::{EditorScene, NewObject};
use crate::state::{Action, AssetDrag, EditorState, ObjectDrag, RenameFocus};
use crate::ui::scene_view;
use engine_scene::SceneObject;
use std::collections::{HashMap, HashSet};

/// Опорная строка диапазона и неизменное исходное выделение жеста рамкой.
#[derive(Default)]
pub struct HierarchySelection {
    anchor: Option<String>,
    // Начало в координатах содержимого ScrollArea, а не окна.
    marquee: Option<(egui::Vec2, Vec<String>)>,
}

type Rows = Vec<(String, egui::Rect)>;

impl HierarchySelection {
    fn click(
        &mut self,
        scene: &mut EditorScene,
        id: &str,
        modifiers: egui::Modifiers,
        rows: &Rows,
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
                .and_then(|a| rows.iter().position(|(row, _)| row == a))
            && let Some(to) = rows.iter().position(|(row, _)| row == id)
        {
            let mut next = if toggle {
                scene.selected_ids().to_vec()
            } else {
                Vec::new()
            };
            let mut included: HashSet<String> = next.iter().cloned().collect();
            for (row, _) in &rows[from.min(to)..=from.max(to)] {
                if row != id && included.insert(row.clone()) {
                    next.push(row.clone());
                }
            }
            next.retain(|row| row != id);
            next.push(id.to_owned()); // Активна именно нажатая строка, даже при выборе вверх.
            self.anchor.get_or_insert_with(|| rows[from].0.clone());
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
    let mut rows = Rows::new();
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
    let inactive = scene.inactive_in_hierarchy();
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
                inactive: &inactive,
            };
            if let Some(roots) = children.get(&None) {
                for object in roots.iter().filter(|object| tree.is_visible(object)) {
                    tree.row(ui, object, &mut commands, &mut rows);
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
                for (id, row_rect) in &rows {
                    if row_rect.intersects(rect) && included.insert(id) {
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
        });
    });
    for command in commands {
        apply(state, command, &rows);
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
    /// Объекты, которые неактивны сами или через предка; их подписи приглушены.
    inactive: &'a HashSet<String>,
}

impl TreeContext<'_> {
    fn is_visible(&self, object: &SceneObject) -> bool {
        self.visible
            .is_none_or(|visible| visible.contains(&object.id))
            || self.rename_path.contains(object.id.as_str())
    }

    fn row(
        &self,
        ui: &mut egui::Ui,
        object: &SceneObject,
        commands: &mut Vec<Command>,
        rows: &mut Rows,
    ) {
        let children = self
            .children
            .get(&Some(object.id.as_str()))
            .map(|children| {
                children
                    .iter()
                    .filter(|child| self.is_visible(child))
                    .collect::<Vec<_>>()
            });
        match children {
            Some(children) if !children.is_empty() => {
                // При фильтре узлы раскрыты, а свёрнутость обычного дерева не меняется.
                let salt = if self.visible.is_some() {
                    "hierarchy_filtered"
                } else {
                    "hierarchy"
                };
                let id = ui.make_persistent_id((salt, &object.id));
                let mut node = egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    id,
                    true,
                );
                if self.rename_focus.is_some() && self.rename_path.contains(object.id.as_str()) {
                    node.set_open(true);
                }
                node.show_header(ui, |ui| self.label(ui, object, commands, rows))
                    .body(|ui| {
                        for child in children {
                            self.row(ui, child, commands, rows);
                        }
                    });
            }
            _ => {
                ui.horizontal(|ui| {
                    // Отступ совпадает с шириной стрелки сворачивания.
                    ui.add_space(ui.spacing().indent);
                    self.label(ui, object, commands, rows);
                });
            }
        }
    }

    fn label(
        &self,
        ui: &mut egui::Ui,
        object: &SceneObject,
        commands: &mut Vec<Command>,
        rows: &mut Rows,
    ) {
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
            return;
        }
        let selected = self.scene.is_selected(&object.id);
        let instance = self.scene.instance(&object.id);
        let part = self.scene.is_prefab_part(&object.id);
        // Корень экземпляра помечен значком, объекты префаба — цветом, как в Unity.
        let prefab_icon = instance.and_then(|_| self.icons.get("prefab"));
        let mut text = egui::RichText::new(if instance.is_some() && prefab_icon.is_none() {
            format!("📦 {}", row_name(object))
        } else {
            row_name(object).to_owned()
        });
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
        if self.inactive.contains(&object.id) {
            text = if selected {
                text.italics()
            } else {
                text.weak()
            };
        }
        let image = prefab_icon.or_else(|| self.icons.get(object_icon(object)));
        let response = chrome::tree_row(ui, image, text, selected);
        rows.push((object.id.clone(), response.rect));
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
    }
}

fn apply(state: &mut EditorState, command: Command, rows: &Rows) {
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
                Some(_) => [0.0; 3],
                None => state.camera.target.to_array(),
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
