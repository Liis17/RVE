//! Черновик общих параметров проекта и его `bootstrap.rves`.

use engine_files::VirtualPath;
use engine_project::{BootstrapConfig, BootstrapFogQuality, ProjectSettings};
use std::fs;
use std::path::{Path, PathBuf};

const PROJECT_FILE: &str = "project.rveproject";
const BOOTSTRAP_FILE: &str = "bootstrap.rves";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectGeneralDraft {
    root: PathBuf,
    name: String,
    developer: String,
    icon: Option<String>,
    start_scene: String,
    /// `None` — параметра нет в файле, действует значение по умолчанию.
    fog_quality: Option<BootstrapFogQuality>,
    saved_name: String,
    saved_developer: String,
    saved_icon: Option<String>,
    saved_start_scene: String,
    saved_fog_quality: Option<BootstrapFogQuality>,
    saved_bootstrap: Option<String>,
    pub error: Option<String>,
}

impl ProjectGeneralDraft {
    pub fn open(root: &Path, settings: &ProjectSettings) -> Result<Self, String> {
        let bootstrap_path = root.join(BOOTSTRAP_FILE);
        let bootstrap_text = match fs::read_to_string(&bootstrap_path) {
            Ok(contents) => Some(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("{}: {error}", bootstrap_path.display())),
        };
        let bootstrap = match &bootstrap_text {
            Some(contents) => BootstrapConfig::parse(contents)?,
            None => BootstrapConfig::default(),
        };
        let start_scene = settings
            .starting_scene()
            .ok_or_else(|| "В проекте не указана стартовая сцена".to_owned())?
            .to_owned();
        let name = settings.name.clone();
        let developer = settings.developer.clone().unwrap_or_default();
        let icon = bootstrap.app_icon;
        Ok(Self {
            root: root.to_path_buf(),
            saved_name: name.clone(),
            saved_developer: developer.clone(),
            saved_icon: icon.clone(),
            saved_start_scene: start_scene.clone(),
            saved_fog_quality: bootstrap.fog_quality,
            name,
            developer,
            icon,
            start_scene,
            fog_quality: bootstrap.fog_quality,
            saved_bootstrap: bootstrap_text,
            error: None,
        })
    }

