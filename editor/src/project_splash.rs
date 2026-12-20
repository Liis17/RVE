//! Черновик сплешскринов проекта (`[splash]` в `project.rveproject`) для Project Settings.

use crate::project_tags::write_atomically;
use engine_files::VirtualPath;
use engine_project::{MAX_SPLASH_ITEMS, ProjectSettings, SplashItem, SplashMedia, SplashSettings};
use std::path::{Path, PathBuf};

const PROJECT_FILE: &str = "project.rveproject";

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSplashDraft {
    root: PathBuf,
    splash: SplashSettings,
    saved: SplashSettings,
    pub error: Option<String>,
}

impl ProjectSplashDraft {
    pub fn open(root: &Path, settings: &ProjectSettings) -> Self {
        Self {
            root: root.to_path_buf(),
            splash: settings.splash.clone(),
            saved: settings.splash.clone(),
            error: None,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn splash_mut(&mut self) -> &mut SplashSettings {
        &mut self.splash
    }

    pub fn is_dirty(&self) -> bool {
        self.splash != self.saved
    }

    pub fn revert(&mut self) {
        self.splash.clone_from(&self.saved);
        self.error = None;
    }

    /// Добавляет элемент для ресурса из Project (путь относительно `Assets`). Возвращает ошибку,
    /// если это не картинка или видео сплешскрина либо список уже полон.
    pub fn add_item(&mut self, asset: &str) -> Result<(), String> {
        let path = VirtualPath::parse(asset).map_err(|error| error.to_string())?;
        let path = format!("/{}", path.as_str());
        if SplashMedia::from_path(&path).is_none() {
            return Err(format!(
                "{path}: сплешскрин принимает картинки .png и видео .mp4, .m4v, .mov"
            ));
        }
        if self.splash.items.len() >= MAX_SPLASH_ITEMS {
            return Err(format!(
                "в списке сплешскринов не больше {MAX_SPLASH_ITEMS} элементов"
            ));
        }
        self.splash.items.push(SplashItem {
            path,
            ..SplashItem::default()
        });
        Ok(())
    }

    /// Проверяет черновик и записывает `project.rveproject`. Если файл на диске разошёлся с
    /// `settings` (правка вне редактора), запись отменяется. Возвращает новые настройки проекта.
    pub fn save(&mut self, settings: &ProjectSettings) -> Result<ProjectSettings, String> {
        let mut next = settings.clone();
        next.splash.clone_from(&self.splash);
        let text = next
            .to_toml()
            .inspect_err(|error| self.error = Some(error.clone()))?;
        let path = self.root.join(PROJECT_FILE);
        if ProjectSettings::load(&path).as_ref() != Ok(settings) {
            let message = format!(
                "{PROJECT_FILE} изменён вне редактора после открытия проекта; сохранение отменено, откройте проект заново"
            );
            self.error = Some(message.clone());
            return Err(message);
        }
        write_atomically(&path, &text).map_err(|error| {
            let message = format!("{PROJECT_FILE}: {error}");
            self.error = Some(message.clone());
            message
        })?;
        self.saved.clone_from(&self.splash);
        self.error = None;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::{SplashEffect, SplashSkip};

    const PROJECT: &str = "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n";

    struct TempProject(PathBuf);

    impl TempProject {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rve-project-splash-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(PROJECT_FILE), PROJECT).unwrap();
            Self(path)
        }

        fn settings(&self) -> ProjectSettings {
            ProjectSettings::load(self.0.join(PROJECT_FILE)).unwrap()
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dropped_assets_become_items_only_for_images_and_videos() {
        let temp = TempProject::new("add");
        let mut draft = ProjectSplashDraft::open(&temp.0, &temp.settings());

        draft.add_item("splash/logo.png").unwrap();
        draft.add_item("splash/Intro.MP4").unwrap();
        assert!(draft.add_item("scenes/start.rvescene").is_err());
        assert!(draft.add_item("../outside.png").is_err());

        let paths: Vec<_> = draft.splash.items.iter().map(|item| &item.path).collect();
        assert_eq!(paths, ["/splash/logo.png", "/splash/Intro.MP4"]);
        assert_eq!(draft.splash.items[0].scale, SplashItem::default().scale);
        assert!(draft.is_dirty());
        draft.revert();
        assert!(draft.splash.items.is_empty());
        assert!(!draft.is_dirty());
    }

    #[test]
    fn list_is_limited_to_the_maximum_item_count() {
        let temp = TempProject::new("limit");
        let mut draft = ProjectSplashDraft::open(&temp.0, &temp.settings());
        for _ in 0..MAX_SPLASH_ITEMS {
            draft.add_item("logo.png").unwrap();
        }
        assert!(draft.add_item("logo.png").is_err());
        assert_eq!(draft.splash.items.len(), MAX_SPLASH_ITEMS);
    }

    #[test]
    fn save_writes_the_splash_section_and_keeps_other_settings() {
        let temp = TempProject::new("save");
        let settings = temp.settings();
        let mut draft = ProjectSplashDraft::open(&temp.0, &settings);
        let splash = draft.splash_mut();
        splash.enabled = true;
        splash.skip = SplashSkip::None;
        splash.preload_scene = true;
        draft.add_item("logo.png").unwrap();
        draft.splash_mut().items[0].exit = SplashEffect::Zoom;

        let saved = draft.save(&settings).unwrap();

        assert!(!draft.is_dirty());
        let loaded = temp.settings();
        assert_eq!(loaded, saved);
        assert_eq!(loaded.scenes, settings.scenes);
        assert!(loaded.splash.is_active());
        assert_eq!(loaded.splash.skip, SplashSkip::None);
        assert_eq!(loaded.splash.items[0].exit, SplashEffect::Zoom);
    }

    #[test]
    fn invalid_values_and_external_edits_cancel_the_save() {
        let temp = TempProject::new("reject");
        let settings = temp.settings();
        let mut draft = ProjectSplashDraft::open(&temp.0, &settings);
        draft.add_item("logo.png").unwrap();
        draft.splash_mut().items[0].scale = 0.0;
        assert!(draft.save(&settings).is_err());
        assert!(draft.error.is_some());
        assert_eq!(temp.settings(), settings);

        draft.splash_mut().items[0].scale = 1.0;
        std::fs::write(
            temp.0.join(PROJECT_FILE),
            PROJECT.replace("Game\"", "Other\""),
        )
        .unwrap();
        let error = draft.save(&settings).unwrap_err();
        assert!(error.contains("изменён вне редактора"), "{error}");
        assert!(temp.settings().splash.items.is_empty());
    }
}
