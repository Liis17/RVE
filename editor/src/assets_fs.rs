//! Файловые операции над ресурсами проекта с проверкой путей относительно `Assets/`.

use engine_files::VirtualPath;
pub use engine_scene::AssetKind;
use engine_terrain::TerrainDesc;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TERRAIN_TRASH_ID: AtomicU64 = AtomicU64::new(1);

/// Resolve an Assets-relative file, rejecting links in every existing component.
pub(crate) fn checked_target(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains(['\\', ':'])
        || path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(format!("unsafe asset path {relative:?}"));
    }
    let mut target = root.to_owned();
    for component in path.components() {
        target.push(component);
        match fs::symlink_metadata(&target) {
            Ok(meta) if crate::project_cache::is_link(&meta) => {
                return Err(format!("unsafe asset link {}", target.display()));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", target.display()));
            }
            _ => {}
        }
    }
    Ok(target)
}

/// Дерево `.rvetree`: модель, у которой есть свой редактор.
pub fn is_tree(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(engine_tree::TREE_EXTENSION))
}

/// Модель glTF: её буферы и изображения могут лежать в соседних файлах.
pub fn is_gltf(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("gltf") || extension.eq_ignore_ascii_case("glb")
    })
}

/// Участок местности `.rvegeo`: исходник генератора тирейна.
pub fn is_geo_area(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("rvegeo"))
}

/// Папка или файл каталога ресурсов.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetEntry {
    pub name: String,
    /// Путь от корня ресурсов с разделителем `/`, без ведущей черты.
    pub path: String,
    pub is_dir: bool,
    /// Содержимое папки; папки идут первыми, внутри групп — по имени.
    pub children: Vec<AssetEntry>,
}

/// Каталог ресурсов проекта.
#[derive(Clone, Debug)]
pub struct AssetsDir {
    root: PathBuf,
}

#[derive(Debug, Default)]
pub struct TrashOutcome {
    pub trashed: Vec<String>,
    pub errors: Vec<String>,
}