    pub fn name_mut(&mut self) -> &mut String {
        &mut self.name
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn developer_mut(&mut self) -> &mut String {
        &mut self.developer
    }

    pub fn icon_mut(&mut self) -> &mut Option<String> {
        &mut self.icon
    }

    pub fn start_scene_mut(&mut self) -> &mut String {
        &mut self.start_scene
    }

    pub fn fog_quality(&self) -> BootstrapFogQuality {
        self.fog_quality.unwrap_or_default()
    }

    pub fn set_fog_quality(&mut self, quality: BootstrapFogQuality) {
        self.fog_quality = Some(quality);
    }

    pub fn icon(&self) -> Option<&str> {
        self.icon.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.name != self.saved_name
            || self.developer != self.saved_developer
            || self.icon != self.saved_icon
            || self.start_scene != self.saved_start_scene
            || self.fog_quality != self.saved_fog_quality
    }

    pub fn revert(&mut self) {
        self.name.clone_from(&self.saved_name);
        self.developer.clone_from(&self.saved_developer);
        self.icon.clone_from(&self.saved_icon);
        self.start_scene.clone_from(&self.saved_start_scene);
        self.fog_quality = self.saved_fog_quality;
        self.error = None;
    }

    pub fn save(&mut self, settings: &ProjectSettings) -> Result<ProjectSettings, String> {
        if self.name.trim().is_empty() || self.name.contains(['\r', '\n']) {
            return self.fail("name должен быть непустым и не содержать перевод строки".to_owned());
        }
        if let Some(icon) = &self.icon
            && VirtualPath::parse(icon).is_err()
        {
            return self.fail(format!(
                "AppIcon {icon:?} должен быть virtual path в Assets"
            ));
        }

        let mut next = settings.clone();
        next.name.clone_from(&self.name);
        next.developer = (!self.developer.is_empty()).then(|| self.developer.clone());
        next.start_scene = Some(self.start_scene.clone());
        let project_text = next.to_toml().map_err(|error| self.set_error(error))?;
        let mut bootstrap_text = replace_bootstrap_values(
            self.saved_bootstrap.as_deref().unwrap_or_default(),
            &self.name,
            self.icon.as_deref(),
        );
        if self.fog_quality != self.saved_fog_quality {
            bootstrap_text = replace_fog_quality(&bootstrap_text, self.fog_quality());
        }
        BootstrapConfig::parse(&bootstrap_text).map_err(|error| self.set_error(error))?;

        let project_path = self.root.join(PROJECT_FILE);
        if ProjectSettings::load(&project_path).as_ref() != Ok(settings) {
            return self.fail(format!(
                "{PROJECT_FILE} изменён вне редактора после открытия проекта; сохранение отменено, откройте проект заново"
            ));
        }
        let bootstrap_path = self.root.join(BOOTSTRAP_FILE);
        if !read_optional_text(&bootstrap_path)
            .is_ok_and(|contents| contents == self.saved_bootstrap)
        {
            return self.fail(format!(
                "{BOOTSTRAP_FILE} изменён вне редактора после открытия вкладки; сохранение отменено"
            ));
        }

        write_atomically(&bootstrap_path, &bootstrap_text)
            .map_err(|error| self.set_error(format!("{BOOTSTRAP_FILE}: {error}")))?;
        write_atomically(&project_path, &project_text)
            .map_err(|error| self.set_error(format!("{PROJECT_FILE}: {error}")))?;

        self.saved_name.clone_from(&self.name);
        self.saved_developer.clone_from(&self.developer);
        self.saved_icon.clone_from(&self.icon);
        self.saved_start_scene.clone_from(&self.start_scene);
        self.saved_fog_quality = self.fog_quality;
        self.saved_bootstrap = Some(bootstrap_text);
        self.error = None;
        Ok(next)
    }

    fn fail<T>(&mut self, message: String) -> Result<T, String> {
        self.error = Some(message.clone());
        Err(message)
    }

    fn set_error(&mut self, message: String) -> String {
        self.error = Some(message.clone());
        message
    }
}

fn read_optional_text(path: &Path) -> std::io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn replace_bootstrap_values(source: &str, title: &str, icon: Option<&str>) -> String {
    let mut output = String::with_capacity(source.len() + title.len() + icon.map_or(0, str::len));
    let line_ending = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut title_written = false;
    let mut icon_written = false;

    for line in source.split_inclusive('\n') {
        let (content, ending) = if let Some(content) = line.strip_suffix("\r\n") {
            (content, "\r\n")
        } else if let Some(content) = line.strip_suffix('\n') {
            (content, "\n")
        } else {
            (line, "")
        };
        let key = content.split_once('=').map(|(name, _)| name.trim());
        match key {
            Some("WindowTitle") if !title_written => {
                output.push_str("WindowTitle=");
                output.push_str(title);
                output.push_str(ending);
                title_written = true;
            }
            Some("WindowTitle") => {}
            Some("AppIcon") if !icon_written => {
                if let Some(icon) = icon {
                    output.push_str("AppIcon=");
                    output.push_str(icon);
                    output.push_str(ending);
                }
                icon_written = true;
            }
            Some("AppIcon") => {}
            _ => output.push_str(line),
        }
    }

    if !title_written {
        append_bootstrap_line(&mut output, line_ending, "WindowTitle", title);
    }
    if !icon_written && let Some(icon) = icon {
        append_bootstrap_line(&mut output, line_ending, "AppIcon", icon);
    }
    output
}

/// Меняет значение `FogQuality` на месте или добавляет параметр в конец.
fn replace_fog_quality(source: &str, quality: BootstrapFogQuality) -> String {
    let value = match quality {
        BootstrapFogQuality::Off => "Off",
        BootstrapFogQuality::Low => "Low",
        BootstrapFogQuality::Medium => "Medium",
        BootstrapFogQuality::High => "High",
    };
    let mut output = String::with_capacity(source.len() + 24);
    let mut written = false;
    for line in source.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        if content
            .split_once('=')
            .is_some_and(|(name, _)| name.trim() == "FogQuality")
        {
            output.push_str("FogQuality=");
            output.push_str(value);
            output.push_str(&line[content.len()..]);
            written = true;
        } else {
            output.push_str(line);
        }
    }
    if !written {
        let line_ending = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        append_bootstrap_line(&mut output, line_ending, "FogQuality", value);
    }
    output
}

fn append_bootstrap_line(output: &mut String, line_ending: &str, key: &str, value: &str) {
    if !output.is_empty() && !output.ends_with(['\n', '\r']) {
        output.push_str(line_ending);
    }
    output.push_str(key);
    output.push('=');
    output.push_str(value);
    output.push_str(line_ending);
}

fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    fs::write(&temp, text)?;
    fs::rename(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

#[cfg(test)]
mod tests {
    use super::{ProjectGeneralDraft, replace_bootstrap_values};
    use engine_project::ProjectSettings;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempProject(PathBuf);

    impl TempProject {
        fn new() -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("rve-project-general-{}-{id}", std::process::id()));
            std::fs::create_dir_all(path.join("Assets")).unwrap();
            Self(path)
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const PROJECT: &str = "id = \"demo\"\nname = \"Demo\"\nversion = \"1.0.0\"\n[[scenes]]\npath = \"scenes/main.rvescene\"\n";

    #[test]
    fn bootstrap_rewrite_preserves_other_lines_order_and_line_endings() {
        let source = "WindowSizeX=1280\r\nAppIcon=/old.png\r\nAllowMultipleInstances=false\r\nWindowTitle=Old\r\nReflex=On\r\n";
        assert_eq!(
            replace_bootstrap_values(source, "New Game", Some("icons/new.png")),
            "WindowSizeX=1280\r\nAppIcon=icons/new.png\r\nAllowMultipleInstances=false\r\nWindowTitle=New Game\r\nReflex=On\r\n"
        );
        assert_eq!(
            replace_bootstrap_values(source, "New Game", None),
            "WindowSizeX=1280\r\nAllowMultipleInstances=false\r\nWindowTitle=New Game\r\nReflex=On\r\n"
        );
    }

    #[test]
    fn save_updates_project_fields_and_bootstrap_without_replacing_other_settings() {
        let temp = TempProject::new();
        std::fs::write(temp.0.join("project.rveproject"), PROJECT).unwrap();
        std::fs::write(
            temp.0.join("bootstrap.rves"),
            "WindowSizeX=1280\nAllowMultipleInstances=false\nAppIcon=/icons/old.png\nReflex=On\n",
        )
        .unwrap();
        let settings = ProjectSettings::parse(PROJECT).unwrap();
        let mut draft = ProjectGeneralDraft::open(&temp.0, &settings).unwrap();
        *draft.name_mut() = "New Game".to_owned();
        *draft.developer_mut() = "Studio".to_owned();
        *draft.icon_mut() = Some("icons/new.png".to_owned());

        let saved = draft.save(&settings).unwrap();

        assert_eq!(saved.name, "New Game");
        assert_eq!(saved.developer.as_deref(), Some("Studio"));
        assert_eq!(saved.starting_scene(), Some("scenes/main.rvescene"));
        assert!(!draft.is_dirty());
        assert_eq!(
            std::fs::read_to_string(temp.0.join("bootstrap.rves")).unwrap(),
            "WindowSizeX=1280\nAllowMultipleInstances=false\nAppIcon=icons/new.png\nReflex=On\nWindowTitle=New Game\n"
        );
        let reloaded = ProjectSettings::load(temp.0.join("project.rveproject")).unwrap();
        assert_eq!(reloaded, saved);
    }

    #[test]
    fn fog_quality_is_written_only_when_changed_and_replaced_in_place() {
        use engine_project::BootstrapFogQuality;
        let temp = TempProject::new();
        let bootstrap = temp.0.join("bootstrap.rves");
        std::fs::write(temp.0.join("project.rveproject"), PROJECT).unwrap();
        std::fs::write(&bootstrap, "WindowTitle=Demo\r\nReflex=On\r\n").unwrap();
        let settings = ProjectSettings::parse(PROJECT).unwrap();
        let mut draft = ProjectGeneralDraft::open(&temp.0, &settings).unwrap();
        assert_eq!(draft.fog_quality(), BootstrapFogQuality::Medium);
        let settings = draft.save(&settings).unwrap();
        let text = || std::fs::read_to_string(&bootstrap).unwrap();
        assert!(!text().contains("FogQuality"));

        draft.set_fog_quality(BootstrapFogQuality::Low);
        assert!(draft.is_dirty());
        draft.revert();
        assert!(!draft.is_dirty());
        draft.set_fog_quality(BootstrapFogQuality::Low);
        draft.save(&settings).unwrap();
        assert_eq!(
            text(),
            "WindowTitle=Demo\r\nReflex=On\r\nFogQuality=Low\r\n"
        );

        std::fs::write(&bootstrap, "FogQuality = Low\nWindowTitle=Demo\n").unwrap();
        let mut draft = ProjectGeneralDraft::open(&temp.0, &settings).unwrap();
        draft.set_fog_quality(BootstrapFogQuality::Off);
        draft.save(&settings).unwrap();
        assert!(!draft.is_dirty());
        assert_eq!(text(), "FogQuality=Off\nWindowTitle=Demo\n");
    }

    #[test]
    fn save_rejects_bootstrap_line_breaks_and_external_edits() {
        let temp = TempProject::new();
        std::fs::write(temp.0.join("project.rveproject"), PROJECT).unwrap();
        std::fs::write(temp.0.join("bootstrap.rves"), "WindowSizeX=1280\n").unwrap();
        let settings = ProjectSettings::parse(PROJECT).unwrap();
        let mut draft = ProjectGeneralDraft::open(&temp.0, &settings).unwrap();
        *draft.name_mut() = "New\nGame".to_owned();
        assert!(
            draft
                .save(&settings)
                .unwrap_err()
                .contains("перевод строки")
        );

        *draft.name_mut() = "New Game".to_owned();
        std::fs::write(temp.0.join("bootstrap.rves"), "WindowSizeX=1920\n").unwrap();
        assert!(
            draft
                .save(&settings)
                .unwrap_err()
                .contains("изменён вне редактора")
        );
    }
}
