//! Восстановление проекта при открытии: проверка частей, без которых игра не запускается или не
//! собирается, и их создание из шаблона нового проекта.
//!
//! Восстанавливаются только отсутствующие файлы и каталоги: каталог `Assets`, `bootstrap.rves`
//! (его требует `rve-build`) и крейт heavy-скриптов вместе с `heavy_scripts`, если сцены или
//! префабы используют Rust-скрипты. Существующие файлы не перезаписываются; сцены, камеры и
//! прочие ресурсы шаблона не восстанавливаются, потому что проект мог их заменить.

use crate::new_project::{GUEST_CARGO_TEMPLATE, GUEST_SOURCE_TEMPLATE, bootstrap_for};
use engine_project::ProjectSettings;
use engine_scene::SceneDocument;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Каталог крейта heavy-скриптов, который создаётся, если `heavy_scripts` не задан.
const DEFAULT_SCRIPTS_DIR: &str = "Scripts";
/// Скрипты, которые экспортирует `Scripts/src/lib.rs` шаблона.
const TEMPLATE_SCRIPTS: &[&str] = &["Orbit"];
/// Путь к SDK в Cargo.toml шаблона для крейта на один уровень ниже корня проекта.
const TEMPLATE_SDK_PATH: &str = "\"../.rve/sdk/rve-sdk\"";

/// Одно действие восстановления.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RepairStep {
    /// Создать пустой каталог `Assets`.
    CreateAssets,
    /// Создать `bootstrap.rves` с заголовком окна по имени проекта.
    CreateBootstrap { title: String },
    /// Создать крейт heavy-скриптов в каталоге `dir` относительно корня проекта.
    CreateScriptsCrate { dir: String },
    /// Записать `heavy_scripts = dir` в `project.rveproject`.
    SetHeavyScripts { dir: String },
}

impl RepairStep {
    pub fn describe(&self) -> String {
        match self {
            Self::CreateAssets => "Создать каталог Assets".to_owned(),
            Self::CreateBootstrap { .. } => "Создать bootstrap.rves".to_owned(),
            Self::CreateScriptsCrate { dir } => format!("Создать крейт Rust-скриптов {dir}"),
            Self::SetHeavyScripts { dir } => {
                format!("Указать heavy_scripts = \"{dir}\" в project.rveproject")
            }
        }
    }

    pub fn apply(&self, root: &Path) -> Result<(), String> {
        match self {
            Self::CreateAssets => {
                let path = root.join("Assets");
                fs::create_dir_all(&path).map_err(|error| format!("{}: {error}", path.display()))
            }
            Self::CreateBootstrap { title } => write_new(
                &root.join("bootstrap.rves"),
                bootstrap_for(title).as_bytes(),
            ),
            Self::CreateScriptsCrate { dir } => {
                let crate_dir = root.join(dir);
                // `ProjectSettings` допускает только путь внутри проекта, без `..`.
                let depth = Path::new(dir)
                    .components()
                    .filter(|component| matches!(component, Component::Normal(_)))
                    .count();
                let sdk = format!("\"{}.rve/sdk/rve-sdk\"", "../".repeat(depth));
                let manifest = GUEST_CARGO_TEMPLATE.replace(TEMPLATE_SDK_PATH, &sdk);
                write_new(&crate_dir.join("Cargo.toml"), manifest.as_bytes())?;
                let source = crate_dir.join("src/lib.rs");
                if !source.exists() {
                    write_new(&source, GUEST_SOURCE_TEMPLATE.as_bytes())?;
                }
                Ok(())
            }
            Self::SetHeavyScripts { dir } => set_heavy_scripts(root, dir),
        }
    }
}

/// Результат проверки проекта.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RepairPlan {
    pub steps: Vec<RepairStep>,
    /// Проблемы, которые восстановление не исправит.
    pub warnings: Vec<String>,
}

