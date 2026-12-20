//! Настройки пользователя между запусками: недавние проекты и раскладка панелей.
//!
//! Файл `settings.json` лежит в каталоге настроек ОС (`rve-editor/`). Повреждённое или
//! устаревшее поле заменяется значением по умолчанию и не мешает читать остальные.

use crate::layout::{Tab, default_layout};
use egui_dock::DockState;
use engine_mcp::Permissions;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Сколько недавних проектов хранится.
pub const MAX_RECENT_PROJECTS: usize = 10;
const FILE_NAME: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
    pub port: u16,
    /// [`engine_mcp::token_hash`] токена доступа; в файле хранится только он.
    pub token_hash: String,
    /// Токен открытым текстом, известный только в этом сеансе: после генерации или миграции
    /// старого поля `token`. В файл не записывается; без него клиент подключается токеном,
    /// выданным раньше, а новый получается через Regenerate.
    #[serde(skip_serializing)]
    pub token: String,
    pub permissions: McpPermissionSettings,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 47615,
            token_hash: String::new(),
            token: String::new(),
            permissions: McpPermissionSettings::default(),
        }
    }
}

impl McpSettings {
    pub fn engine_permissions(&self) -> Permissions {
        Permissions {
            edit_scene: self.permissions.edit_scene,
            assets: self.permissions.assets,
            play: self.permissions.play,
            build: self.permissions.build,
        }
    }

    pub fn regenerate_token(&mut self) -> Result<(), String> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut token = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            token.push(HEX[usize::from(byte >> 4)] as char);
            token.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        self.token_hash = engine_mcp::token_hash(&token);
        self.token = token;
        Ok(())
    }

    /// Хеш для токена, введённого вручную или прочитанного из старого `settings.json`, где он
    /// хранился открытым текстом. Сам токен остаётся только в памяти сеанса.
    pub fn hash_known_token(&mut self) {
        if !self.token.is_empty() {
            self.token_hash = engine_mcp::token_hash(&self.token);
        }
    }

    /// Токен открытым текстом известен в этом сеансе: его можно скопировать.
    pub fn token_known(&self) -> bool {
        !self.token.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpPermissionSettings {
    pub edit_scene: bool,
    pub assets: bool,
    pub play: bool,
    pub build: bool,
}

pub const DEFAULT_FOCUS_BORDER: f32 = 2.0;
pub const FOCUS_BORDER_RANGE: std::ops::RangeInclusive<f32> = 1.0..=6.0;

/// System material requested for the editor's main window, applied at startup on Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowBackdrop {
    #[default]
    Solid,
    Mica,
    Acrylic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppearanceSettings {
    pub focus_border: f32,
    pub accent_color: Option<[u8; 3]>,
    pub focus_border_color: Option<[u8; 3]>,
    pub window_backdrop: WindowBackdrop,
}
impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            focus_border: DEFAULT_FOCUS_BORDER,
            accent_color: None,
            focus_border_color: None,
            window_backdrop: WindowBackdrop::Solid,
        }
    }
}

#[derive(Debug, Default)]
pub struct UserSettings {
    pub appearance: AppearanceSettings,
    pub window_size: Option<[u32; 2]>,
    pub scroll_navigation: crate::gestures::ScrollNavigation,
    /// Каталоги проектов, последний открытый — первым.
    pub recent_projects: Vec<PathBuf>,
    /// Раскладка панелей; `None` — раскладка по умолчанию.
    pub layout: Option<DockState<Tab>>,
    pub pinned_tabs: std::collections::BTreeSet<Tab>,
    pub mcp: McpSettings,
    /// Play в отдельном процессе `rve-player`; `false` — встроенный Play.
    pub play_in_process: bool,
    /// Редактор кода для «Open in Editor».
    pub ide: crate::ide::IdeSetting,
}

impl UserSettings {
    /// Поднимает проект в начало списка недавних без повторов.
    pub fn remember_project(recent: &mut Vec<PathBuf>, dir: PathBuf) {
        recent.retain(|known| known != &dir);
        recent.insert(0, dir);
        recent.truncate(MAX_RECENT_PROJECTS);
    }