impl AssetsDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Переводит путь от корня ресурсов в файловый; `..` и абсолютные компоненты отклоняются.
    /// Пустая строка обозначает сам корень.
    pub fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        if path.is_empty() {
            return Ok(self.root.clone());
        }
        let virtual_path = VirtualPath::parse(path)
            .map_err(|_| invalid_input(format!("путь {path:?} выходит за пределы ресурсов")))?;
        let mut resolved = self.root.clone();
        resolved.extend(virtual_path.as_str().split('/'));
        Ok(resolved)
    }

    /// Путь ресурса для файла из системного диалога; файл должен лежать внутри корня.
    pub fn virtual_path_of(&self, file: &Path) -> io::Result<VirtualPath> {
        let outside = || invalid_input(format!("{} находится вне Assets", file.display()));
        let relative = file.strip_prefix(&self.root).map_err(|_| outside())?;
        let components = relative
            .components()
            .map(|component| component.as_os_str().to_str().ok_or_else(outside))
            .collect::<io::Result<Vec<_>>>()?;
        VirtualPath::parse(&components.join("/")).map_err(|_| outside())
    }

    /// Строит дерево от корня. Символические ссылки не обходятся.
    pub fn list(&self) -> io::Result<Vec<AssetEntry>> {
        self.list_directory(&self.root, "")
    }

    fn list_directory(&self, directory: &Path, prefix: &str) -> io::Result<Vec<AssetEntry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            // Имя вне UTF-8 нельзя выразить virtual path, такие файлы движок не загрузит.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = join(prefix, &name);
            let children = if file_type.is_dir() {
                self.list_directory(&entry.path(), &path)?
            } else {
                Vec::new()
            };
            entries.push(AssetEntry {
                name,
                path,
                is_dir: file_type.is_dir(),
                children,
            });
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(entries)
    }

    /// Создаёт новый файл с содержимым `contents`; существующий файл не перезаписывается.
    pub fn create_file(&self, parent: &str, name: &str, contents: &str) -> io::Result<String> {
        validate_name(name)?;
        let path = join(parent, name);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.resolve(&path)?)?;
        io::Write::write_all(&mut file, contents.as_bytes())?;
        Ok(path)
    }

    pub fn create_folder(&self, parent: &str, name: &str) -> io::Result<String> {
        validate_name(name)?;
        let path = join(parent, name);
        fs::create_dir(self.resolve(&path)?)?;
        Ok(path)
    }

    /// Переименовывает файл или папку в пределах родительской папки, не перезаписывая соседей.
    pub fn rename(&self, path: &str, new_name: &str) -> io::Result<String> {
        validate_name(new_name)?;
        self.relocate(path, &renamed_path(path, new_name))
    }

    /// Перемещает ресурс по новому пути, не заменяя существующие файлы и папки.
    pub fn relocate(&self, path: &str, target_path: &str) -> io::Result<String> {
        if path.is_empty() {
            return Err(invalid_input("нельзя переименовать корень ресурсов"));
        }
        if target_path.is_empty() {
            return Err(invalid_input("нельзя заменить корень ресурсов"));
        }
        let source = self.resolve(path)?;
        let target = self.resolve(target_path)?;
        if target_path
            .to_lowercase()
            .starts_with(&format!("{}/", path.to_lowercase()))
        {
            return Err(invalid_input("нельзя переместить папку внутрь себя"));
        }
        // Смена только регистра на нечувствительной ФС — это тот же файл, а не коллизия.
        let same_entry = path.eq_ignore_ascii_case(target_path);
        if target.exists() && !same_entry {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{target_path:?} уже существует"),
            ));
        }
        fs::rename(source, target)?;
        Ok(target_path.to_owned())
    }

    /// Moves a terrain manifest, its `.chunks` directory and optional generator settings atomically.
    pub fn relocate_with_terrain_chunks(
        &self,
        path: &str,
        target_path: &str,
    ) -> io::Result<String> {
        self.relocate_terrain_with(path, target_path, |source, target| {
            self.relocate(source, target).map(drop)
        })
    }

    fn relocate_terrain_with(
        &self,
        path: &str,
        target_path: &str,
        mut relocate: impl FnMut(&str, &str) -> io::Result<()>,
    ) -> io::Result<String> {
        let Some(source_chunks) = terrain_chunks_path(path) else {
            let source_parent = path.rsplit_once('/').map(|(parent, _)| parent);
            let target_parent = target_path.rsplit_once('/').map(|(parent, _)| parent);
            return if source_parent == target_parent {
                self.rename(path, target_path.rsplit('/').next().unwrap_or(target_path))
            } else {
                self.relocate(path, target_path)
            };
        };
        if path == target_path {
            return Ok(target_path.to_owned());
        }
        let target_chunks = terrain_chunks_path(target_path)
            .ok_or_else(|| invalid_input("terrain manifest destination must keep .rveterrain"))?;
        let pairs = [
            (path.to_owned(), target_path.to_owned()),
            (source_chunks, target_chunks),
            (
                crate::terrain_edit::generator_path(path),
                crate::terrain_edit::generator_path(target_path),
            ),
        ];
        for (source, target) in &pairs {
            if self.resolve(target)?.exists()
                && !same_file_system_entry(&self.resolve(source)?, &self.resolve(target)?)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{target} already exists"),
                ));
            }
        }
        let mut moved: Vec<(&str, &str)> = Vec::new();
        for (index, (source, target)) in pairs.iter().enumerate() {
            if index > 0 && !self.resolve(source)?.exists() {
                continue;
            }
            if let Err(error) = relocate(source, target) {
                let mut message = error.to_string();
                for (source, target) in moved.into_iter().rev() {
                    if let Err(error) = relocate(target, source) {
                        message
                            .push_str(&format!("; rollback {target} -> {source} failed: {error}"));
                    }
                }
                return Err(io::Error::other(message));
            }
            moved.push((source, target));
        }
        Ok(target_path.to_owned())
    }

    /// Готовит перенос выделения: вложенные выбранные элементы переносятся вместе с папкой.
    pub fn plan_moves(&self, paths: &[String], folder: &str) -> io::Result<Vec<(String, String)>> {
        if !self.resolve(folder)?.is_dir() {
            return Err(invalid_input("папка назначения не существует"));
        }
        let terrain_companions = paths
            .iter()
            .flat_map(|path| terrain_companion_paths(path))
            .collect::<std::collections::HashSet<_>>();
        let mut moves = Vec::new();
        for path in paths {
            if terrain_companions.contains(path) {
                continue;
            }
            if path.is_empty() {
                return Err(invalid_input("нельзя переместить корень ресурсов"));
            }
            if paths
                .iter()
                .any(|parent| parent != path && path.starts_with(&format!("{parent}/")))
            {
                continue;
            }
            let source = self.resolve(path)?;
            if !source.exists() {
                return Err(invalid_input(format!("{path} не существует")));
            }
            let target = join(folder, path.rsplit('/').next().unwrap_or(path));
            if target == *path {
                continue;
            }
            if target
                .to_lowercase()
                .starts_with(&format!("{}/", path.to_lowercase()))
            {
                return Err(invalid_input("нельзя переместить папку внутрь себя"));
            }
            if self.resolve(&target)?.exists()
                || moves
                    .iter()
                    .any(|(_, existing): &(String, String)| existing.eq_ignore_ascii_case(&target))
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{target} уже существует"),
                ));
            }
            for (source, target) in terrain_companion_paths(path)
                .iter()
                .zip(terrain_companion_paths(&target))
            {
                if self.resolve(&target)?.exists()
                    && !same_file_system_entry(&self.resolve(source)?, &self.resolve(&target)?)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{target} already exists"),
                    ));
                }
            }
            moves.push((path.clone(), target));
        }
        Ok(moves)
    }

    /// Проверяет всю группу до обращения к корзине; выбранные потомки папки исключаются.
    pub fn plan_trash(&self, paths: &[String]) -> io::Result<Vec<(String, PathBuf)>> {
        let root = self.root.canonicalize()?;
        let selected: std::collections::BTreeSet<_> = paths.iter().collect();
        let companions = paths
            .iter()
            .flat_map(|path| terrain_companion_paths(path))
            .collect::<std::collections::HashSet<_>>();
        let mut plan = Vec::new();
        for path in &selected {
            if companions.contains(path.as_str()) {
                continue;
            }
            if path.is_empty() {
                return Err(invalid_input("нельзя удалить корень ресурсов"));
            }
            let target = self.resolve(path)?;
            let parent = target
                .parent()
                .ok_or_else(|| invalid_input("нет родительской папки"))?
                .canonicalize()?;
            if !parent.starts_with(&root) {
                return Err(invalid_input("путь выходит за пределы Assets"));
            }
            let target = parent.join(
                target
                    .file_name()
                    .ok_or_else(|| invalid_input("нет имени ресурса"))?,
            );
            fs::symlink_metadata(&target)?;
            if selected
                .iter()
                .any(|parent| parent != path && path.starts_with(&format!("{parent}/")))
            {
                continue;
            }
            plan.push(((*path).clone(), target));
        }
        Ok(plan)
    }

    pub fn trash(&self, paths: &[String]) -> io::Result<TrashOutcome> {
        self.trash_with(paths, Self::recycle)
    }

    /// Перемещает файл в системную корзину.
    pub fn recycle(target: &Path) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            use trash::macos::TrashContextExtMacos;
            let mut context = trash::TrashContext::default();
            context.set_delete_method(trash::macos::DeleteMethod::NsFileManager);
            context.delete(target).map_err(io::Error::other)
        }
        #[cfg(windows)]
        trash::delete(target).map_err(io::Error::other)
    }

    pub(crate) fn trash_with(
        &self,
        paths: &[String],
        mut recycle: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<TrashOutcome> {
        let plan = self.plan_trash(paths)?;
        let terrain_companions = plan
            .iter()
            .flat_map(|(path, _)| terrain_companion_paths(path))
            .collect::<std::collections::HashSet<_>>();
        let mut outcome = TrashOutcome::default();
        for (path, target) in plan {
            if terrain_companions.contains(&path) {
                continue;
            }
            let result = if terrain_chunks_path(&path).is_some() {
                self.trash_terrain_with(&path, &target, &mut recycle)
            } else {
                recycle(&target)
            };
            match result {
                Ok(()) => outcome.trashed.push(path),
                Err(error) => outcome.errors.push(format!("{path}: {error}")),
            }
        }
        Ok(outcome)
    }

    fn trash_terrain_with(
        &self,
        path: &str,
        manifest: &Path,
        recycle: &mut impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.trash_terrain_with_ops(path, manifest, recycle, &mut |source, target| {
            fs::rename(source, target)
        })
    }

    fn trash_terrain_with_ops(
        &self,
        path: &str,
        manifest: &Path,
        recycle: &mut impl FnMut(&Path) -> io::Result<()>,
        rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let parent = manifest
            .parent()
            .ok_or_else(|| invalid_input("terrain manifest has no parent"))?;
        let mut sources = vec![manifest.to_path_buf()];
        for companion in terrain_companion_paths(path) {
            let file = self.resolve(&companion)?;
            if file.exists() {
                sources.push(file);
            }
        }

        let stage = loop {
            let id = NEXT_TERRAIN_TRASH_ID.fetch_add(1, Ordering::Relaxed);
            let name = format!(".rve-terrain-trash-{}-{id}", std::process::id());
            let stage = parent.join(&name);
            match fs::create_dir(&stage) {
                Ok(()) => break stage,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        };
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let result = (|| {
            for source in sources {
                let target = stage.join(source.file_name().expect("asset filename"));
                rename(&source, &target)?;
                moved.push((source, target));
            }
            recycle(&stage)
        })();
        if let Err(error) = result {
            let mut message = error.to_string();
            for (source, target) in moved.into_iter().rev() {
                if let Err(error) = rename(&target, &source) {
                    message.push_str(&format!("; rollback {} failed: {error}", source.display()));
                }
            }
            let _ = fs::remove_dir(&stage);
            return Err(io::Error::other(message));
        }

        Ok(())
    }

    /// Копирует внешний файл или папку в Assets; при совпадении имени добавляет номер.
    pub fn import(&self, source: &Path, folder: &str) -> io::Result<String> {
        let metadata = fs::metadata(source)?;
        if metadata.is_dir() {
            return self.import_directory(source, folder);
        }
        if !metadata.is_file() {
            return Err(invalid_input(format!(
                "{} не является файлом",
                source.display()
            )));
        }
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid_input(format!("{}: имя не в UTF-8", source.display())))?;
        validate_name(name)?;
        let (stem, extension) = match name.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
            _ => (name, None),
        };
        for number in 0_u32.. {
            let candidate = match (number, extension) {
                (0, _) => name.to_owned(),
                (_, Some(extension)) => format!("{stem} ({number}).{extension}"),
                (_, None) => format!("{stem} ({number})"),
            };
            let path = join(folder, &candidate);
            let target = self.resolve(&path)?;
            // create_new закрывает гонку между проверкой имени и копированием.
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
            {
                Ok(file) => {
                    drop(file);
                    if let Err(error) = fs::copy(source, &target) {
                        let _ = fs::remove_file(&target);
                        return Err(error);
                    }
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!("u32 номеров хватает для файлов одной папки")
    }

    fn import_directory(&self, source: &Path, folder: &str) -> io::Result<String> {
        let source = source.canonicalize()?;
        let parent = self.resolve(folder)?.canonicalize()?;
        let root = self.root.canonicalize()?;
        if !parent.starts_with(&root) || parent.starts_with(&source) {
            return Err(invalid_input(
                "нельзя скопировать папку внутрь себя или за пределы Assets",
            ));
        }
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid_input("имя папки не в UTF-8"))?;
        validate_name(name)?;
        for number in 0_u32.. {
            let candidate = if number == 0 {
                name.to_owned()
            } else {
                format!("{name} ({number})")
            };
            // Absolute target is a newly created child of the verified Assets directory.
            let target = parent.join(&candidate);
            match fs::create_dir(&target) {
                Ok(()) => {
                    if let Err(error) = copy_directory(&source, &target) {
                        if let Err(cleanup) = fs::remove_dir_all(&target) {
                            return Err(io::Error::other(format!(
                                "{error}; не удалось убрать {}: {cleanup}",
                                target.display()
                            )));
                        }
                        return Err(error);
                    }
                    return Ok(join(folder, &candidate));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!("u32 номеров хватает для папок одного каталога")
    }
}

fn copy_directory(source: &Path, target: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        #[cfg(windows)]
        let is_link = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
        };
        #[cfg(not(windows))]
        let is_link = metadata.file_type().is_symlink();
        if is_link {
            return Err(invalid_input(format!(
                "{}: импорт ссылок не поддерживается",
                entry.path().display()
            )));
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid_input("имя ресурса не в UTF-8"))?;
        validate_name(&name)?;
        let destination = target.join(name);
        if metadata.is_dir() {
            fs::create_dir(&destination)?;
            copy_directory(&entry.path(), &destination)?;
        } else if metadata.is_file() {
            fs::copy(entry.path(), destination)?;
        } else {
            return Err(invalid_input(format!(
                "{} не является файлом или папкой",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

/// Путь, который получит `path` после переименования в `new_name` в той же папке.
pub fn renamed_path(path: &str, new_name: &str) -> String {
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    join(parent, new_name)
}

fn terrain_companion_paths(path: &str) -> Vec<String> {
    terrain_chunks_path(path)
        .map(|chunks| vec![chunks, crate::terrain_edit::generator_path(path)])
        .unwrap_or_default()
}

fn terrain_chunks_path(path: &str) -> Option<String> {
    let path = VirtualPath::parse(path).ok()?;
    let stem = TerrainDesc::manifest_stem(&path).ok()?;
    Some(format!("{stem}.chunks"))
}

fn same_file_system_entry(source: &Path, target: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(source), Ok(target)) = (fs::metadata(source), fs::metadata(target)) else {
            return false;
        };
        source.dev() == target.dev() && source.ino() == target.ino()
    }
    #[cfg(windows)]
    {
        let (Ok(source), Ok(target)) = (source.canonicalize(), target.canonicalize()) else {
            return false;
        };
        source
            .to_string_lossy()
            .eq_ignore_ascii_case(&target.to_string_lossy())
    }
    #[cfg(not(any(unix, windows)))]
    {
        source.canonicalize().ok() == target.canonicalize().ok()
    }
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(crate) fn validate_name(name: &str) -> io::Result<()> {
    let valid = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '\0', '<', '>', '"', '|', '?', '*']);
    if valid {
        Ok(())
    } else {
        Err(invalid_input(format!("недопустимое имя {name:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempAssets {
        base: PathBuf,
        assets: AssetsDir,
    }

    impl TempAssets {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let base = std::env::temp_dir().join(format!(
                "rve-editor-assets-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let root = base.join("Assets");
            fs::create_dir_all(&root).unwrap();
            Self {
                base,
                assets: AssetsDir::new(root),
            }
        }

        fn write(&self, path: &str) {
            let path = self.assets.root().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"data").unwrap();
        }

        fn external(&self, name: &str) -> PathBuf {
            let path = self.base.join(name);
            fs::write(&path, b"external").unwrap();
            path
        }
    }

    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn terrain_trash_rolls_back_each_staging_step() {
        for failure in 1..=3 {
            let temp = TempAssets::new();
            for path in [
                "Island.rveterrain",
                "Island.rveterraingen",
                "Island.chunks/chunk.bin",
            ] {
                temp.write(path);
            }
            let mut step = 0;
            assert!(
                temp.assets
                    .trash_terrain_with_ops(
                        "Island.rveterrain",
                        &temp.assets.resolve("Island.rveterrain").unwrap(),
                        &mut |_| panic!("staging must fail"),
                        &mut |source, target| {
                            step += 1;
                            if step == failure {
                                Err(io::Error::other("injected"))
                            } else {
                                fs::rename(source, target)
                            }
                        }
                    )
                    .is_err()
            );
            for suffix in ["rveterrain", "rveterraingen", "chunks/chunk.bin"] {
                assert!(temp.assets.root().join(format!("Island.{suffix}")).exists());
            }
            assert_eq!(fs::read_dir(temp.assets.root()).unwrap().count(), 3);
        }
    }

    #[test]
    fn generator_companion_moves_conflicts_and_rolls_back_each_step() {
        for failure in 0..=3 {
            let temp = TempAssets::new();
            temp.write("Island.rveterrain");
            temp.write("Island.rveterraingen");
            temp.write("Island.chunks/chunk.bin");
            let mut step = 0;
            let result = temp.assets.relocate_terrain_with(
                "Island.rveterrain",
                "World.rveterrain",
                |source, target| {
                    step += 1;
                    if step == failure {
                        return Err(io::Error::other("injected"));
                    }
                    temp.assets.relocate(source, target).map(drop)
                },
            );
            assert_eq!(result.is_ok(), failure == 0);
            let stem = if failure == 0 { "World" } else { "Island" };
            for suffix in ["rveterrain", "rveterraingen", "chunks/chunk.bin"] {
                assert!(
                    temp.assets
                        .root()
                        .join(format!("{stem}.{suffix}"))
                        .is_file()
                );
            }
        }
        let temp = TempAssets::new();
        temp.write("Island.rveterrain");
        temp.write("World.rveterraingen");
        assert!(
            temp.assets
                .relocate_with_terrain_chunks("Island.rveterrain", "World.rveterrain")
                .is_err()
        );
        assert!(temp.assets.root().join("Island.rveterrain").exists());
    }

    #[test]
    fn generator_companion_bulk_selection_and_trash_rollback() {
        let temp = TempAssets::new();
        for path in [
            "Island.rveterrain",
            "Island.rveterraingen",
            "Island.chunks/chunk.bin",
        ] {
            temp.write(path);
        }
        temp.assets.create_folder("", "dest").unwrap();
        let selected =
            ["Island.rveterrain", "Island.rveterraingen", "Island.chunks"].map(String::from);
        assert_eq!(temp.assets.plan_moves(&selected, "dest").unwrap().len(), 1);
        let failed = temp
            .assets
            .trash_with(&selected, |stage| {
                for suffix in ["rveterrain", "rveterraingen", "chunks/chunk.bin"] {
                    assert!(stage.join(format!("Island.{suffix}")).exists());
                }
                Err(io::Error::other("injected recycle failure"))
            })
            .unwrap();
        assert_eq!(failed.errors.len(), 1);
        for path in &selected {
            assert!(temp.assets.resolve(path).unwrap().exists());
        }
        let success = temp
            .assets
            .trash_with(&selected, |stage| fs::remove_dir_all(stage))
            .unwrap();
        assert_eq!(success.trashed, ["Island.rveterrain"]);
    }

    #[test]
    fn listing_sorts_folders_first_and_uses_virtual_paths() {
        let temp = TempAssets::new();
        temp.write("b.png");
        temp.write("z/c.lua");
        let tree = temp.assets.list().unwrap();
        assert_eq!(tree[0].name, "z");
        assert!(tree[0].is_dir);
        assert_eq!(tree[0].children[0].path, "z/c.lua");
        assert_eq!(tree[1].path, "b.png");
    }

    #[test]
    fn asset_kind_ignores_extension_case() {
        assert_eq!(AssetKind::of("a/b.PNG"), AssetKind::Texture);
        assert_eq!(AssetKind::of("a.b/c"), AssetKind::Other);
        assert_eq!(AssetKind::of("m.fbx"), AssetKind::Model);
        assert_eq!(AssetKind::of("s.rvescene"), AssetKind::Scene);
        assert_eq!(
            AssetKind::of("camera.CAMERASETTINGS"),
            AssetKind::CameraSettings
        );
        assert_eq!(AssetKind::of("look.PostProcess"), AssetKind::PostProcess);
        assert_eq!(AssetKind::of("s.lua"), AssetKind::Script);
    }

    #[test]
    fn physics_material_files_are_classified_and_created_without_overwrite() {
        assert_eq!(
            AssetKind::of("materials/ICE.RVEPHYSMAT"),
            AssetKind::PhysicsMaterial
        );
        let temp = TempAssets::new();
        assert_eq!(
            temp.assets
                .create_file("", "ice.rvephysmat", "static_friction = 0.1\n")
                .unwrap(),
            "ice.rvephysmat"
        );
        assert!(temp.assets.create_file("", "ice.rvephysmat", "").is_err());
        assert_eq!(
            fs::read_to_string(temp.assets.root().join("ice.rvephysmat")).unwrap(),
            "static_friction = 0.1\n"
        );
    }

    #[test]
    fn paths_cannot_escape_the_assets_root() {
        let temp = TempAssets::new();
        for path in ["../x", "a/../../x", "a\\b", "C:/x", "a//b"] {
            assert!(temp.assets.resolve(path).is_err(), "{path}");
        }
        assert_eq!(temp.assets.resolve("").unwrap(), temp.assets.root());
        assert!(temp.assets.resolve("a/b").unwrap().ends_with("Assets/a/b"));
    }

    #[test]
    fn dialog_paths_become_virtual_paths_only_inside_the_root() {
        let temp = TempAssets::new();
        let inside = temp.assets.root().join("a").join("b.rvescene");
        assert_eq!(
            temp.assets.virtual_path_of(&inside).unwrap().as_str(),
            "a/b.rvescene"
        );
        assert!(temp.assets.virtual_path_of(&temp.base.join("x")).is_err());
        assert!(temp.assets.virtual_path_of(temp.assets.root()).is_err());
    }

    #[test]
    fn invalid_names_are_rejected_by_every_operation() {
        let temp = TempAssets::new();
        temp.write("a.png");
        for name in ["", ".", "..", "x/y", "x\\y", "a:b", "x.", "x "] {
            assert!(temp.assets.create_folder("", name).is_err(), "{name:?}");
            assert!(temp.assets.rename("a.png", name).is_err(), "{name:?}");
        }
        assert!(temp.assets.root().join("a.png").is_file());
    }

    #[test]
    fn folders_are_created_inside_parent_and_duplicates_fail() {
        let temp = TempAssets::new();
        assert_eq!(temp.assets.create_folder("", "a").unwrap(), "a");
        assert_eq!(temp.assets.create_folder("a", "b").unwrap(), "a/b");
        assert!(temp.assets.root().join("a/b").is_dir());
        assert!(temp.assets.create_folder("", "a").is_err());
    }

    #[test]
    fn rename_refuses_to_overwrite_a_neighbour() {
        let temp = TempAssets::new();
        temp.write("d/a.png");
        temp.write("d/b.png");
        assert_eq!(temp.assets.rename("d/a.png", "c.png").unwrap(), "d/c.png");
        let error = temp.assets.rename("d/c.png", "b.png").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(temp.assets.root().join("d/c.png").is_file());
    }

    #[test]
    fn rename_allows_changing_only_the_letter_case() {
        let temp = TempAssets::new();
        temp.write("a.png");
        assert_eq!(temp.assets.rename("a.png", "A.png").unwrap(), "A.png");
        assert!(temp.assets.root().join("A.png").is_file());
    }

    #[test]
    fn terrain_relocation_moves_manifest_and_chunks_and_rejects_chunk_collisions() {
        let temp = TempAssets::new();
        temp.write("terrain/Island.rveterrain");
        fs::create_dir_all(temp.assets.root().join("terrain/Island.chunks")).unwrap();
        fs::write(
            temp.assets.root().join("terrain/Island.chunks/chunk.bin"),
            b"chunk",
        )
        .unwrap();
        assert_eq!(
            temp.assets
                .relocate_with_terrain_chunks(
                    "terrain/Island.rveterrain",
                    "terrain/Coast.rveterrain"
                )
                .unwrap(),
            "terrain/Coast.rveterrain"
        );
        assert!(
            temp.assets
                .root()
                .join("terrain/Coast.rveterrain")
                .is_file()
        );
        assert_eq!(
            fs::read(temp.assets.root().join("terrain/Coast.chunks/chunk.bin")).unwrap(),
            b"chunk"
        );

        fs::create_dir_all(temp.assets.root().join("terrain/Cliff.chunks")).unwrap();
        let error = temp
            .assets
            .relocate_with_terrain_chunks("terrain/Coast.rveterrain", "terrain/Cliff.rveterrain")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(
            temp.assets
                .root()
                .join("terrain/Coast.rveterrain")
                .is_file()
        );
        assert!(temp.assets.root().join("terrain/Coast.chunks").is_dir());
    }

    #[test]
    fn terrain_relocation_keeps_uppercase_extension_chunk_companion() {
        let temp = TempAssets::new();
        temp.write("terrain/Upper-Island.RVETERRAIN");
        temp.write("terrain/Upper-Island.rveterraingen");
        fs::create_dir_all(temp.assets.root().join("terrain/Upper-Island.chunks")).unwrap();
        fs::write(
            temp.assets
                .root()
                .join("terrain/Upper-Island.chunks/chunk.bin"),
            b"chunk",
        )
        .unwrap();
        temp.assets.create_folder("", "destination").unwrap();
        let moves = temp
            .assets
            .plan_moves(
                &[
                    "terrain/Upper-Island.RVETERRAIN".into(),
                    "terrain/Upper-Island.chunks".into(),
                ],
                "destination",
            )
            .unwrap();
        assert_eq!(
            moves,
            [(
                "terrain/Upper-Island.RVETERRAIN".into(),
                "destination/Upper-Island.RVETERRAIN".into()
            )]
        );

        temp.assets
            .relocate_with_terrain_chunks(&moves[0].0, &moves[0].1)
            .unwrap();

        assert!(
            temp.assets
                .root()
                .join("destination/Upper-Island.RVETERRAIN")
                .is_file()
        );
        assert_eq!(
            fs::read(
                temp.assets
                    .root()
                    .join("destination/Upper-Island.chunks/chunk.bin")
            )
            .unwrap(),
            b"chunk"
        );
    }

    #[test]
    fn terrain_case_only_rename_moves_generator_and_reports_rollback_errors() {
        let temp = TempAssets::new();
        temp.write("Island.rveterrain");
        temp.write("Island.rveterraingen");
        temp.assets
            .relocate_with_terrain_chunks("Island.rveterrain", "island.RVETERRAIN")
            .unwrap();
        assert!(temp.assets.root().join("island.rveterraingen").exists());
        let mut step = 0;
        let error = temp
            .assets
            .relocate_terrain_with("island.RVETERRAIN", "World.rveterrain", |source, target| {
                step += 1;
                if step >= 2 {
                    Err(io::Error::other("injected"))
                } else {
                    temp.assets.relocate(source, target).map(drop)
                }
            })
            .unwrap_err();
        assert!(error.to_string().contains("rollback World.rveterrain"));
    }

    #[test]
    fn move_plan_treats_a_selected_terrain_and_its_chunks_as_one_item() {
        let temp = TempAssets::new();
        temp.write("Island.rveterrain");
        fs::create_dir(temp.assets.root().join("Island.chunks")).unwrap();
        temp.assets.create_folder("", "destination").unwrap();
        let moves = temp
            .assets
            .plan_moves(
                &["Island.rveterrain".into(), "Island.chunks".into()],
                "destination",
            )
            .unwrap();
        assert_eq!(
            moves,
            [(
                "Island.rveterrain".into(),
                "destination/Island.rveterrain".into()
            )]
        );
        temp.assets
            .relocate_with_terrain_chunks(&moves[0].0, &moves[0].1)
            .unwrap();
        assert!(
            temp.assets
                .root()
                .join("destination/Island.rveterrain")
                .is_file()
        );
        assert!(
            temp.assets
                .root()
                .join("destination/Island.chunks")
                .is_dir()
        );
        assert!(!temp.assets.root().join("Island.rveterrain").exists());
        assert!(!temp.assets.root().join("Island.chunks").exists());
    }

    #[test]
    fn moves_prune_selected_descendants_and_preserve_contents() {
        let temp = TempAssets::new();
        temp.write("source/nested/a.png");
        temp.write("b.png");
        temp.assets.create_folder("", "dest").unwrap();
        let paths = ["source", "source/nested/a.png", "b.png"].map(str::to_owned);
        let moves = temp.assets.plan_moves(&paths, "dest").unwrap();
        assert_eq!(moves.len(), 2);
        for (from, to) in moves {
            temp.assets.relocate(&from, &to).unwrap();
        }
        assert_eq!(
            fs::read(temp.assets.root().join("dest/source/nested/a.png")).unwrap(),
            b"data"
        );
        assert!(temp.assets.root().join("dest/b.png").is_file());
        assert!(!temp.assets.root().join("source").exists());
        assert!(
            temp.assets
                .plan_moves(&["dest/b.png".into()], "dest")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn moves_reject_conflicts_descendants_roots_and_invalid_destinations() {
        let temp = TempAssets::new();
        temp.write("a/file.png");
        temp.write("b/file.png");
        temp.write("dest/file.png");
        let paths = ["a/file.png".into(), "b/file.png".into()];
        assert!(temp.assets.plan_moves(&paths, "dest").is_err());
        temp.assets.create_folder("", "empty").unwrap();
        assert!(temp.assets.plan_moves(&paths, "empty").is_err());
        for folder in ["a", "a/child", "missing", "../outside", "b/file.png"] {
            assert!(
                temp.assets.plan_moves(&["a".into()], folder).is_err(),
                "{folder}"
            );
        }
        assert!(temp.assets.plan_moves(&[String::new()], "empty").is_err());
        assert!(temp.assets.relocate("a", "a/child").is_err());
        assert!(temp.assets.relocate("a/file.png", "dest/file.png").is_err());
        assert!(temp.assets.root().join("a/file.png").is_file());
    }

    #[test]
    fn trash_moves_files_and_folders_once_and_preserves_their_contents() {
        let temp = TempAssets::new();
        temp.write("d/a.png");
        temp.write("b.png");
        let bin = temp.base.join("test-bin");
        fs::create_dir(&bin).unwrap();
        let outcome = temp
            .assets
            .trash_with(
                &["d/a.png".into(), "d".into(), "b.png".into(), "b.png".into()],
                |path| fs::rename(path, bin.join(path.file_name().unwrap())),
            )
            .unwrap();
        assert_eq!(outcome.trashed, ["b.png", "d"]);
        assert!(outcome.errors.is_empty());
        assert!(temp.assets.list().unwrap().is_empty());
        assert_eq!(fs::read(bin.join("b.png")).unwrap(), b"data");
        assert_eq!(fs::read(bin.join("d/a.png")).unwrap(), b"data");
    }

    #[test]
    fn invalid_trash_selection_never_reaches_the_backend() {
        let temp = TempAssets::new();
        temp.write("keep.png");
        for paths in [
            vec![String::new()],
            vec!["../Assets".into()],
            vec!["keep.png".into(), "missing.png".into()],
        ] {
            assert!(
                temp.assets
                    .trash_with(&paths, |_| panic!("invalid selection reached trash"))
                    .is_err()
            );
        }
        assert!(temp.assets.root().is_dir());
        assert!(temp.assets.root().join("keep.png").exists());
    }

    #[test]
    fn trash_rejects_paths_through_a_folder_link_outside_assets() {
        let temp = TempAssets::new();
        let outside = temp.base.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"outside").unwrap();
        let link = temp.assets.root().join("linked");
        #[cfg(windows)]
        {
            let output = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(
            temp.assets
                .trash_with(&["linked/keep.txt".into()], |_| panic!("escaped Assets"))
                .is_err()
        );
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"outside");
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
    }

    #[test]
    fn trash_errors_preserve_failed_files_and_report_partial_success() {
        let temp = TempAssets::new();
        temp.write("a.png");
        temp.write("b.png");
        let bin = temp.base.join("test-bin");
        fs::create_dir(&bin).unwrap();
        let outcome = temp
            .assets
            .trash_with(&["a.png".into(), "b.png".into()], |path| {
                if path.file_name().unwrap() == "a.png" {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"));
                }
                fs::rename(path, bin.join(path.file_name().unwrap()))
            })
            .unwrap();
        assert_eq!(outcome.trashed, ["b.png"]);
        assert_eq!(outcome.errors, ["a.png: locked"]);
        assert_eq!(fs::read(temp.assets.root().join("a.png")).unwrap(), b"data");
        assert_eq!(fs::read(bin.join("b.png")).unwrap(), b"data");
    }

    #[test]
    fn terrain_trash_moves_manifest_and_chunks_together_and_rolls_back_on_failure() {
        let temp = TempAssets::new();
        temp.write("Upper-Island.RVETERRAIN");
        fs::create_dir(temp.assets.root().join("Upper-Island.chunks")).unwrap();
        fs::write(
            temp.assets.root().join("Upper-Island.chunks/chunk.bin"),
            b"chunk",
        )
        .unwrap();

        let failed = temp
            .assets
            .trash_with(
                &[
                    "Upper-Island.RVETERRAIN".into(),
                    "Upper-Island.chunks".into(),
                ],
                |_| Err(io::Error::other("injected trash failure")),
            )
            .unwrap();
        assert_eq!(failed.errors.len(), 1);
        assert!(failed.errors[0].contains("injected trash failure"));
        assert!(temp.assets.root().join("Upper-Island.RVETERRAIN").is_file());
        assert_eq!(
            fs::read(temp.assets.root().join("Upper-Island.chunks/chunk.bin")).unwrap(),
            b"chunk"
        );

        let bin = temp.base.join("test-bin");
        fs::create_dir(&bin).unwrap();
        let outcome = temp
            .assets
            .trash_with(
                &[
                    "Upper-Island.RVETERRAIN".into(),
                    "Upper-Island.chunks".into(),
                ],
                |path| fs::rename(path, bin.join(path.file_name().unwrap())),
            )
            .unwrap();
        assert_eq!(outcome.trashed, ["Upper-Island.RVETERRAIN"]);
        assert!(outcome.errors.is_empty());
        assert!(!temp.assets.root().join("Upper-Island.RVETERRAIN").exists());
        let staged = fs::read_dir(&bin).unwrap().next().unwrap().unwrap().path();
        assert!(staged.join("Upper-Island.RVETERRAIN").is_file());
        assert_eq!(
            fs::read(staged.join("Upper-Island.chunks/chunk.bin")).unwrap(),
            b"chunk"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "round trip through the real Windows Recycle Bin"]
    fn system_recycle_bin_round_trip_restores_a_file_and_a_folder() {
        // Exercise the same volume as the project, using only isolated build artifacts.
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("build")
            .join(format!("recycle-bin-check-{}", std::process::id()));
        let root = base.join("Assets");
        fs::create_dir_all(&root).unwrap();
        let temp = TempAssets {
            base,
            assets: AssetsDir::new(root),
        };
        temp.write("folder/nested/file.txt");
        temp.write("file.txt");
        let original_parent = engine_files::strip_windows_verbatim_prefix(
            &temp.assets.root().canonicalize().unwrap(),
        )
        .unwrap();
        let outcome = temp
            .assets
            .trash(&[
                "folder".into(),
                "folder/nested/file.txt".into(),
                "file.txt".into(),
            ])
            .unwrap();
        let sources_gone = !temp.assets.root().join("folder").exists()
            && !temp.assets.root().join("file.txt").exists();
        // Restore only this test's own items, never any other contents of the user's bin.
        let own_items: Vec<_> = trash::os_limited::list()
            .unwrap()
            .into_iter()
            .filter(|item| {
                item.original_parent == original_parent
                    && (item.name == "file.txt" || item.name == "folder")
            })
            .collect();
        let count = own_items.len();
        trash::os_limited::restore_all(own_items).unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.trashed, ["file.txt", "folder"]);
        assert!(sources_gone);
        assert_eq!(count, 2);
        assert_eq!(
            fs::read(temp.assets.root().join("file.txt")).unwrap(),
            b"data"
        );
        assert_eq!(
            fs::read(temp.assets.root().join("folder/nested/file.txt")).unwrap(),
            b"data"
        );
    }

    #[test]
    fn import_copies_and_numbers_conflicting_names() {
        let temp = TempAssets::new();
        temp.write("d/photo.png");
        let source = temp.external("photo.png");
        assert_eq!(temp.assets.import(&source, "d").unwrap(), "d/photo (1).png");
        assert_eq!(temp.assets.import(&source, "d").unwrap(), "d/photo (2).png");
        assert_eq!(temp.assets.import(&source, "").unwrap(), "photo.png");
        assert_eq!(
            fs::read(temp.assets.root().join("d/photo (1).png")).unwrap(),
            b"external"
        );
        assert_eq!(
            fs::read(temp.assets.root().join("d/photo.png")).unwrap(),
            b"data"
        );
    }

    #[test]
    fn import_rejects_ancestor_folders_and_missing_files() {
        let temp = TempAssets::new();
        assert!(temp.assets.import(&temp.base, "").is_err());
        assert!(temp.assets.import(&temp.base.join("none.png"), "").is_err());
        assert!(temp.assets.list().unwrap().is_empty());
    }

    #[test]
    fn import_copies_whole_folders_and_numbers_conflicts_without_losing_structure() {
        let temp = TempAssets::new();
        let source = temp.base.join("Incoming.folder");
        fs::create_dir_all(source.join("nested/empty")).unwrap();
        fs::write(source.join("nested/file.txt"), b"contents").unwrap();
        temp.write("destination/keep.txt");
        for expected in [
            "destination/Incoming.folder",
            "destination/Incoming.folder (1)",
        ] {
            assert_eq!(
                temp.assets.import(&source, "destination").unwrap(),
                expected
            );
            let target = temp.assets.root().join(expected);
            assert_eq!(
                fs::read(target.join("nested/file.txt")).unwrap(),
                b"contents"
            );
            assert!(target.join("nested/empty").is_dir());
        }
        assert_eq!(
            fs::read(source.join("nested/file.txt")).unwrap(),
            b"contents"
        );
        assert!(source.join("nested/empty").is_dir());
        assert_eq!(
            fs::read(temp.assets.root().join("destination/keep.txt")).unwrap(),
            b"data"
        );
    }

    #[test]
    fn folder_import_cannot_recurse_into_itself() {
        let temp = TempAssets::new();
        temp.write("folder/keep.txt");
        assert!(temp.assets.import(temp.assets.root(), "").is_err());
        assert!(
            temp.assets
                .import(&temp.assets.root().join("folder"), "folder")
                .is_err()
        );
        assert_eq!(
            fs::read(temp.assets.root().join("folder/keep.txt")).unwrap(),
            b"data"
        );
        assert!(!temp.assets.root().join("folder/folder").exists());
    }

    #[test]
    fn folder_import_removes_its_partial_copy_when_a_nested_link_is_rejected() {
        let temp = TempAssets::new();
        let source = temp.base.join("Incoming");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("file.txt"), b"original").unwrap();
        let link = source.join("linked");
        #[cfg(windows)]
        {
            let output = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&link)
                .arg(&source)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&source, &link).unwrap();
        assert!(temp.assets.import(&source, "").is_err());
        assert!(!temp.assets.root().join("Incoming").exists());
        assert_eq!(fs::read(source.join("file.txt")).unwrap(), b"original");
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
    }
}