/// Проверяет проект в `root`. Ошибка — `project.rveproject` не читается; такой каталог не
/// восстанавливается, его ошибку покажет обычное открытие.
pub fn inspect(root: &Path) -> Result<RepairPlan, String> {
    let settings = ProjectSettings::load(root.join("project.rveproject"))?;
    let mut plan = RepairPlan::default();
    let assets = root.join("Assets");
    if !assets.is_dir() {
        plan.steps.push(RepairStep::CreateAssets);
    }
    if !root.join("bootstrap.rves").exists() {
        plan.steps.push(RepairStep::CreateBootstrap {
            title: settings.name.clone(),
        });
    }
    let used = heavy_scripts_in(&assets);
    if used.is_empty() {
        return Ok(plan);
    }
    let created = match settings.heavy_scripts.as_deref() {
        Some(dir) if root.join(dir).join("Cargo.toml").is_file() => None,
        Some(dir) if root.join(dir).exists() && !root.join(dir).is_dir() => {
            plan.warnings
                .push(format!("heavy_scripts = \"{dir}\" указывает не на каталог"));
            None
        }
        Some(dir) => {
            plan.steps.push(RepairStep::CreateScriptsCrate {
                dir: dir.to_owned(),
            });
            Some(dir.to_owned())
        }
        None => {
            let dir = root.join(DEFAULT_SCRIPTS_DIR);
            if dir.join("Cargo.toml").is_file() {
                plan.steps.push(RepairStep::SetHeavyScripts {
                    dir: DEFAULT_SCRIPTS_DIR.to_owned(),
                });
                None
            } else if dir.exists() {
                plan.warnings.push(format!(
                    "Сцены используют Rust-скрипты, но heavy_scripts не задан, а каталог {DEFAULT_SCRIPTS_DIR} не является крейтом (нет Cargo.toml)"
                ));
                None
            } else {
                plan.steps.push(RepairStep::CreateScriptsCrate {
                    dir: DEFAULT_SCRIPTS_DIR.to_owned(),
                });
                plan.steps.push(RepairStep::SetHeavyScripts {
                    dir: DEFAULT_SCRIPTS_DIR.to_owned(),
                });
                Some(DEFAULT_SCRIPTS_DIR.to_owned())
            }
        }
    };
    if let Some(dir) = created
        && !root.join(&dir).join("src/lib.rs").exists()
    {
        let missing = used
            .iter()
            .filter(|name| !TEMPLATE_SCRIPTS.contains(&name.as_str()))
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            plan.warnings.push(format!(
                "В шаблоне крейта нет скриптов {}; их нужно добавить в {dir}/src/lib.rs",
                missing.join(", ")
            ));
        }
    }
    Ok(plan)
}

/// Имена heavy-скриптов во всех сценах и префабах `Assets`. Файлы, которые не разбираются,
/// пропускаются: о них сообщит открытие сцены или сборка.
fn heavy_scripts_in(assets: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut pending = vec![assets.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
                continue;
            }
            let extension = path.extension().and_then(|ext| ext.to_str());
            let label = path.display().to_string();
            let document = match extension {
                Some("rvescene") => fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| SceneDocument::parse(label, &text).ok()),
                Some("rveprefab") => fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| SceneDocument::parse_prefab(label, &text).ok()),
                _ => None,
            };
            for object in document.iter().flat_map(|document| &document.objects) {
                names.extend(
                    object
                        .heavy_scripts
                        .iter()
                        .map(|script| script.name.clone()),
                );
            }
        }
    }
    names
}

/// Записывает новый файл, не заменяя существующий.
fn write_new(path: &Path, contents: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, contents))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Добавляет `heavy_scripts` в `project.rveproject`, сохраняя остальной текст и комментарии.
fn set_heavy_scripts(root: &Path, dir: &str) -> Result<(), String> {
    let path: PathBuf = root.join("project.rveproject");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    document["heavy_scripts"] = toml_edit::value(dir);
    let updated = document.to_string();
    let settings = ProjectSettings::parse(&updated)?;
    if settings.heavy_scripts.as_deref() != Some(dir) {
        return Err(format!(
            "{}: не удалось записать heavy_scripts",
            path.display()
        ));
    }
    crate::scene_edit::write_atomic(&path, updated.as_bytes())
}

/// Окно восстановления проекта, найденное при его открытии.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectRepairDialog {
    pub dir: PathBuf,
    pub plan: RepairPlan,
    pub phase: RepairPhase,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RepairPhase {
    /// Список проблем и выбор пользователя.
    Confirm,
    /// Выполнено `done` действий из плана; после всех открывается проект.
    Running {
        done: usize,
    },
    /// Проект открыт, идёт сборка восстановленного крейта скриптов.
    BuildingScripts,
    Failed(String),
}

impl ProjectRepairDialog {
    pub fn new(dir: PathBuf, plan: RepairPlan) -> Self {
        Self {
            dir,
            plan,
            phase: RepairPhase::Confirm,
        }
    }