    /// Сохранённая раскладка, если в ней нет повторяющихся панелей, иначе раскладка по умолчанию.
    pub fn layout_or_default(&self) -> DockState<Tab> {
        self.layout
            .as_ref()
            .filter(|layout| has_unique_tabs(layout))
            .cloned()
            .unwrap_or_else(default_layout)
    }
}

fn has_unique_tabs(layout: &DockState<Tab>) -> bool {
    Tab::ALL.iter().all(|tab| {
        layout
            .iter_all_tabs()
            .filter(|(_, open)| *open == tab)
            .count()
            <= 1
    })
}

/// Каталог настроек ОС: `%APPDATA%`, `~/Library/Application Support` или `$XDG_CONFIG_HOME`.
pub fn config_dir() -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if cfg!(target_os = "windows") {
        env("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        env("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|home| PathBuf::from(home).join(".config")))
    }
}

/// Файл настроек в заданном каталоге; тесты передают изолированный каталог.
pub struct SettingsStore {
    file: PathBuf,
}

impl SettingsStore {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            file: dir.join(FILE_NAME),
        }
    }

    pub fn default_location() -> Option<Self> {
        Some(Self::in_dir(&config_dir()?.join("rve-editor")))
    }

    /// Читает настройки. Отсутствующий файл — не ошибка; иначе вместе с настройками
    /// возвращается описание проблемы для Console.
    pub fn load(&self) -> (UserSettings, Option<String>) {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (UserSettings::default(), None);
            }
            Err(error) => {
                let message = format!("{}: {error}", self.file.display());
                return (UserSettings::default(), Some(message));
            }
        };
        let value = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("{}: {error}; настройки сброшены", self.file.display());
                return (UserSettings::default(), Some(message));
            }
        };
        let mut problems = Vec::new();
        let settings = UserSettings {
            appearance: AppearanceSettings {
                accent_color: field(&value, "accent_color", &mut problems),
                focus_border_color: field(&value, "focus_border_color", &mut problems),
                window_backdrop: field(&value, "window_backdrop", &mut problems)
                    .unwrap_or_default(),
                focus_border: field(&value, "focus_border", &mut problems)
                    .filter(|width| FOCUS_BORDER_RANGE.contains(width))
                    .unwrap_or(DEFAULT_FOCUS_BORDER),
            },
            window_size: field(&value, "window_size", &mut problems)
                .filter(|size: &[u32; 2]| size.iter().all(|d| *d > 0)),
            recent_projects: field(&value, "recent_projects", &mut problems).unwrap_or_default(),
            scroll_navigation: field(&value, "scroll_navigation", &mut problems)
                .unwrap_or_default(),
            layout: field(&value, "layout", &mut problems),
            pinned_tabs: field(&value, "pinned_tabs", &mut problems).unwrap_or_default(),
            play_in_process: field(&value, "play_in_process", &mut problems).unwrap_or_default(),
            ide: field(&value, "ide", &mut problems).unwrap_or_default(),
            mcp: field(&value, "mcp", &mut problems)
                .map(|mut mcp: McpSettings| {
                    mcp.hash_known_token();
                    mcp
                })
                .unwrap_or_default(),
        };
        let message = (!problems.is_empty()).then(|| {
            format!(
                "{}: {}; поля сброшены",
                self.file.display(),
                problems.join(", ")
            )
        });
        (settings, message)
    }

    /// Записывает настройки атомарно, создавая каталог при необходимости.
    pub fn save(&self, settings: &UserSettings) -> Result<(), String> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        }
        let value = serde_json::json!({
            "focus_border": settings.appearance.focus_border,
            "accent_color": settings.appearance.accent_color,
            "focus_border_color": settings.appearance.focus_border_color,
            "window_backdrop": settings.appearance.window_backdrop,
            "window_size": settings.window_size,
            "recent_projects": settings.recent_projects,
            "layout": settings.layout,
            "pinned_tabs": settings.pinned_tabs,
            "scroll_navigation": settings.scroll_navigation,
            "mcp": settings.mcp,
            "play_in_process": settings.play_in_process,
            "ide": settings.ide,
        });
        let text = serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?;
        write_private(&self.file, text.as_bytes())
    }
}

