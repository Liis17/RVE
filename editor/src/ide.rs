//! Редактор кода для «Open in Editor»: поиск установленных IDE и команда открытия файла.
//!
//! По умолчанию (`IdeSetting::Auto`) выбирается первый найденный редактор: список
//! начинается с Visual Studio Code. Если ничего не найдено, файл открывает системный
//! текстовый редактор (`external_editor::text_editor_command`).

use crate::external_editor::EditorPlatform;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Найденный или сохранённый редактор кода.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Ide {
    pub name: String,
    /// Исполняемый файл, а на macOS — бандл `.app`.
    pub path: PathBuf,
    /// Редактор открывает папку проекта вместе с файлом (VS Code, его форки и Zed).
    #[serde(default)]
    pub opens_folder: bool,
}

/// Выбор редактора кода в Preferences.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IdeSetting {
    /// Первый найденный редактор, VS Code в приоритете.
    #[default]
    Auto,
    /// Системный текстовый редактор по умолчанию.
    System,
    Program(Ide),
}

impl IdeSetting {
    /// Редактор для запуска; `None` — системный текстовый редактор.
    pub fn resolve(&self, detected: &[Ide]) -> Option<Ide> {
        match self {
            Self::Auto => detected.first().cloned(),
            Self::System => None,
            Self::Program(ide) => Some(ide.clone()),
        }
    }
}

/// Известный редактор: имя, относительный путь в каталоге установки и открытие папки.
struct Known {
    name: &'static str,
    relative: &'static str,
    opens_folder: bool,
}

const fn known(name: &'static str, relative: &'static str, opens_folder: bool) -> Known {
    Known {
        name,
        relative,
        opens_folder,
    }
}

/// Порядок задаёт приоритет `IdeSetting::Auto`: VS Code первым.
const WINDOWS_LOCAL: [Known; 4] = [
    known(
        "Visual Studio Code",
        "Programs/Microsoft VS Code/Code.exe",
        true,
    ),
    known("Cursor", "Programs/cursor/Cursor.exe", true),
    known("Windsurf", "Programs/Windsurf/Windsurf.exe", true),
    known("Zed", "Programs/Zed/Zed.exe", true),
];
const WINDOWS_PROGRAM_FILES: [Known; 3] = [
    known("Visual Studio Code", "Microsoft VS Code/Code.exe", true),
    known("Sublime Text", "Sublime Text/sublime_text.exe", false),
    known("Notepad++", "Notepad++/notepad++.exe", false),
];
/// Лаунчеры JetBrains внутри `bin/` каталога установки.
const JETBRAINS_LAUNCHERS: [&str; 3] = ["rustrover64.exe", "clion64.exe", "rider64.exe"];
const MACOS_APPS: [Known; 8] = [
    known("Visual Studio Code", "Visual Studio Code.app", true),
    known("Cursor", "Cursor.app", true),
    known("Windsurf", "Windsurf.app", true),
    known("Zed", "Zed.app", true),
    known("Sublime Text", "Sublime Text.app", false),
    known("RustRover", "RustRover.app", false),
    known("CLion", "CLion.app", false),
    known("Rider", "Rider.app", false),
];
const UNIX_COMMANDS: [Known; 8] = [
    known("Visual Studio Code", "code", true),
    known("Cursor", "cursor", true),
    known("Windsurf", "windsurf", true),
    known("Zed", "zed", true),
    known("Sublime Text", "subl", false),
    known("RustRover", "rustrover", false),
    known("CLion", "clion", false),
    known("Rider", "rider", false),
];

/// Установленные редакторы кода этой машины.
pub fn detect() -> Vec<Ide> {
    detect_in(crate::external_editor::host_platform(), |name| {
        std::env::var_os(name).filter(|value| !value.is_empty())
    })
}

/// Поиск по каталогам из переменных окружения `env`; тесты подставляют свои каталоги.
pub fn detect_in(platform: EditorPlatform, env: impl Fn(&str) -> Option<OsString>) -> Vec<Ide> {
    let mut found = Vec::new();
    let mut push = |name: String, path: PathBuf, opens_folder: bool| {
        if path.exists() && !found.iter().any(|ide: &Ide| ide.name == name) {
            found.push(Ide {
                name,
                path,
                opens_folder,
            });
        }
    };
    match platform {
        EditorPlatform::Windows => {
            let local = env("LOCALAPPDATA").map(PathBuf::from);
            let program_files = ["ProgramFiles", "ProgramFiles(x86)"]
                .into_iter()
                .filter_map(|name| env(name).map(PathBuf::from))
                .collect::<Vec<_>>();
            for item in &WINDOWS_LOCAL {
                if let Some(local) = &local {
                    push(
                        item.name.into(),
                        local.join(item.relative),
                        item.opens_folder,
                    );
                }
            }
            for root in &program_files {
                for item in &WINDOWS_PROGRAM_FILES {
                    push(
                        item.name.into(),
                        root.join(item.relative),
                        item.opens_folder,
                    );
                }
            }
            // JetBrains Toolbox ставит в LOCALAPPDATA/Programs, установщик — в ProgramFiles/JetBrains.
            let jetbrains_roots = local
                .iter()
                .map(|local| local.join("Programs"))
                .chain(program_files.iter().map(|root| root.join("JetBrains")));
            for root in jetbrains_roots {
                for dir in sorted_dirs(&root) {
                    let Some(name) = dir.file_name().map(|name| name.to_string_lossy()) else {
                        continue;
                    };
                    for launcher in JETBRAINS_LAUNCHERS {
                        push(name.to_string(), dir.join("bin").join(launcher), false);
                    }
                }
            }
        }
        EditorPlatform::Macos => {
            let home_apps = env("HOME").map(|home| PathBuf::from(home).join("Applications"));
            let roots = std::iter::once(PathBuf::from("/Applications")).chain(home_apps);
            for root in roots {
                for item in &MACOS_APPS {
                    push(
                        item.name.into(),
                        root.join(item.relative),
                        item.opens_folder,
                    );
                }
            }
        }
        EditorPlatform::Other => {
            let dirs = env("PATH")
                .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
                .unwrap_or_default();
            for item in &UNIX_COMMANDS {
                for dir in &dirs {
                    push(item.name.into(), dir.join(item.relative), item.opens_folder);
                }
            }
        }
    }
    found
}

