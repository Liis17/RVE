//! Cut, Copy и Paste объектов сцены через системный буфер обмена.
//! Горячие клавиши и меню Edit ставят в очередь одни и те же команды.

use crate::scene_edit::{objects_from_clipboard, objects_to_clipboard};
use crate::state::EditorState;
use std::collections::HashSet;

/// Команда буфера обмена; приложение выполняет её перед следующим кадром.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardCommand {
    Cut,
    Copy,
    Paste,
    /// Проверить, лежат ли в буфере объекты: от этого зависит пункт Paste.
    Refresh,
}

/// Текст системного буфера обмена.
pub trait TextClipboard {
    fn text(&mut self) -> Result<String, String>;
    fn set_text(&mut self, text: &str) -> Result<(), String>;
}

/// Буфер обмена ОС. В отличие от буфера egui-winit сообщает об ошибке записи:
/// без этого Cut удалил бы объекты, которые не попали в буфер.
pub struct SystemClipboard;

impl TextClipboard for SystemClipboard {
    fn text(&mut self) -> Result<String, String> {
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.get_text())
            .map_err(|error| error.to_string())
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text))
            .map_err(|error| error.to_string())
    }
}

/// Команды сцены не действуют, пока клавиатуру и панели занимает UI Editor.
fn scene_is_target(state: &EditorState) -> bool {
    !(state.ui_authoring && state.ui_document.is_some())
}

/// Copy не меняет сцену и поэтому доступен и в Play.
pub fn can_copy(state: &EditorState) -> bool {
    scene_is_target(state)
        && state
            .scene
            .as_ref()
            .is_some_and(|scene| !scene.selection_roots().is_empty())
}

pub fn can_cut(state: &EditorState) -> bool {
    !state.is_playing() && !state.asset_preview() && can_copy(state)
}

fn can_edit(state: &EditorState) -> bool {
    !state.is_playing() && !state.asset_preview() && state.scene.is_some() && scene_is_target(state)
}

/// Доступность пункта Paste по последней проверке буфера.
pub fn can_paste(state: &EditorState) -> bool {
    state.clipboard_has_objects && can_edit(state)
}

pub fn run(state: &mut EditorState, command: ClipboardCommand, clipboard: &mut dyn TextClipboard) {
    match command {
        ClipboardCommand::Refresh => {
            state.clipboard_has_objects = clipboard
                .text()
                .is_ok_and(|text| matches!(objects_from_clipboard(&text), Some(Ok(_))));
        }
        ClipboardCommand::Copy if can_copy(state) => {
            if let Err(error) = copy(state, clipboard, false) {
                state.log.error(format!("Copy: {error}"));
            }
        }
        ClipboardCommand::Cut if can_cut(state) => match copy(state, clipboard, true) {
            Ok(()) => {
                state.edit_scene(|scene| scene.delete_selection());
            }
            Err(error) => state.log.error(format!("Cut: {error}")),
        },
        ClipboardCommand::Paste if can_edit(state) => match clipboard.text() {
            Ok(text) => match objects_from_clipboard(&text) {
                // Чужой текст игнорируется.
                None => {}
                Some(Ok(objects)) => {
                    state.edit_scene(|scene| scene.insert_copies(objects));
                }
                Some(Err(error)) => state.log.error(error),
            },
            Err(error) => state.log.error(format!("Paste: {error}")),
        },
        ClipboardCommand::Copy | ClipboardCommand::Cut | ClipboardCommand::Paste => {}
    }
}

/// Кладёт выделенные поддеревья в буфер. `complete` требует, чтобы копия содержала всё, что
/// удалит Cut: экземпляры префабов внутри поддерева буфер не хранит.
fn copy(
    state: &EditorState,
    clipboard: &mut dyn TextClipboard,
    complete: bool,
) -> Result<(), String> {
    let scene = state.scene.as_ref().ok_or("сцена не открыта")?;
    let objects = scene.subtrees(&scene.selection_roots())?;
    if complete {
        let copied = objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<HashSet<_>>();
        let lost = scene.view().objects.iter().find(|object| {
            !copied.contains(object.id.as_str())
                && object
                    .parent
                    .as_deref()
                    .is_some_and(|parent| copied.contains(parent))
        });
        if let Some(lost) = lost {
            return Err(format!(
                "экземпляр префаба {:?} нельзя скопировать в буфер обмена; объекты не удалены",
                lost.id
            ));
        }
    }
    clipboard.set_text(&objects_to_clipboard(&objects)?)
}