/// Атомарная запись `settings.json`; на unix временный файл создаётся сразу с правами 0600.
/// Токен MCP хранится только хешем, поэтому файл не даёт доступа к серверу; права
/// ограничиваются как дополнительная защита настроек пользователя.
#[cfg(unix)]
fn write_private(file: &Path, contents: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let describe = |error: std::io::Error| format!("{}: {error}", file.display());
    let name = file
        .file_name()
        .ok_or_else(|| format!("{}: нет имени файла", file.display()))?;
    let mut temporary_name = name.to_owned();
    temporary_name.push(".tmp");
    let temporary = file.with_file_name(temporary_name);
    let _ = std::fs::remove_file(&temporary);
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(describe)?;
    if let Err(error) = output.write_all(contents) {
        let _ = std::fs::remove_file(&temporary);
        return Err(describe(error));
    }
    drop(output);
    std::fs::rename(&temporary, file).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        describe(error)
    })
}

#[cfg(not(unix))]
fn write_private(file: &Path, contents: &[u8]) -> Result<(), String> {
    crate::scene_edit::write_atomic(file, contents)
}

/// Поле настроек; неразборчивое значение пропускается с записью в `problems`.
fn field<T: serde::de::DeserializeOwned>(
    value: &serde_json::Value,
    name: &str,
    problems: &mut Vec<String>,
) -> Option<T> {
    let field = value.get(name).filter(|field| !field.is_null())?.clone();
    match serde_json::from_value(field) {
        Ok(parsed) => Some(parsed),
        Err(error) => {
            problems.push(format!("{name}: {error}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::EditorTabs;
    use crate::state::EditorState;
    use egui_dock::DockArea;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "rve-editor-settings-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tabs(layout: &DockState<Tab>) -> Vec<Tab> {
        layout.iter_all_tabs().map(|(_, tab)| *tab).collect()
    }

    #[test]
    fn appearance_colors_load_independently_and_round_trip_without_migration() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let store = SettingsStore::in_dir(&dir.0);
        for (input, accent, border, invalid) in [
            (r#"{"focus_border":3.5}"#, None, None, false),
            (
                r#"{"focus_border":3.5,"accent_color":null,"focus_border_color":null}"#,
                None,
                None,
                false,
            ),
            (
                r#"{"focus_border":3.5,"accent_color":[256,12,5],"focus_border_color":[1,2,3]}"#,
                None,
                Some([1, 2, 3]),
                true,
            ),
            (
                r#"{"focus_border":3.5,"accent_color":[255,0,123],"focus_border_color":"red"}"#,
                Some([255, 0, 123]),
                None,
                true,
            ),
            (
                r#"{"focus_border":3.5,"accent_color":[1,2,3,4],"focus_border_color":[-1,0,0]}"#,
                None,
                None,
                true,
            ),
        ] {
            std::fs::write(&store.file, input).unwrap();
            let (settings, warning) = store.load();
            assert_eq!(
                settings.appearance,
                AppearanceSettings {
                    focus_border: 3.5,
                    accent_color: accent,
                    focus_border_color: border,
                    window_backdrop: WindowBackdrop::Solid,
                }
            );
            assert_eq!(warning.is_some(), invalid);
            store.save(&settings).unwrap();
            let (again, warn) = store.load();
            assert_eq!(again.appearance, settings.appearance);
            assert!(warn.is_none());
        }
    }

    #[test]
    fn window_backdrop_modes_round_trip_with_legacy_and_invalid_values_falling_back_to_solid() {
        let dir = TempDir::new();
        let store = SettingsStore::in_dir(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        for (input, expected, warning) in [
            ("{}", WindowBackdrop::Solid, false),
            (r#"{"window_backdrop":null}"#, WindowBackdrop::Solid, false),
            (
                r#"{"window_backdrop":"solid"}"#,
                WindowBackdrop::Solid,
                false,
            ),
            (r#"{"window_backdrop":"mica"}"#, WindowBackdrop::Mica, false),
            (
                r#"{"window_backdrop":"acrylic"}"#,
                WindowBackdrop::Acrylic,
                false,
            ),
            (
                r#"{"window_backdrop":"unknown","accent_color":[1,2,3]}"#,
                WindowBackdrop::Solid,
                true,
            ),
            (
                r#"{"window_backdrop":42,"accent_color":[1,2,3]}"#,
                WindowBackdrop::Solid,
                true,
            ),
        ] {
            std::fs::write(&store.file, input).unwrap();
            let (settings, problem) = store.load();
            assert_eq!(settings.appearance.window_backdrop, expected);
            assert_eq!(problem.is_some(), warning);
            if warning {
                assert_eq!(settings.appearance.accent_color, Some([1, 2, 3]));
            }
            store.save(&settings).unwrap();
            let (loaded, problem) = store.load();
            assert_eq!(loaded.appearance, settings.appearance);
            assert!(problem.is_none());
        }
    }

    #[test]
    fn play_in_process_is_off_for_old_files_and_survives_a_save() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let store = SettingsStore::in_dir(&dir.0);
        std::fs::write(&store.file, r#"{"recent_projects": []}"#).unwrap();
        let (old, message) = store.load();
        assert!(!old.play_in_process);
        assert!(message.is_none());

        let enabled = UserSettings {
            play_in_process: true,
            ..UserSettings::default()
        };
        store.save(&enabled).unwrap();
        let (reloaded, message) = store.load();
        assert!(reloaded.play_in_process);
        assert!(message.is_none());
    }

    #[test]
    fn missing_file_gives_defaults_without_a_message() {
        let dir = TempDir::new();
        let (settings, message) = SettingsStore::in_dir(&dir.0).load();
        assert_eq!(settings.appearance.focus_border, DEFAULT_FOCUS_BORDER);
        assert!(settings.recent_projects.is_empty());
        assert!(settings.layout.is_none());
        assert!(settings.pinned_tabs.is_empty());
        assert_eq!(message, None);
    }

    #[test]
    fn settings_round_trip_including_a_layout_used_by_the_interface() {
        let dir = TempDir::new();
        let store = SettingsStore::in_dir(&dir.0.join("nested"));
        // Раскладка после кадра UI содержит вычисленные прямоугольники панелей.
        let mut layout = default_layout();
        let ctx = egui::Context::default();
        let mut state = EditorState::new(None);
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                DockArea::new(&mut layout).show_inside(ui, &mut EditorTabs { state: &mut state });
            });
            output.textures_delta.clear();
        }
        // Закрытая панель не должна вернуться после перезапуска.
        let console = layout.find_tab(&Tab::Console).unwrap();
        layout.remove_tab(console);
        let settings = UserSettings {
            recent_projects: vec![PathBuf::from("a"), PathBuf::from("b")],
            window_size: Some([1100, 780]),
            appearance: AppearanceSettings {
                focus_border: 4.0,
                accent_color: Some([9, 102, 235]),
                focus_border_color: Some([74, 93, 15]),
                window_backdrop: WindowBackdrop::Acrylic,
            },
            scroll_navigation: crate::gestures::ScrollNavigation::Trackpad,
            pinned_tabs: [Tab::Scene, Tab::Project].into_iter().collect(),
            layout: Some(layout.clone()),
            ide: crate::ide::IdeSetting::System,
            ..UserSettings::default()
        };
        store.save(&settings).unwrap();
        let (loaded, message) = store.load();
        assert_eq!(message, None);
        assert_eq!(loaded.appearance, settings.appearance);
        assert_eq!(loaded.window_size, Some([1100, 780]));
        assert_eq!(loaded.ide, crate::ide::IdeSetting::System);
        assert_eq!(loaded.recent_projects, settings.recent_projects);
        assert_eq!(loaded.scroll_navigation, settings.scroll_navigation);
        assert_eq!(tabs(&loaded.layout_or_default()), tabs(&layout));
        assert_eq!(loaded.pinned_tabs, settings.pinned_tabs);
        assert!(
            !std::fs::read_dir(dir.0.join("nested"))
                .unwrap()
                .any(|entry| {
                    entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .ends_with(".tmp")
                })
        );
    }

    #[test]
    fn layout_saved_without_material_preview_loads_and_renders() {
        let dir = TempDir::new();
        let store = SettingsStore::in_dir(&dir.0);
        let ctx = egui::Context::default();
        let mut state = EditorState::new(None);
        let render = |layout: &mut DockState<Tab>, state: &mut EditorState| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                DockArea::new(layout).show_inside(ui, &mut EditorTabs { state });
            });
            output.textures_delta.clear();
        };
        // Сохраняется раскладка после кадров UI: без них доли панелей не вычислены.
        let mut layout = default_layout();
        render(&mut layout, &mut state);
        render(&mut layout, &mut state);
        let preview = layout.find_tab(&Tab::MaterialPreview).unwrap();
        layout.remove_tab(preview);
        store
            .save(&UserSettings {
                layout: Some(layout.clone()),
                ..UserSettings::default()
            })
            .unwrap();

        let (loaded, message) = store.load();
        assert_eq!(message, None);
        let mut loaded = loaded.layout_or_default();
        assert_eq!(tabs(&loaded), tabs(&layout));
        assert!(!crate::layout::is_open(&loaded, Tab::MaterialPreview));
        // `ui::show` сбрасывает флаг каждый кадр; здесь его сбрасываем сами перед проверкой.
        state.material_preview.visible = false;
        render(&mut loaded, &mut state);
        assert!(!state.material_preview.visible);
    }

    #[test]
    fn corrupt_file_or_field_falls_back_to_defaults_with_a_message() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let store = SettingsStore::in_dir(&dir.0);
        std::fs::write(dir.0.join(FILE_NAME), "{ not json").unwrap();
        let (settings, message) = store.load();
        assert!(settings.recent_projects.is_empty());
        assert!(message.unwrap().contains("сброшены"));

        std::fs::write(
            dir.0.join(FILE_NAME),
            r#"{"recent_projects": ["kept"], "layout": {"surfaces": 5}}"#,
        )
        .unwrap();
        let (settings, message) = store.load();
        assert_eq!(settings.recent_projects, [PathBuf::from("kept")]);
        assert!(settings.layout.is_none());
        assert!(message.unwrap().contains("layout"));
    }

    #[test]
    fn corrupt_mcp_field_resets_only_mcp_settings() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let store = SettingsStore::in_dir(&dir.0);
        std::fs::write(
            dir.0.join(FILE_NAME),
            r#"{"recent_projects":["kept"],"mcp":{"enabled":"yes"}}"#,
        )
        .unwrap();

        let (settings, message) = store.load();

        assert_eq!(settings.recent_projects, [PathBuf::from("kept")]);
        assert!(!settings.mcp.enabled);
        assert_eq!(settings.mcp.port, 47615);
        assert!(message.unwrap().contains("mcp"));
    }

    #[test]
    fn mcp_settings_are_off_by_default_and_round_trip() {
        let dir = TempDir::new();
        let store = SettingsStore::in_dir(&dir.0);
        let mut settings = UserSettings::default();
        assert!(!settings.mcp.enabled);
        assert_eq!(settings.mcp.port, 47615);
        settings.mcp.enabled = true;
        settings.mcp.regenerate_token().unwrap();
        settings.mcp.permissions.edit_scene = true;

        store.save(&settings).unwrap();
        let text = std::fs::read_to_string(dir.0.join(FILE_NAME)).unwrap();
        assert!(
            !text.contains(&settings.mcp.token),
            "токен не пишется в файл"
        );
        let (loaded, message) = store.load();

        assert!(loaded.mcp.enabled);
        assert_eq!(loaded.mcp.port, 47615);
        assert_eq!(loaded.mcp.token_hash, settings.mcp.token_hash);
        assert!(!loaded.mcp.token_known());
        assert!(loaded.mcp.permissions.edit_scene);
        assert_eq!(message, None);
    }

    #[cfg(unix)]
    #[test]
    fn settings_file_holding_the_mcp_token_is_readable_only_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        // A temporary file left with wider permissions must not be reused for the token.
        let leftover = dir.0.join(format!("{FILE_NAME}.tmp"));
        std::fs::write(&leftover, "old").unwrap();
        std::fs::set_permissions(&leftover, std::fs::Permissions::from_mode(0o644)).unwrap();
        let store = SettingsStore::in_dir(&dir.0);
        let mut settings = UserSettings::default();
        settings.mcp.regenerate_token().unwrap();
        store.save(&settings).unwrap();
        let mode = std::fs::metadata(dir.0.join(FILE_NAME))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn legacy_plaintext_token_is_migrated_to_a_hash_and_dropped_on_save() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(
            dir.0.join(FILE_NAME),
            r#"{"mcp":{"enabled":true,"port":47615,"token":"legacy-token"}}"#,
        )
        .unwrap();
        let store = SettingsStore::in_dir(&dir.0);
        let (loaded, message) = store.load();
        assert_eq!(message, None);
        assert_eq!(
            loaded.mcp.token_hash,
            engine_mcp::token_hash("legacy-token")
        );
        assert!(
            loaded.mcp.token_known(),
            "токен можно скопировать до конца сеанса"
        );
        store.save(&loaded).unwrap();
        let text = std::fs::read_to_string(dir.0.join(FILE_NAME)).unwrap();
        assert!(!text.contains("legacy-token"));
        assert!(text.contains(&engine_mcp::token_hash("legacy-token")));
    }

    #[test]
    fn regenerated_mcp_token_is_32_bytes_of_lowercase_hex() {
        let mut settings = McpSettings::default();
        settings.regenerate_token().unwrap();
        assert_eq!(settings.token_hash, engine_mcp::token_hash(&settings.token));
        assert_eq!(settings.token.len(), 64);
        assert!(
            settings
                .token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
    }

    #[test]
    fn layout_with_duplicate_panels_is_replaced_by_the_default() {
        let mut layout = DockState::new(vec![Tab::Scene, Tab::Scene]);
        layout.push_to_first_leaf(Tab::Console);
        let settings = UserSettings {
            recent_projects: Vec::new(),
            scroll_navigation: crate::gestures::ScrollNavigation::Trackpad,
            layout: Some(layout),
            ..UserSettings::default()
        };
        assert_eq!(tabs(&settings.layout_or_default()), tabs(&default_layout()));
    }

    #[test]
    fn remembered_projects_move_to_the_front_without_duplicates_and_are_capped() {
        let mut recent = Vec::new();
        for index in 0..MAX_RECENT_PROJECTS + 3 {
            UserSettings::remember_project(&mut recent, PathBuf::from(format!("p{index}")));
        }
        assert_eq!(recent.len(), MAX_RECENT_PROJECTS);
        UserSettings::remember_project(&mut recent, PathBuf::from("p5"));
        assert_eq!(recent[0], PathBuf::from("p5"));
        assert_eq!(
            recent
                .iter()
                .filter(|path| path.as_path() == Path::new("p5"))
                .count(),
            1
        );
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    #[test]
    fn invalid_navigation_reports_problem() {
        let mut problems = Vec::new();
        let mode: crate::gestures::ScrollNavigation = field(
            &serde_json::json!({"scroll_navigation": "broken"}),
            "scroll_navigation",
            &mut problems,
        )
        .unwrap_or_default();
        assert_eq!(mode, crate::gestures::ScrollNavigation::Auto);
        assert!(problems[0].contains("scroll_navigation"));
    }
}