fn sorted_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    dirs.sort();
    dirs
}

/// Программа и аргументы, открывающие `file` в `ide`; VS Code и Zed получают и папку проекта.
pub fn ide_command(
    ide: &Ide,
    platform: EditorPlatform,
    project_root: &Path,
    file: &Path,
) -> (OsString, Vec<OsString>) {
    let mut targets = Vec::new();
    if ide.opens_folder {
        targets.push(project_root.as_os_str().to_owned());
    }
    targets.push(file.as_os_str().to_owned());
    match platform {
        EditorPlatform::Macos => {
            let mut args = vec![OsString::from("-a"), ide.path.as_os_str().to_owned()];
            args.extend(targets);
            (OsString::from("open"), args)
        }
        EditorPlatform::Windows | EditorPlatform::Other => {
            (ide.path.as_os_str().to_owned(), targets)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn windows_detection_puts_vs_code_first_and_finds_jetbrains_installs() {
        let root = std::env::temp_dir().join(format!("rve-ide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let local = root.join("local");
        let program_files = root.join("pf");
        touch(&program_files.join("Notepad++/notepad++.exe"));
        touch(&local.join("Programs/cursor/Cursor.exe"));
        touch(&local.join("Programs/Microsoft VS Code/Code.exe"));
        touch(&program_files.join("JetBrains/RustRover 2025.1/bin/rustrover64.exe"));
        // Каталог без лаунчера — не редактор.
        std::fs::create_dir_all(program_files.join("JetBrains/Toolbox")).unwrap();
        let env = |name: &str| match name {
            "LOCALAPPDATA" => Some(local.clone().into_os_string()),
            "ProgramFiles" => Some(program_files.clone().into_os_string()),
            _ => None,
        };
        let found = detect_in(EditorPlatform::Windows, env);
        let names = found
            .iter()
            .map(|ide| ide.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "Visual Studio Code",
                "Cursor",
                "Notepad++",
                "RustRover 2025.1"
            ]
        );
        assert!(found[0].opens_folder);
        assert!(!found[2].opens_folder);
        assert_eq!(
            IdeSetting::Auto.resolve(&found).unwrap().name,
            "Visual Studio Code"
        );
        assert_eq!(IdeSetting::System.resolve(&found), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_found_falls_back_to_the_system_editor() {
        let found = detect_in(EditorPlatform::Windows, |_| None);
        assert!(found.is_empty());
        assert_eq!(IdeSetting::Auto.resolve(&found), None);
    }

    #[test]
    fn command_opens_the_project_folder_only_for_editors_that_support_it() {
        let root = Path::new("/games/demo");
        let file = Path::new("/games/demo/Assets/a b.lua");
        let code = Ide {
            name: "Visual Studio Code".into(),
            path: PathBuf::from("C:/Code/Code.exe"),
            opens_folder: true,
        };
        let (program, args) = ide_command(&code, EditorPlatform::Windows, root, file);
        assert_eq!(program, "C:/Code/Code.exe");
        assert_eq!(args, [root.as_os_str(), file.as_os_str()]);
        let sublime = Ide {
            name: "Sublime Text".into(),
            path: PathBuf::from("/Applications/Sublime Text.app"),
            opens_folder: false,
        };
        let (program, args) = ide_command(&sublime, EditorPlatform::Macos, root, file);
        assert_eq!(program, "open");
        assert_eq!(
            args,
            [
                OsString::from("-a"),
                OsString::from("/Applications/Sublime Text.app"),
                file.as_os_str().to_owned()
            ]
        );
    }

    #[test]
    fn setting_round_trips_through_json() {
        for setting in [
            IdeSetting::Auto,
            IdeSetting::System,
            IdeSetting::Program(Ide {
                name: "Zed".into(),
                path: PathBuf::from("/usr/bin/zed"),
                opens_folder: true,
            }),
        ] {
            let json = serde_json::to_string(&setting).unwrap();
            assert_eq!(serde_json::from_str::<IdeSetting>(&json).unwrap(), setting);
        }
    }
}
