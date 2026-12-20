//! Non-blocking launch of the chosen code editor ([`crate::ide`]) or the platform's default
//! text editor for source assets.

use crate::project::OpenProject;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorPlatform {
    Macos,
    Windows,
    Other,
}

#[derive(Debug, Eq, PartialEq)]
pub struct CommandSpec {
    pub program: &'static str,
    pub args: Vec<OsString>,
}

pub fn command_spec(path: &Path, platform: EditorPlatform) -> CommandSpec {
    match platform {
        EditorPlatform::Macos => CommandSpec {
            program: "open",
            args: vec![OsString::from("-t"), path.as_os_str().to_owned()],
        },
        EditorPlatform::Windows => CommandSpec {
            program: "notepad.exe",
            args: vec![path.as_os_str().to_owned()],
        },
        EditorPlatform::Other => CommandSpec {
            program: "xdg-open",
            args: vec![path.as_os_str().to_owned()],
        },
    }
}

/// Команда, открывающая каталог в файловом менеджере ОС: Explorer или Finder.
pub fn file_manager_spec(dir: &Path, platform: EditorPlatform) -> CommandSpec {
    let program = match platform {
        EditorPlatform::Macos => "open",
        EditorPlatform::Windows => "explorer.exe",
        EditorPlatform::Other => "xdg-open",
    };
    CommandSpec {
        program,
        args: vec![dir.as_os_str().to_owned()],
    }
}

pub(crate) fn host_platform() -> EditorPlatform {
    if cfg!(target_os = "macos") {
        EditorPlatform::Macos
    } else if cfg!(target_os = "windows") {
        EditorPlatform::Windows
    } else {
        EditorPlatform::Other
    }
}

fn spec_command(spec: CommandSpec) -> Command {
    let mut command = Command::new(spec.program);
    command.args(spec.args);
    command
}

/// Builds the command requested by the editor's host platform without invoking a shell.
pub fn text_editor_command(path: &Path) -> Command {
    spec_command(command_spec(path, host_platform()))
}

/// Открывает каталог в файловом менеджере ОС, не дожидаясь его. Код завершения не
/// проверяется: `explorer.exe` возвращает 1 и при успешном открытии.
pub fn open_in_file_manager(dir: &Path) -> Result<(), String> {
    let mut child = spec_command(file_manager_spec(dir, host_platform()))
        .spawn()
        .map_err(|error| format!("{}: {error}", dir.display()))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Сообщение для журнала, если редактор завершился с ошибкой или ожидание его процесса не удалось.
fn exit_message(path: &Path, result: std::io::Result<ExitStatus>) -> Option<String> {
    match result {
        Ok(status) if status.success() => None,
        Ok(status) => Some(format!(
            "{}: внешний редактор завершился с ошибкой: {status}",
            path.display()
        )),
        Err(error) => Some(format!("{}: {error}", path.display())),
    }
}

#[derive(Default)]
pub struct ExternalEditor {
    sender: Option<Sender<String>>,
    receiver: Option<Receiver<String>>,
    /// Редактор кода из Preferences; `None` — системный текстовый редактор.
    pub ide: Option<crate::ide::Ide>,
}

impl ExternalEditor {
    pub fn open(&mut self, project: &OpenProject, asset_path: &str) -> Result<(), String> {
        let path = project
            .assets_dir
            .resolve(asset_path)
            .map_err(|error| format!("{asset_path}: {error}"))?;
        let mut command = match &self.ide {
            Some(ide) => {
                let (program, args) =
                    crate::ide::ide_command(ide, host_platform(), &project.root, &path);
                let mut command = Command::new(program);
                command.args(args);
                command
            }
            None => text_editor_command(&path),
        };
        let child = command
            .spawn()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        self.wait_for(child, path);
        Ok(())
    }

    fn wait_for(&mut self, mut child: Child, path: std::path::PathBuf) {
        let (sender, receiver) = self
            .sender
            .take()
            .zip(self.receiver.take())
            .unwrap_or_else(mpsc::channel);
        self.sender = Some(sender.clone());
        self.receiver = Some(receiver);
        std::thread::spawn(move || {
            if let Some(message) = exit_message(&path, child.wait()) {
                let _ = sender.send(message);
            }
        });
    }

    pub fn drain_errors(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        let Some(receiver) = &self.receiver else {
            return errors;
        };
        while let Ok(error) = receiver.try_recv() {
            errors.push(error);
        }
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_manager_opens_the_folder_with_the_platform_browser() {
        let dir = Path::new("C:/Game Project/Assets/scenes");
        for (platform, program) in [
            (EditorPlatform::Windows, "explorer.exe"),
            (EditorPlatform::Macos, "open"),
            (EditorPlatform::Other, "xdg-open"),
        ] {
            assert_eq!(
                file_manager_spec(dir, platform),
                CommandSpec {
                    program,
                    args: vec![dir.as_os_str().to_owned()],
                }
            );
        }
    }

    #[test]
    fn command_is_platform_specific_and_preserves_path_as_one_argument() {
        let path = Path::new("/tmp/a file.rveshader");
        let mac = command_spec(path, EditorPlatform::Macos);
        assert_eq!(mac.program, "open");
        assert_eq!(mac.args, ["-t", "/tmp/a file.rveshader"]);
        let windows = command_spec(path, EditorPlatform::Windows);
        assert_eq!(windows.program, "notepad.exe");
        assert_eq!(windows.args, ["/tmp/a file.rveshader"]);
        let other = command_spec(path, EditorPlatform::Other);
        assert_eq!(other.program, "xdg-open");
        assert_eq!(other.args, ["/tmp/a file.rveshader"]);
    }

    #[cfg(unix)]
    #[test]
    fn failed_editor_exit_is_reported_and_clean_exit_is_silent() {
        use std::os::unix::process::ExitStatusExt;
        let path = Path::new("/a.rveshader");
        assert_eq!(exit_message(path, Ok(ExitStatus::from_raw(0))), None);
        let message = exit_message(path, Ok(ExitStatus::from_raw(1 << 8))).unwrap();
        assert!(message.starts_with("/a.rveshader:"), "{message}");
        assert!(message.contains("завершился с ошибкой"), "{message}");
    }
}