    /// Доля выполненной работы для прогресс-бара.
    pub fn progress(&self) -> f32 {
        match self.phase {
            RepairPhase::Confirm => 0.0,
            RepairPhase::Running { done } => done as f32 / (self.plan.steps.len() + 1) as f32,
            RepairPhase::BuildingScripts | RepairPhase::Failed(_) => {
                self.plan.steps.len() as f32 / (self.plan.steps.len() + 1) as f32
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempProject(PathBuf);

    impl TempProject {
        /// Проект с настройками `settings`, каталогом `Assets` и `bootstrap.rves`.
        fn new(settings: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "rve-project-repair-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("Assets/scenes")).unwrap();
            fs::write(dir.join("project.rveproject"), settings).unwrap();
            fs::write(dir.join("bootstrap.rves"), "WindowTitle=Game\n").unwrap();
            Self(dir)
        }

        fn with_heavy_scene(self) -> Self {
            fs::write(
                self.0.join("Assets/scenes/main.rvescene"),
                "[[objects]]\nid = \"camera\"\nname = \"Camera\"\n[objects.camera]\n[[objects.heavy_scripts]]\nname = \"Orbit\"\n",
            )
            .unwrap();
            self
        }

        fn repair(&self) -> RepairPlan {
            let plan = inspect(&self.0).unwrap();
            for step in &plan.steps {
                step.apply(&self.0).unwrap();
            }
            plan
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SETTINGS: &str = "# комментарий\nid = \"game\"\nname = \"Game\"\nversion = \"1.0.0\"\n\n[[scenes]]\npath = \"/scenes/main.rvescene\"\nenabled = true\n";

    #[test]
    fn healthy_projects_need_no_repair() {
        let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/demo-game");
        assert_eq!(inspect(&demo).unwrap(), RepairPlan::default());
        let project = TempProject::new(SETTINGS);
        assert_eq!(inspect(&project.0).unwrap(), RepairPlan::default());
    }

    #[test]
    fn missing_project_settings_is_not_repaired() {
        let project = TempProject::new(SETTINGS);
        fs::remove_file(project.0.join("project.rveproject")).unwrap();
        assert!(inspect(&project.0).is_err());
    }

    #[test]
    fn restores_assets_and_bootstrap_only_when_missing() {
        let project = TempProject::new(SETTINGS);
        fs::remove_dir_all(project.0.join("Assets")).unwrap();
        fs::remove_file(project.0.join("bootstrap.rves")).unwrap();
        let plan = project.repair();
        assert_eq!(
            plan.steps,
            [
                RepairStep::CreateAssets,
                RepairStep::CreateBootstrap {
                    title: "Game".to_owned()
                }
            ]
        );
        assert!(project.0.join("Assets").is_dir());
        let bootstrap = fs::read_to_string(project.0.join("bootstrap.rves")).unwrap();
        assert!(bootstrap.contains("WindowTitle=Game"));
        assert!(engine_project::BootstrapConfig::parse(&bootstrap).is_ok());
        assert_eq!(inspect(&project.0).unwrap(), RepairPlan::default());
    }

    #[test]
    fn heavy_scripts_without_crate_restore_template_crate_and_setting() {
        let project = TempProject::new(SETTINGS).with_heavy_scene();
        let plan = project.repair();
        assert_eq!(
            plan.steps,
            [
                RepairStep::CreateScriptsCrate {
                    dir: "Scripts".to_owned()
                },
                RepairStep::SetHeavyScripts {
                    dir: "Scripts".to_owned()
                }
            ]
        );
        assert!(plan.warnings.is_empty());
        let manifest = fs::read_to_string(project.0.join("Scripts/Cargo.toml")).unwrap();
        assert!(manifest.contains("path = \"../.rve/sdk/rve-sdk\""));
        assert!(project.0.join("Scripts/src/lib.rs").is_file());
        let text = fs::read_to_string(project.0.join("project.rveproject")).unwrap();
        assert!(text.starts_with("# комментарий\n"), "{text}");
        let settings = ProjectSettings::parse(&text).unwrap();
        assert_eq!(settings.heavy_scripts.as_deref(), Some("Scripts"));
        assert_eq!(settings.scenes.len(), 1);
        assert_eq!(inspect(&project.0).unwrap(), RepairPlan::default());
    }

    #[test]
    fn failed_settings_write_keeps_the_project_file() {
        let project = TempProject::new(SETTINGS);
        // Каталог на месте временного файла не даёт начать запись.
        fs::create_dir(project.0.join("project.rveproject.rve-tmp")).unwrap();
        assert!(set_heavy_scripts(&project.0, "Scripts").is_err());
        assert_eq!(
            fs::read_to_string(project.0.join("project.rveproject")).unwrap(),
            SETTINGS
        );
    }

    #[test]
    fn heavy_scripts_in_prefab_also_need_crate() {
        let project = TempProject::new(SETTINGS);
        fs::create_dir_all(project.0.join("Assets/prefabs")).unwrap();
        fs::write(
            project.0.join("Assets/prefabs/enemy.rveprefab"),
            "[[objects]]\nid = \"enemy\"\nname = \"Enemy\"\n[[objects.heavy_scripts]]\nname = \"Orbit\"\n",
        )
        .unwrap();
        assert_eq!(inspect(&project.0).unwrap().steps.len(), 2);
    }

    #[test]
    fn configured_missing_nested_crate_gets_sdk_path_for_its_depth() {
        let settings = SETTINGS.replace(
            "version = \"1.0.0\"\n",
            "version = \"1.0.0\"\nheavy_scripts = \"code/scripts\"\n",
        );
        let project = TempProject::new(&settings).with_heavy_scene();
        let plan = project.repair();
        assert_eq!(
            plan.steps,
            [RepairStep::CreateScriptsCrate {
                dir: "code/scripts".to_owned()
            }]
        );
        let manifest = fs::read_to_string(project.0.join("code/scripts/Cargo.toml")).unwrap();
        assert!(manifest.contains("path = \"../../.rve/sdk/rve-sdk\""));
    }

    #[test]
    fn existing_crate_is_only_referenced_and_its_files_are_kept() {
        let project = TempProject::new(SETTINGS).with_heavy_scene();
        fs::create_dir_all(project.0.join("Scripts/src")).unwrap();
        fs::write(project.0.join("Scripts/Cargo.toml"), "own").unwrap();
        fs::write(project.0.join("Scripts/src/lib.rs"), "own").unwrap();
        let plan = project.repair();
        assert_eq!(
            plan.steps,
            [RepairStep::SetHeavyScripts {
                dir: "Scripts".to_owned()
            }]
        );
        assert_eq!(
            fs::read_to_string(project.0.join("Scripts/Cargo.toml")).unwrap(),
            "own"
        );
        assert_eq!(
            fs::read_to_string(project.0.join("Scripts/src/lib.rs")).unwrap(),
            "own"
        );
    }

    #[test]
    fn missing_manifest_keeps_existing_sources() {
        let settings = SETTINGS.replace(
            "version = \"1.0.0\"\n",
            "version = \"1.0.0\"\nheavy_scripts = \"Scripts\"\n",
        );
        let project = TempProject::new(&settings).with_heavy_scene();
        fs::create_dir_all(project.0.join("Scripts/src")).unwrap();
        fs::write(project.0.join("Scripts/src/lib.rs"), "own").unwrap();
        project.repair();
        assert!(project.0.join("Scripts/Cargo.toml").is_file());
        assert_eq!(
            fs::read_to_string(project.0.join("Scripts/src/lib.rs")).unwrap(),
            "own"
        );
    }

    #[test]
    fn unrepairable_problems_are_reported_without_steps() {
        let project = TempProject::new(SETTINGS).with_heavy_scene();
        fs::create_dir_all(project.0.join("Scripts")).unwrap();
        let plan = inspect(&project.0).unwrap();
        assert!(plan.steps.is_empty());
        assert_eq!(plan.warnings.len(), 1);

        let settings = SETTINGS.replace(
            "version = \"1.0.0\"\n",
            "version = \"1.0.0\"\nheavy_scripts = \"Scripts\"\n",
        );
        let project = TempProject::new(&settings).with_heavy_scene();
        fs::write(project.0.join("Scripts"), "file").unwrap();
        let plan = inspect(&project.0).unwrap();
        assert!(plan.steps.is_empty());
        assert_eq!(plan.warnings.len(), 1);
    }

    #[test]
    fn scripts_missing_from_template_are_reported() {
        let project = TempProject::new(SETTINGS);
        fs::write(
            project.0.join("Assets/scenes/main.rvescene"),
            "[[objects]]\nid = \"a\"\nname = \"A\"\n[objects.camera]\n[[objects.heavy_scripts]]\nname = \"Orbit\"\n[[objects.heavy_scripts]]\nname = \"Mover\"\n",
        )
        .unwrap();
        let plan = inspect(&project.0).unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].contains("\"Mover\""));
        assert!(!plan.warnings[0].contains("\"Orbit\""));
    }

    #[test]
    fn template_crate_exports_listed_scripts_and_known_sdk_path() {
        assert!(GUEST_CARGO_TEMPLATE.contains(TEMPLATE_SDK_PATH));
        for name in TEMPLATE_SCRIPTS {
            assert!(GUEST_SOURCE_TEMPLATE.contains(&format!("\"{name}\" =>")));
        }
    }
}
