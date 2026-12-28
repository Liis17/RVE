//! Ссылки сцен, префабов, тирейнов, деревьев, моделей glTF и `prefabs.rveprefabs` на файлы ресурсов: поиск перед переименованием
//! или удалением в панели Project и переписывание после переименования.
//!
//! Ссылкой считается любое строковое значение TOML, равное virtual path файла (`/a/b.fbx`) или
//! начинающееся с пути папки и `/`. Файлы переписываются через `toml_edit`, поэтому меняются
//! только сами строки, а комментарии и форматирование сохраняются.
//!
//! Модели `.gltf` и `.glb` ссылаются на буферы и изображения относительными URI, поэтому правка
//! нужна и при переносе самой модели: URI пересчитываются от её нового пути.

use crate::assets_fs::{AssetEntry, AssetKind, AssetsDir, is_gltf, is_tree, renamed_path};
use crate::scene_edit::write_atomic;
use engine_project::{PREFAB_CATALOG_FILE_NAME, PrefabCatalogFile};
use engine_scene::SceneDocument;
use std::path::Path;
use toml_edit::visit_mut::VisitMut;

/// Переименование ресурса: пути от корня `Assets/` без ведущей черты, как в [`AssetEntry`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathRemap {
    old: String,
    new: String,
}

impl PathRemap {
    pub fn new(old: &str, new: &str) -> Self {
        Self {
            old: format!("/{}", old.trim_start_matches('/')),
            new: format!("/{}", new.trim_start_matches('/')),
        }
    }

    /// Новый virtual path для `value`, если он указывает на переименованный файл или внутрь папки.
    pub fn map(&self, value: &str) -> Option<String> {
        if value == self.old {
            return Some(self.new.clone());
        }
        let rest = value.strip_prefix(&self.old)?.strip_prefix('/')?;
        Some(format!("{}/{rest}", self.new))
    }

    /// Как [`Self::map`], но для пути от корня `Assets/` без ведущей черты.
    pub fn map_asset_path(&self, path: &str) -> Option<String> {
        self.map(&format!("/{path}"))
            .map(|mapped| mapped.trim_start_matches('/').to_owned())
    }
}

/// Файл, который ссылается на ресурс.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReferenceSource {
    /// Сцена или префаб, путь от корня `Assets/`.
    Asset(String),
    /// `prefabs.rveprefabs` в корне проекта.
    ProjectPrefabs,
}

impl std::fmt::Display for ReferenceSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Asset(path) => write!(f, "Assets/{path}"),
            Self::ProjectPrefabs => f.write_str(PREFAB_CATALOG_FILE_NAME),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    pub source: ReferenceSource,
    /// Число строк-ссылок в файле.
    pub count: usize,
}

/// Считает ссылки на `remap.old` в тексте TOML.
pub fn count_in_text(text: &str, remap: &PathRemap) -> Result<usize, String> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    let mut visitor = Rewrite {
        remap,
        replace: false,
        count: 0,
    };
    visitor.visit_document_mut(&mut document);
    Ok(visitor.count)
}

/// Переписывает ссылки в тексте TOML; `None` — ссылок нет и текст не меняется.
pub fn rewrite_text(text: &str, remap: &PathRemap) -> Result<Option<String>, String> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    let mut visitor = Rewrite {
        remap,
        replace: true,
        count: 0,
    };
    visitor.visit_document_mut(&mut document);
    if visitor.count == 0 {
        return Ok(None);
    }
    let rewritten = document.to_string();
    // toml_edit пишет `\n`; файл с окончаниями `\r\n` (checkout Windows) их сохраняет.
    Ok(Some(if text.contains("\r\n") {
        rewritten.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        rewritten
    }))
}

fn generator_references(
    text: &str,
    remap: &PathRemap,
    replace: bool,
) -> Result<(String, usize), String> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    let heightmap = document
        .get("base")
        .and_then(|base| base.get("kind"))
        .and_then(toml_edit::Item::as_str)
        == Some("heightmap");
    let mut count = 0;
    for section in heightmap.then_some("base").into_iter().chain(["geo"]) {
        if let Some(value) = document
            .get_mut(section)
            .and_then(|section| section.get_mut("path"))
            .and_then(toml_edit::Item::as_value_mut)
            && let Some(path) = value.as_str()
            && let Some(mapped) = if path.starts_with('/') {
                remap.map(path)
            } else {
                remap.map_asset_path(path)
            }
        {
            count += 1;
            if replace {
                let decor = value.decor().clone();
                *value = mapped.into();
                *value.decor_mut() = decor;
            }
        }
    }
    let text_out = document.to_string();
    Ok((
        if text.contains("\r\n") {
            text_out.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text_out
        },
        count,
    ))
}

pub(crate) fn is_generator(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("rveterraingen"))
}

fn count_terrain_references(text: &str, remap: &PathRemap) -> Result<usize, String> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    Ok(rewrite_terrain_paths(&mut document, remap, false))
}

fn rewrite_terrain_references(text: &str, remap: &PathRemap) -> Result<Option<String>, String> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    if rewrite_terrain_paths(&mut document, remap, true) == 0 {
        return Ok(None);
    }
    let rewritten = document.to_string();
    Ok(Some(if text.contains("\r\n") {
        rewritten.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        rewritten
    }))
}

/// Карты слоёв и ресурсы типов растительности манифеста.
fn rewrite_terrain_paths(
    document: &mut toml_edit::DocumentMut,
    remap: &PathRemap,
    replace: bool,
) -> usize {
    let mut count = 0;
    for (section, keys) in [
        ("layers", ["albedo", "normal", "height"]),
        ("foliage_types", ["texture", "model", "materials"]),
    ] {
        let Some(entries) = document
            .get_mut(section)
            .and_then(toml_edit::Item::as_array_of_tables_mut)
        else {
            continue;
        };
        for entry in entries.iter_mut() {
            for key in keys {
                match entry.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
                    Some(toml_edit::Value::Array(paths)) => {
                        for path in paths.iter_mut() {
                            count += usize::from(remap_path(path, remap, replace));
                        }
                    }
                    Some(path) => count += usize::from(remap_path(path, remap, replace)),
                    None => {}
                }
            }
        }
    }
    count
}

struct Rewrite<'a> {
    remap: &'a PathRemap,
    replace: bool,
    count: usize,
}

impl VisitMut for Rewrite<'_> {
    fn visit_string_mut(&mut self, node: &mut toml_edit::Formatted<String>) {
        if let Some(mapped) = self.remap.map(node.value()) {
            self.count += 1;
            if self.replace {
                let decor = node.decor().clone();
                *node = toml_edit::Formatted::new(mapped);
                *node.decor_mut() = decor;
            }
        }
    }
}

/// Все сцены и префабы в `Assets/` и `prefabs.rveprefabs`, ссылающиеся на `remap.old`.
/// Нечитаемые файлы попадают в `errors` и не считаются ссылками.
pub fn scan(project_root: &Path, assets: &AssetsDir, remap: &PathRemap) -> ScanResult {
    scan_all(project_root, assets, std::slice::from_ref(remap))
}

/// [`scan`] для нескольких ресурсов сразу: каждый файл читается один раз.
fn scan_all(project_root: &Path, assets: &AssetsDir, remaps: &[PathRemap]) -> ScanResult {
    let mut result = ScanResult::default();
    let mut files = Vec::new();
    match assets.list() {
        Ok(entries) => collect_documents(&entries, &mut files),
        Err(error) => result.errors.push(format!("Assets: {error}")),
    }
    let mut sources: Vec<(ReferenceSource, std::path::PathBuf)> = Vec::new();
    for path in files {
        match assets.resolve(&path) {
            Ok(file) => sources.push((ReferenceSource::Asset(path), file)),
            Err(error) => result.errors.push(format!("{path}: {error}")),
        }
    }
    let catalog = project_root.join(PREFAB_CATALOG_FILE_NAME);
    if catalog.is_file() {
        sources.push((ReferenceSource::ProjectPrefabs, catalog));
    }
    for (source, file) in sources {
        let counted = std::fs::read(&file)
            .map_err(|error| error.to_string())
            .and_then(|bytes| count_references(&source, &bytes, remaps));
        match counted {
            Ok(0) => {}
            Ok(count) => result.references.push(Reference { source, count }),
            Err(error) => result.errors.push(format!("{source}: {error}")),
        }
    }
    result
}

fn count_references(
    source: &ReferenceSource,
    bytes: &[u8],
    remaps: &[PathRemap],
) -> Result<usize, String> {
    if let ReferenceSource::Asset(path) = source
        && is_gltf(path)
    {
        let files = engine_assets::gltf_references(bytes, path)?;
        return Ok(files
            .iter()
            .filter(|file| map_all(remaps, file).is_some())
            .count());
    }
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    let mut count = 0;
    for remap in remaps {
        count += match source {
            ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Terrain => {
                count_terrain_references(text, remap)?
            }
            ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Material => {
                rewrite_material(text, remap, false)?.1
            }
            ReferenceSource::Asset(path) if is_tree(path) => rewrite_tree(text, remap, false)?.1,
            ReferenceSource::Asset(path) if is_generator(path) => {
                generator_references(text, remap, false)?.1
            }
            _ => count_in_text(text, remap)?,
        };
    }
    Ok(count)
}

fn map_all(remaps: &[PathRemap], value: &str) -> Option<String> {
    remaps.iter().find_map(|remap| remap.map(value))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScanResult {
    pub references: Vec<Reference>,
    pub errors: Vec<String>,
}

fn collect_documents(entries: &[AssetEntry], files: &mut Vec<String>) {
    for entry in entries {
        if entry.is_dir {
            collect_documents(&entry.children, files);
        } else if matches!(
            AssetKind::of(&entry.path),
            AssetKind::Scene | AssetKind::Prefab | AssetKind::Terrain | AssetKind::Material
        ) || is_tree(&entry.path)
            || is_gltf(&entry.path)
            || is_generator(&entry.path)
        {
            files.push(entry.path.clone());
        }
    }
}

// У материала строковые свойства — virtual paths, а shader — отдельная ссылка.
// Поддерживаем обе легальные формы, не переписывая enum-поля и комментарии.
fn rewrite_material(
    text: &str,
    remap: &PathRemap,
    replace: bool,
) -> Result<(String, usize), String> {
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    let mut count = 0;
    let mut visit = |value: &mut toml_edit::Value| {
        count += usize::from(remap_path(value, remap, replace));
    };
    if let Some(shader) = doc
        .get_mut("shader")
        .and_then(toml_edit::Item::as_value_mut)
    {
        visit(shader);
    }
    if let Some(properties) = doc.get_mut("properties") {
        if let Some(table) = properties.as_table_mut() {
            for (_, item) in table.iter_mut() {
                if let Some(value) = item.as_value_mut() {
                    visit(value);
                }
            }
        } else if let Some(table) = properties.as_inline_table_mut() {
            for (_, value) in table.iter_mut() {
                visit(value);
            }
        }
    }
    let result = doc.to_string();
    Ok((
        if text.contains("\r\n") {
            result.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            result
        },
        count,
    ))
}

/// Ссылка поля, где допустимы пути и с ведущей чертой, и без неё.
fn remap_path(value: &mut toml_edit::Value, remap: &PathRemap, replace: bool) -> bool {
    let toml_edit::Value::String(node) = value else {
        return false;
    };
    let mapped = if node.value().starts_with('/') {
        remap.map(node.value())
    } else {
        remap.map_asset_path(node.value())
    };
    let Some(mapped) = mapped else {
        return false;
    };
    if replace {
        let decor = node.decor().clone();
        *node = toml_edit::Formatted::new(mapped);
        *node.decor_mut() = decor;
    }
    true
}

/// Текстуры коры и листьев `.rvetree`.
fn rewrite_tree(text: &str, remap: &PathRemap, replace: bool) -> Result<(String, usize), String> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| error.to_string())?;
    let mut count = 0;
    for (section, key) in [
        ("bark", "texture"),
        ("bark", "normal_texture"),
        ("leaves", "texture"),
    ] {
        if let Some(value) = document
            .get_mut(section)
            .and_then(|section| section.get_mut(key))
            .and_then(toml_edit::Item::as_value_mut)
        {
            count += usize::from(remap_path(value, remap, replace));
        }
    }
    let result = document.to_string();
    Ok((
        if text.contains("\r\n") {
            result.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            result
        },
        count,
    ))
}

/// Запись файла; в тестах подменяется, чтобы воспроизвести сбой посередине.
type FileWriter<'a> = dyn FnMut(&Path, &[u8]) -> Result<(), String> + 'a;

/// Правка одного файла, подготовленная до переименования.
struct PreparedRewrite {
    /// Файл после переименования.
    source: ReferenceSource,
    original: Vec<u8>,
    rewritten: Vec<u8>,
}

/// Переименовывает `path` в `new_name` и, если `update_references`, переписывает ссылки в
/// найденных до переименования файлах. Возвращает новый путь и переписанные файлы.
///
/// Все правки читаются по старым путям и проверяются тем же разбором, что и при загрузке, до
/// переименования; любая ошибка отменяет операцию без изменений на диске. Если запись падает
/// после переименования, уже записанные файлы восстанавливаются, а ресурс получает исходное имя.
pub fn rename_with_references(
    project_root: &Path,
    assets: &AssetsDir,
    path: &str,
    new_name: &str,
    references: &[Reference],
    update_references: bool,
) -> Result<(String, Vec<ReferenceSource>), String> {
    rename_with_writer(
        project_root,
        assets,
        path,
        new_name,
        if update_references { references } else { &[] },
        &mut |file, contents| write_atomic(file, contents),
    )
}

fn rename_with_writer(
    project_root: &Path,
    assets: &AssetsDir,
    path: &str,
    new_name: &str,
    references: &[Reference],
    write: &mut FileWriter<'_>,
) -> Result<(String, Vec<ReferenceSource>), String> {
    crate::assets_fs::validate_name(new_name).map_err(|error| error.to_string())?;
    relocate_with_writer(
        project_root,
        assets,
        path,
        &renamed_path(path, new_name),
        references,
        write,
    )
}

/// Подготавливает все ссылки до любых перемещений, затем переносит и записывает
/// пакет целиком. Rollback восстанавливает исходные байты и пути.
pub fn move_batch(
    project_root: &Path,
    assets: &AssetsDir,
    moves: &[(String, String)],
) -> Result<Vec<ReferenceSource>, String> {
    let remaps = moves
        .iter()
        .map(|(a, b)| PathRemap::new(a, b))
        .collect::<Vec<_>>();
    let found = scan_all(project_root, assets, &remaps);
    if !found.errors.is_empty() {
        return Err(format!(
            "Перенос отменён: {}",
            unreadable_message(&found.errors)
        ));
    }
    let mut sources: Vec<_> = found
        .references
        .into_iter()
        .map(|reference| reference.source)
        .collect();
    // URI перенесённой модели отсчитываются от её папки, даже если её файлы остались на месте.
    for path in moved_gltf(assets, &remaps)? {
        let source = ReferenceSource::Asset(path);
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    let mut rewrites = Vec::new();
    for source in &sources {
        let rewrite = prepare_rewrite(project_root, assets, source, &remaps, None)
            .map_err(|error| format!("{source}: {error}"))?;
        rewrites.extend(rewrite);
    }
    let mut relocated: Vec<(&str, &str)> = Vec::new();
    let mut written = Vec::new();
    let transaction: Result<(), String> = (|| {
        for (source, target) in moves {
            assets
                .relocate_with_terrain_chunks(source, target)
                .map_err(|error| format!("{source} → {target}: {error}"))?;
            relocated.push((source, target));
        }
        for rewrite in &rewrites {
            let file = source_file(project_root, assets, &rewrite.source)?;
            write_atomic(&file, &rewrite.rewritten)?;
            written.push((rewrite, file));
        }
        Ok(())
    })();
    if let Err(error) = transaction {
        let mut message = format!("Перенос отменён: {error}");
        for (rewrite, file) in written.into_iter().rev() {
            if let Err(error) = write_atomic(&file, &rewrite.original) {
                message.push_str(&format!("; не восстановлен {}: {error}", rewrite.source));
            }
        }
        for (source, target) in relocated.into_iter().rev() {
            if let Err(error) = assets.relocate_with_terrain_chunks(target, source) {
                message.push_str(&format!("; {target} не возвращён в {source}: {error}"));
            }
        }
        return Err(message);
    }
    Ok(rewrites.into_iter().map(|rewrite| rewrite.source).collect())
}

/// Модели glTF, которые переносятся сами или вместе с папкой.
fn moved_gltf(assets: &AssetsDir, remaps: &[PathRemap]) -> Result<Vec<String>, String> {
    let entries = assets.list().map_err(|error| error.to_string())?;
    let mut files = Vec::new();
    collect_documents(&entries, &mut files);
    files.retain(|path| is_gltf(path) && map_all(remaps, &format!("/{path}")).is_some());
    Ok(files)
}

/// Ошибка [`retarget_references`].
#[derive(Debug)]
pub struct RetargetError {
    pub message: String,
    /// Записей не было либо все затронутые файлы побайтно совпадают с исходными.
    pub restored: bool,
}

/// Переводит ссылки проекта с изображения `path` на уже созданный из него PNG `target`; сам файл
/// не перемещается, явно заданный `mimeType` изображений glTF обновляется.
/// При ошибке уже записанные файлы восстанавливаются.
pub fn retarget_references(
    project_root: &Path,
    assets: &AssetsDir,
    path: &str,
    target: &str,
) -> Result<Vec<ReferenceSource>, RetargetError> {
    retarget_with_writer(project_root, assets, path, target, &mut |file, contents| {
        write_atomic(file, contents)
    })
}

fn retarget_with_writer(
    project_root: &Path,
    assets: &AssetsDir,
    path: &str,
    target: &str,
    write: &mut FileWriter<'_>,
) -> Result<Vec<ReferenceSource>, RetargetError> {
    let untouched = |message| RetargetError {
        message,
        restored: true,
    };
    let remap = [PathRemap::new(path, target)];
    let found = scan_all(project_root, assets, &remap);
    if !found.errors.is_empty() {
        return Err(untouched(unreadable_message(&found.errors)));
    }
    // Все правки готовятся до первой записи.
    let mut prepared = Vec::new();
    for Reference { source, .. } in &found.references {
        let rewrite = prepare_rewrite(project_root, assets, source, &remap, Some("image/png"))
            .and_then(|rewrite| Ok((rewrite, source_file(project_root, assets, source)?)))
            .map_err(|error| untouched(format!("{source}: {error}")))?;
        if let (Some(rewrite), file) = rewrite {
            prepared.push((rewrite, file));
        }
    }
    for (index, (rewrite, file)) in prepared.iter().enumerate() {
        let Err(error) = write(file, &rewrite.rewritten) else {
            continue;
        };
        let mut message = format!("{}: {error}", rewrite.source);
        for (rewrite, file) in prepared[..index].iter().rev() {
            if let Err(error) = write(file, &rewrite.original) {
                message.push_str(&format!("; не восстановлен {}: {error}", rewrite.source));
            }
        }
        // Файл, на котором запись упала, тоже проверяется: итог важнее ответа записи.
        let restored = prepared[..=index].iter().all(|(rewrite, file)| {
            std::fs::read(file).is_ok_and(|contents| contents == rewrite.original)
        });
        return Err(RetargetError { message, restored });
    }
    Ok(prepared
        .into_iter()
        .map(|(rewrite, _)| rewrite.source)
        .collect())
}

/// Нечитаемый файл может ссылаться на ресурс в любой папке, поэтому операция не выполняется.
fn unreadable_message(errors: &[String]) -> String {
    format!(
        "ссылки в этих файлах нельзя проверить, исправьте их или уберите из Assets: {}",
        errors.join("; ")
    )
}

/// Переносит ресурс между папками с теми же проверками и откатом, что и переименование.
#[cfg(test)]
pub fn move_with_references(
    project_root: &Path,
    assets: &AssetsDir,
    path: &str,
    target: &str,
    references: &[Reference],
) -> Result<(String, Vec<ReferenceSource>), String> {
    relocate_with_writer(
        project_root,
        assets,
        path,
        target,
        references,
        &mut |file, contents| write_atomic(file, contents),
    )
}

fn relocate_with_writer(
    project_root: &Path,
    assets: &AssetsDir,
    path: &str,
    target: &str,
    references: &[Reference],
    write: &mut FileWriter<'_>,
) -> Result<(String, Vec<ReferenceSource>), String> {
    let remaps = [PathRemap::new(path, target)];
    let mut prepared = Vec::new();
    for reference in references {
        let rewrite = prepare_rewrite(project_root, assets, &reference.source, &remaps, None)
            .map_err(|error| format!("{}: {error}", reference.source))?;
        prepared.extend(rewrite);
    }
    let target = assets
        .relocate_with_terrain_chunks(path, target)
        .map_err(|error| error.to_string())?;

    let mut written: Vec<(&PreparedRewrite, std::path::PathBuf)> = Vec::new();
    for rewrite in &prepared {
        let result = source_file(project_root, assets, &rewrite.source)
            .and_then(|file| write(&file, &rewrite.rewritten).map(|()| file));
        match result {
            Ok(file) => written.push((rewrite, file)),
            Err(error) => {
                let mut message = format!(
                    "{}: {error}; переименование {path} отменено",
                    rewrite.source
                );
                for (restored, file) in written.iter().rev() {
                    if let Err(error) = write(file, &restored.original) {
                        message
                            .push_str(&format!("; не восстановлен {}: {error}", restored.source));
                    }
                }
                if let Err(error) = assets.relocate_with_terrain_chunks(&target, path) {
                    message.push_str(&format!(
                        "; {target} не переименован обратно в {path}: {error}"
                    ));
                }
                return Err(message);
            }
        }
    }
    let written = written
        .into_iter()
        .map(|(rewrite, _)| rewrite.source.clone())
        .collect();
    Ok((target, written))
}

/// Читает файл по пути до переименования и готовит его новое содержимое; `None` — менять нечего.
/// `image_type` — новый MIME-тип, если изображения заменяются файлами другого формата.
fn prepare_rewrite(
    project_root: &Path,
    assets: &AssetsDir,
    source: &ReferenceSource,
    remaps: &[PathRemap],
    image_type: Option<&str>,
) -> Result<Option<PreparedRewrite>, String> {
    let file = source_file(project_root, assets, source)?;
    let original = std::fs::read(&file).map_err(|error| error.to_string())?;
    // Файл внутри переименованной папки после переименования лежит по новому пути.
    let target = match source {
        ReferenceSource::Asset(path) => ReferenceSource::Asset(
            remaps
                .iter()
                .find_map(|remap| remap.map_asset_path(path))
                .unwrap_or_else(|| path.clone()),
        ),
        ReferenceSource::ProjectPrefabs => ReferenceSource::ProjectPrefabs,
    };
    let rewritten = match (source, &target) {
        (ReferenceSource::Asset(old), ReferenceSource::Asset(new)) if is_gltf(old) => {
            engine_assets::rewrite_gltf_references(&original, old, new, image_type, |file| {
                map_all(remaps, file)
            })?
            .map(|(bytes, _)| bytes)
        }
        _ => {
            let text = std::str::from_utf8(&original).map_err(|error| error.to_string())?;
            let mut rewritten: Option<String> = None;
            for remap in remaps {
                let next = rewrite_source(source, rewritten.as_deref().unwrap_or(text), remap)?;
                rewritten = next.or(rewritten);
            }
            if let Some(rewritten) = &rewritten {
                validate(&target, rewritten)?;
            }
            rewritten.map(String::into_bytes)
        }
    };
    Ok(rewritten.map(|rewritten| PreparedRewrite {
        source: target,
        original,
        rewritten,
    }))
}

/// Переписывает текстовый формат; `None` — ссылок нет.
fn rewrite_source(
    source: &ReferenceSource,
    original: &str,
    remap: &PathRemap,
) -> Result<Option<String>, String> {
    Ok(match source {
        ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Terrain => {
            rewrite_terrain_references(original, remap)?
        }
        ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Material => {
            let (text, count) = rewrite_material(original, remap, true)?;
            (count > 0).then_some(text)
        }
        ReferenceSource::Asset(path) if is_tree(path) => {
            let (text, count) = rewrite_tree(original, remap, true)?;
            (count > 0).then_some(text)
        }
        ReferenceSource::Asset(path) if is_generator(path) => {
            let (text, count) = generator_references(original, remap, true)?;
            (count > 0).then_some(text)
        }
        _ => rewrite_text(original, remap)?,
    })
}

fn source_file(
    project_root: &Path,
    assets: &AssetsDir,
    source: &ReferenceSource,
) -> Result<std::path::PathBuf, String> {
    match source {
        ReferenceSource::Asset(path) => assets.resolve(path).map_err(|error| error.to_string()),
        ReferenceSource::ProjectPrefabs => Ok(project_root.join(PREFAB_CATALOG_FILE_NAME)),
    }
}

fn validate(source: &ReferenceSource, text: &str) -> Result<(), String> {
    match source {
        ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Prefab => {
            SceneDocument::parse_prefab(path, text)
                .map(drop)
                .map_err(|error| error.to_string())
        }
        ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Terrain => {
            engine_terrain::TerrainDesc::from_toml(text)
                .map(drop)
                .map_err(|error| error.to_string())
        }
        ReferenceSource::Asset(path) if AssetKind::of(path) == AssetKind::Material => {
            engine_scene::MaterialAsset::parse(path, text)
                .map(drop)
                .map_err(|error| error.to_string())
        }
        ReferenceSource::Asset(path) if is_tree(path) => engine_tree::TreeAsset::parse(text)
            .map(drop)
            .map_err(|error| error.to_string()),
        ReferenceSource::Asset(path) if is_generator(path) => {
            engine_terrain_gen::GeneratorSettings::from_toml(text)
                .map(drop)
                .map_err(|error| error.to_string())
        }
        ReferenceSource::Asset(path) => SceneDocument::parse(path, text)
            .map(drop)
            .map_err(|error| error.to_string()),
        ReferenceSource::ProjectPrefabs => PrefabCatalogFile::parse(text).map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn generator_heightmap_scan_rewrite_and_rollback_preserve_comments() {
        for prefix in ["", "/"] {
            let project = TempProject::new();
            project.write("Assets/old.png", "image");
            let text = format!(
                "# settings\n[base] # base\nkind = \"heightmap\"\npath = \"{prefix}old.png\" # source\nmin_height=0.0\nmax_height=10.0\ndetail=0.0\n"
            );
            project.write("Assets/Island.rveterraingen", &text);
            project.write("Assets/broken.rveterraingen", "[");
            let assets = project.assets();
            let remap = PathRemap::new("old.png", "new.png");
            let found = scan(&project.0, &assets, &remap);
            assert_eq!(found.errors.len(), 1);
            assert_eq!(
                found.references,
                [Reference {
                    source: ReferenceSource::Asset("Island.rveterraingen".into()),
                    count: 1
                }]
            );
            assert!(
                relocate_with_writer(
                    &project.0,
                    &assets,
                    "old.png",
                    "new.png",
                    &found.references,
                    &mut |_, _| Err("injected".into())
                )
                .is_err()
            );
            assert_eq!(project.read("Assets/Island.rveterraingen"), text);
            assert!(assets.resolve("old.png").unwrap().exists());
            rename_with_references(
                &project.0,
                &assets,
                "old.png",
                "new.png",
                &found.references,
                true,
            )
            .unwrap();
            assert_eq!(
                project.read("Assets/Island.rveterraingen"),
                text.replace("old.png", "new.png")
            );
        }
        let text = "[geo]\npath = \"maps/area.rvegeo\" # source\nscale = 0.5\n\n[base]\nkind = \"heightmap\"\npath = \"/maps/height.png\"\nmin_height = 0.0\nmax_height = 10.0\n";
        for (from, to, count) in [
            ("maps/area.rvegeo", "maps/new.rvegeo", 1),
            ("maps", "real", 2),
        ] {
            let project = TempProject::new();
            project.write("Assets/Island.rveterraingen", text);
            project.write("Assets/maps/area.rvegeo", "area");
            project.write("Assets/maps/height.png", "image");
            let assets = project.assets();
            let found = scan(&project.0, &assets, &PathRemap::new(from, to));
            assert_eq!(found.references[0].count, count);
            let name = to.rsplit('/').next().unwrap();
            rename_with_references(&project.0, &assets, from, name, &found.references, true)
                .unwrap();
            assert_eq!(
                project.read("Assets/Island.rveterraingen"),
                text.replace(from, to)
            );
        }
        let remap = PathRemap::new("old.png", "new.png");
        assert_eq!(
            generator_references("[base]\nkind='noise'\npath='old.png'", &remap, true)
                .unwrap()
                .1,
            0
        );
    }

    #[test]
    fn terrain_physics_material_is_a_reference_and_follows_rename() {
        let project = TempProject::new();
        project.write("Assets/ground.rvephysmat", "friction = 0.5\n");
        project.write("Assets/main.rvescene", "[[assets]]\npath = \"/ground.rvephysmat\"\n[[assets]]\npath = \"/ground.rveterrain\"\n[[objects]]\nid = \"ground\"\nstatic = true\n[objects.terrain]\nterrain = \"/ground.rveterrain\"\nphysics_material = \"/ground.rvephysmat\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n");
        let assets = project.assets();
        let remap = PathRemap::new("ground.rvephysmat", "renamed.rvephysmat");
        // Delete uses the same scan to warn about references before removing an asset.
        let found = scan(&project.0, &assets, &remap);
        assert!(found.errors.is_empty(), "{:?}", found.errors);
        assert_eq!(found.references.len(), 1);
        assert_eq!(found.references[0].count, 2);
        rename_with_references(
            &project.0,
            &assets,
            "ground.rvephysmat",
            "renamed.rvephysmat",
            &found.references,
            true,
        )
        .unwrap();
        let text = project.read("Assets/main.rvescene");
        let scene = SceneDocument::parse("main.rvescene", &text).unwrap();
        assert_eq!(
            scene.objects[0]
                .terrain
                .as_ref()
                .unwrap()
                .physics_material
                .as_ref()
                .unwrap()
                .as_str(),
            "renamed.rvephysmat"
        );
        assert!(project.0.join("Assets/renamed.rvephysmat").is_file());
        assert!(!project.0.join("Assets/ground.rvephysmat").exists());
    }

    #[test]
    fn remap_matches_the_file_and_paths_inside_a_folder_only() {
        let file = PathRemap::new("models/a.fbx", "models/b.fbx");
        assert_eq!(file.map("/models/a.fbx").as_deref(), Some("/models/b.fbx"));
        assert_eq!(file.map("/models/a.fbx.meta"), None);
        assert_eq!(file.map("/models/a.fbxx"), None);

        let folder = PathRemap::new("models", "meshes");
        assert_eq!(
            folder.map("/models/sub/a.fbx").as_deref(),
            Some("/meshes/sub/a.fbx")
        );
        assert_eq!(folder.map("/models2/a.fbx"), None);
        assert_eq!(folder.map("models/a.fbx"), None);
        assert_eq!(
            folder.map_asset_path("models/x.rvescene").as_deref(),
            Some("meshes/x.rvescene")
        );
    }

    #[test]
    fn rewrite_keeps_comments_and_formatting_and_touches_only_matching_strings() {
        let text = "# Заголовок\n[[assets]]\npath = \"/models/a.fbx\" # модель\n\n\
                    [[objects]]\nid = \"cube\"\n[objects.mesh_renderer]\nmodel   =   '/models/a.fbx'\n\
                    [objects.extra]\nlist = [\"/models/a.fbx\", \"/other.png\"]\nname = \"/models/a.fbx2\"\n";
        let remap = PathRemap::new("models/a.fbx", "models/b.fbx");
        assert_eq!(count_in_text(text, &remap).unwrap(), 3);
        let rewritten = rewrite_text(text, &remap).unwrap().unwrap();
        assert_eq!(
            rewritten,
            "# Заголовок\n[[assets]]\npath = \"/models/b.fbx\" # модель\n\n\
             [[objects]]\nid = \"cube\"\n[objects.mesh_renderer]\nmodel   =   \"/models/b.fbx\"\n\
             [objects.extra]\nlist = [\"/models/b.fbx\", \"/other.png\"]\nname = \"/models/a.fbx2\"\n"
        );
        assert_eq!(
            rewrite_text("a = \"/x.png\"\n", &remap).unwrap(),
            None,
            "без ссылок текст не переписывается"
        );
        assert!(count_in_text("a = [", &remap).is_err());
        let crlf = "# c\r\npath = \"/models/a.fbx\"\r\n";
        assert_eq!(
            rewrite_text(crlf, &remap).unwrap().unwrap(),
            "# c\r\npath = \"/models/b.fbx\"\r\n",
            "окончания строк Windows сохраняются"
        );
    }

    #[test]
    fn terrain_layer_paths_are_scanned_and_rewritten_with_or_without_leading_slash() {
        let project = TempProject::new();
        let assets = project.assets();
        let manifest_path = engine_files::VirtualPath::parse("Terrains/World.rveterrain").unwrap();
        let texture_path =
            engine_files::VirtualPath::parse("Terrains/World.layers/default.png").unwrap();
        let mut scene = crate::scene_edit::EditorScene::new_untitled().unwrap();
        let png = crate::terrain_edit::grey_albedo_png().unwrap();
        scene
            .create_terrain(
                manifest_path.clone(),
                texture_path.clone(),
                png.clone(),
                [0.0; 3],
            )
            .unwrap();
        let generated = scene
            .terrains()
            .by_path(manifest_path.as_str())
            .unwrap()
            .terrain()
            .desc()
            .to_toml()
            .unwrap();
        assert!(generated.contains("/Terrains/World.layers/default.png"));
        project.write("Assets/Terrains/World.rveterrain", &generated);
        project.write(
            "Assets/Terrains/Relative.rveterrain",
            &generated.replace(
                "/Terrains/World.layers/default.png",
                "Terrains/World.layers/default.png",
            ),
        );
        fs::create_dir_all(project.0.join("Assets/Terrains/World.layers")).unwrap();
        fs::write(
            project.0.join("Assets/Terrains/World.layers/default.png"),
            png,
        )
        .unwrap();

        let remap = PathRemap::new(
            "Terrains/World.layers/default.png",
            "Terrains/World.layers/renamed.png",
        );
        let references = scan(&project.0, &assets, &remap).references;
        assert_eq!(references.len(), 2);
        assert!(references.iter().all(|reference| reference.count == 1));
        assert!(references.iter().any(|reference| {
            reference.source == ReferenceSource::Asset("Terrains/World.rveterrain".to_owned())
        }));

        rename_with_references(
            &project.0,
            &assets,
            "Terrains/World.layers/default.png",
            "renamed.png",
            &references,
            true,
        )
        .unwrap();
        assert!(
            project
                .read("Assets/Terrains/World.rveterrain")
                .contains("/Terrains/World.layers/renamed.png")
        );
        assert!(
            project
                .read("Assets/Terrains/Relative.rveterrain")
                .contains("Terrains/World.layers/renamed.png")
        );

        let delete_references = scan(
            &project.0,
            &assets,
            &PathRemap::new(
                "Terrains/World.layers/renamed.png",
                "Terrains/World.layers/deleted.png",
            ),
        );
        assert_eq!(delete_references.references.len(), 2);
        assert!(delete_references.errors.is_empty());
    }

    #[test]
    fn terrain_foliage_resources_are_references_and_follow_renames() {
        let project = TempProject::new();
        let assets = project.assets();
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "Ground",
            "/ground.png",
        )]);
        let mesh = Some(engine_terrain::TerrainFoliageKind::Mesh);
        for (id, model) in ["/trees/oak.rvetree", "trees/oak.rvetree"]
            .iter()
            .enumerate()
        {
            let mut ty =
                engine_terrain::TerrainFoliageType::with_kind(id as u8, format!("Oak {id}"), mesh);
            ty.model = Some((*model).to_owned());
            ty.materials = vec!["/trees/bark.rvemat".into(), "/trees/leaf.rvemat".into()];
            desc.foliage_types.push(ty);
        }
        let mut grass = engine_terrain::TerrainFoliageType::with_kind(
            2,
            "Grass",
            Some(engine_terrain::TerrainFoliageKind::Card),
        );
        grass.texture = Some("/trees/grass.png".into());
        desc.foliage_types.push(grass);
        project.write("Assets/World.rveterrain", &desc.to_toml().unwrap());
        project.write("Assets/trees/oak.rvetree", "version = 1");

        let remap = PathRemap::new("trees/oak.rvetree", "trees/elm.rvetree");
        let found = scan(&project.0, &assets, &remap);
        assert!(found.errors.is_empty());
        assert_eq!(found.references.len(), 1);
        assert_eq!(found.references[0].count, 2);
        rename_with_references(
            &project.0,
            &assets,
            "trees/oak.rvetree",
            "elm.rvetree",
            &found.references,
            true,
        )
        .unwrap();
        let read = || {
            engine_terrain::TerrainDesc::from_toml(&project.read("Assets/World.rveterrain"))
                .unwrap()
                .foliage_types
        };
        let types = read();
        assert_eq!(types[0].model.as_deref(), Some("/trees/elm.rvetree"));
        assert_eq!(types[1].model.as_deref(), Some("trees/elm.rvetree"));

        // Открытый тирейн в памяти следует тем же правилам, что и файл.
        assert!(crate::terrain_edit::remap_terrain_desc_paths(
            &mut desc, &remap
        ));
        assert_eq!(desc.foliage_types, types);

        // Папка: материалы частей и PNG карточки.
        let folder = PathRemap::new("trees", "forest");
        assert_eq!(
            scan(&project.0, &assets, &folder).references[0].count,
            2 + 4 + 1
        );
        let text = project.read("Assets/World.rveterrain");
        let moved = rewrite_terrain_references(&text, &folder).unwrap().unwrap();
        assert!(!moved.contains("trees/"), "{moved}");
        assert!(crate::terrain_edit::remap_terrain_desc_paths(
            &mut desc, &folder
        ));
        assert_eq!(
            engine_terrain::TerrainDesc::from_toml(&moved).unwrap(),
            desc
        );
    }

    #[test]
    fn tree_textures_are_references_in_both_path_forms_and_follow_moves() {
        let project = TempProject::new();
        project.write(
            "Assets/oak.rvetree",
            "version = 1 # дерево\n[bark]\ntexture = \"/tex/bark.png\"\nnormal_texture = \"tex/bark.png\"\n[leaves]\ntexture = \"/tex/leaf.png\"\n",
        );
        project.write("Assets/tex/bark.png", "");
        let assets = project.assets();
        let remap = PathRemap::new("tex/bark.png", "tex/new.png");
        let found = scan(&project.0, &assets, &remap);
        assert_eq!(found.errors, Vec::<String>::new());
        assert_eq!(found.references.len(), 1);
        assert_eq!(found.references[0].count, 2);

        move_batch(
            &project.0,
            &assets,
            &[("tex/bark.png".to_owned(), "tex/new.png".to_owned())],
        )
        .unwrap();
        let text = project.read("Assets/oak.rvetree");
        assert!(text.contains("# дерево"), "{text}");
        let tree = engine_tree::TreeAsset::parse(&text).unwrap();
        assert_eq!(tree.dependencies(), ["/tex/new.png", "/tex/leaf.png"]);
    }

    const GLTF: &str = "{\"asset\":{\"version\":\"2.0\"},\n \"buffers\":[{\"uri\":\"hero.bin\",\"byteLength\":3}],\n \"images\":[{\"uri\":\"../tex/skin.png\"}]}";

    fn gltf_project() -> TempProject {
        let project = TempProject::new();
        project.write("Assets/models/hero.gltf", GLTF);
        project.write("Assets/models/hero.bin", "abc");
        project.write("Assets/tex/skin.png", "image");
        project
    }

    #[test]
    fn gltf_uris_follow_renamed_buffers_and_images() {
        let project = gltf_project();
        let assets = project.assets();
        for (path, name, target) in [
            ("tex/skin.png", "body.png", "tex/body.png"),
            ("models/hero.bin", "data.bin", "models/data.bin"),
        ] {
            let found = scan(&project.0, &assets, &PathRemap::new(path, target));
            assert_eq!(
                found.references,
                [Reference {
                    source: ReferenceSource::Asset("models/hero.gltf".into()),
                    count: 1,
                }]
            );
            rename_with_references(&project.0, &assets, path, name, &found.references, true)
                .unwrap();
        }
        assert_eq!(
            project.read("Assets/models/hero.gltf"),
            GLTF.replace("skin.png", "body.png")
                .replace("hero.bin", "data.bin")
        );

        // Бинарный контейнер переписывается так же, а битый файл попадает в ошибки.
        let json = GLTF.replace("hero.bin", "data.bin");
        let json = format!("{json:<width$}", width = json.len().next_multiple_of(4));
        let mut glb = b"glTF\x02\0\0\0".to_vec();
        glb.extend_from_slice(&(json.len() as u32 + 20).to_le_bytes());
        glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(json.as_bytes());
        fs::write(project.0.join("Assets/models/hero.glb"), glb).unwrap();
        project.write("Assets/models/broken.gltf", "{");
        let found = scan(
            &project.0,
            &assets,
            &PathRemap::new("models/data.bin", "models/data.bin"),
        );
        assert_eq!(found.references.len(), 2);
        assert_eq!(found.errors.len(), 1, "{:?}", found.errors);
        assert!(found.errors[0].contains("broken.gltf"));
    }

    #[test]
    fn moving_a_gltf_recalculates_its_own_uris() {
        let project = gltf_project();
        let assets = project.assets();
        fs::create_dir(project.0.join("Assets/props")).unwrap();
        // Модель и текстура переезжают одним пакетом, буфер остаётся на месте.
        let written = move_batch(
            &project.0,
            &assets,
            &[
                ("models/hero.gltf".into(), "props/hero.gltf".into()),
                ("tex/skin.png".into(), "props/skin.png".into()),
            ],
        )
        .unwrap();
        assert_eq!(written, [ReferenceSource::Asset("props/hero.gltf".into())]);
        assert_eq!(
            project.read("Assets/props/hero.gltf"),
            GLTF.replace("hero.bin", "../models/hero.bin")
                .replace("../tex/skin.png", "skin.png")
        );

        // Папка целиком: относительные URI внутри неё остаются верными.
        let project = gltf_project();
        fs::create_dir(project.0.join("Assets/props")).unwrap();
        move_batch(
            &project.0,
            &project.assets(),
            &[("models".into(), "props/models".into())],
        )
        .unwrap();
        assert_eq!(
            project.read("Assets/props/models/hero.gltf"),
            GLTF.replace("../tex/", "../../tex/")
        );
    }

    #[test]
    fn failed_gltf_write_restores_the_model_and_the_renamed_file() {
        let project = gltf_project();
        let assets = project.assets();
        let references = scan(
            &project.0,
            &assets,
            &PathRemap::new("tex/skin.png", "tex/body.png"),
        )
        .references;
        relocate_with_writer(
            &project.0,
            &assets,
            "tex/skin.png",
            "tex/body.png",
            &references,
            &mut |_, _| Err("injected".into()),
        )
        .unwrap_err();
        assert_eq!(project.read("Assets/models/hero.gltf"), GLTF);
        assert!(project.0.join("Assets/tex/skin.png").is_file());
    }

    #[test]
    fn unreadable_gltf_blocks_moves_and_retargeting_without_changes() {
        // Битый файл лежит отдельно, но может ссылаться на любую папку.
        let project = gltf_project();
        let assets = project.assets();
        project.write(
            "Assets/vendor/broken.gltf",
            "{\"images\":[{\"uri\":\"../tex/",
        );
        fs::create_dir(project.0.join("Assets/props")).unwrap();
        let moves = [("tex/skin.png".to_owned(), "props/skin.png".to_owned())];

        let error = move_batch(&project.0, &assets, &moves).unwrap_err();
        assert!(error.contains("vendor/broken.gltf"), "{error}");
        assert!(project.0.join("Assets/tex/skin.png").is_file());
        let error =
            retarget_references(&project.0, &assets, "tex/skin.png", "tex/new.png").unwrap_err();
        assert!(error.message.contains("vendor/broken.gltf"), "{error:?}");
        assert!(error.restored);
        assert_eq!(project.read("Assets/models/hero.gltf"), GLTF);

        fs::remove_file(project.0.join("Assets/vendor/broken.gltf")).unwrap();
        move_batch(&project.0, &assets, &moves).unwrap();
        assert_eq!(
            project.read("Assets/models/hero.gltf"),
            GLTF.replace("../tex/", "../props/")
        );
    }

    #[test]
    fn failed_retargeting_reports_whether_every_file_was_restored() {
        // Сбой второй записи; третья — откат первого файла.
        for (failed, restored) in [(&[1][..], true), (&[1, 2][..], false)] {
            let project = gltf_project();
            project.write("Assets/models/copy.gltf", GLTF);
            let mut calls = 0;
            let error = retarget_with_writer(
                &project.0,
                &project.assets(),
                "tex/skin.png",
                "tex/new.png",
                &mut |file, contents| {
                    calls += 1;
                    if failed.contains(&(calls - 1)) {
                        return Err("injected".into());
                    }
                    write_atomic(file, contents)
                },
            )
            .unwrap_err();
            assert_eq!(error.restored, restored, "{error:?}");
            assert_eq!(calls, 3);
            let unchanged = ["Assets/models/hero.gltf", "Assets/models/copy.gltf"]
                .iter()
                .all(|path| project.read(path) == GLTF);
            assert_eq!(unchanged, restored);
        }
    }

    struct TempProject(PathBuf);

    impl TempProject {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "rve-editor-refs-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("Assets")).unwrap();
            Self(root)
        }

        fn assets(&self) -> AssetsDir {
            AssetsDir::new(self.0.join("Assets"))
        }

        fn write(&self, path: &str, contents: &str) {
            let file = self.0.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, contents).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.0.join(path)).unwrap()
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SCENE: &str = "# сцена\n[[assets]]\npath = \"/prefabs/p.rveprefab\"\n\n\
                         [[instances]]\nid = \"p\"\nprefab = \"/prefabs/p.rveprefab\"\n";

    #[test]
    fn moving_a_folder_updates_references_inside_and_outside_it() {
        let project = TempProject::new();
        let assets = project.assets();
        project.write("Assets/main.rvescene", SCENE);
        project.write("Assets/prefabs/p.rveprefab", "[[objects]]\nid = \"root\"\n");
        project.write("Assets/prefabs/inner.rvescene", SCENE);
        fs::create_dir(project.0.join("Assets/dest")).unwrap();
        let remap = PathRemap::new("prefabs", "dest/prefabs");
        let references = scan(&project.0, &assets, &remap).references;
        move_with_references(&project.0, &assets, "prefabs", "dest/prefabs", &references).unwrap();
        assert_eq!(
            project.read("Assets/main.rvescene"),
            SCENE.replace("/prefabs/", "/dest/prefabs/")
        );
        assert_eq!(
            project.read("Assets/dest/prefabs/inner.rvescene"),
            SCENE.replace("/prefabs/", "/dest/prefabs/")
        );
        assert!(!project.0.join("Assets/prefabs").exists());
    }

    #[test]
    fn scan_finds_texture_paths_inside_terrain_manifests() {
        let project = TempProject::new();
        let assets = project.assets();
        project.write(
            "Assets/world.RVETERRAIN",
            "version = 2\ncell_size = 1.0\nheight_step = 0.015625\n\n[[layers]]\nid = 0\nname = \"Grass\"\nalbedo = \"/Textures/grass.png\"\n",
        );
        let scan = scan(
            &project.0,
            &assets,
            &PathRemap::new("Textures/grass.png", "Textures/ground.png"),
        );
        assert_eq!(
            scan.references,
            [Reference {
                source: ReferenceSource::Asset("world.RVETERRAIN".into()),
                count: 1,
            }]
        );
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
    }

    #[test]
    fn failed_terrain_reference_write_restores_manifest_and_chunk_folder() {
        let project = TempProject::new();
        let assets = project.assets();
        let scene = "[[assets]]\npath = \"/Terrain/Island.rveterrain\"\n\n[[objects]]\nid = \"camera\"\nname = \"Camera\"\n[objects.transform]\nposition = [0.0, 1.0, 6.0]\n[objects.camera]\n";
        let manifest = "version = 2\ncell_size = 1.0\nheight_step = 0.015625\n\n[[layers]]\nid = 0\nname = \"Grass\"\nalbedo = \"/Textures/grass.png\"\n";
        project.write("Assets/main.rvescene", scene);
        project.write("Assets/Terrain/Island.rveterrain", manifest);
        project.write("Assets/Terrain/Island.rveterraingen", "# settings\n");
        project.write("Assets/Terrain/Island.chunks/chunk.bin", "chunk");
        fs::create_dir(project.0.join("Assets/dest")).unwrap();
        let remap = PathRemap::new("Terrain/Island.rveterrain", "dest/Island.rveterrain");
        let references = scan(&project.0, &assets, &remap).references;

        let error = relocate_with_writer(
            &project.0,
            &assets,
            "Terrain/Island.rveterrain",
            "dest/Island.rveterrain",
            &references,
            &mut |_, _| Err("injected write failure".into()),
        )
        .unwrap_err();
        assert!(error.contains("injected write failure"), "{error}");
        assert_eq!(project.read("Assets/main.rvescene"), scene);
        assert_eq!(project.read("Assets/Terrain/Island.rveterrain"), manifest);
        assert_eq!(
            project.read("Assets/Terrain/Island.rveterraingen"),
            "# settings\n"
        );
        assert!(!project.0.join("Assets/dest/Island.rveterraingen").exists());
        assert_eq!(
            project.read("Assets/Terrain/Island.chunks/chunk.bin"),
            "chunk"
        );
        assert!(!project.0.join("Assets/dest/Island.rveterrain").exists());
        assert!(!project.0.join("Assets/dest/Island.chunks").exists());
    }

    #[test]
    fn failed_reference_write_rolls_a_move_back_to_its_original_parent() {
        let project = TempProject::new();
        let assets = project.assets();
        project.write("Assets/main.rvescene", SCENE);
        project.write("Assets/prefabs/p.rveprefab", "[[objects]]\nid = \"root\"\n");
        fs::create_dir(project.0.join("Assets/dest")).unwrap();
        let references = scan(
            &project.0,
            &assets,
            &PathRemap::new("prefabs", "dest/prefabs"),
        )
        .references;
        let error = relocate_with_writer(
            &project.0,
            &assets,
            "prefabs",
            "dest/prefabs",
            &references,
            &mut |_, _| Err("injected write failure".into()),
        )
        .unwrap_err();
        assert!(error.contains("injected write failure"));
        assert_eq!(project.read("Assets/main.rvescene"), SCENE);
        assert!(project.0.join("Assets/prefabs/p.rveprefab").is_file());
        assert!(!project.0.join("Assets/dest/prefabs").exists());
    }

    #[test]
    fn folder_rename_rewrites_scenes_prefabs_and_catalog_including_moved_documents() {
        let project = TempProject::new();
        let assets = project.assets();
        project.write("Assets/scenes/main.rvescene", SCENE);
        project.write("Assets/prefabs/p.rveprefab", "[[objects]]\nid = \"root\"\n");
        project.write(
            "Assets/prefabs/q.rveprefab",
            "[[assets]]\npath = \"/prefabs/p.rveprefab\"\n\n\
             [[instances]]\nid = \"inner\"\nprefab = \"/prefabs/p.rveprefab\"\n",
        );
        project.write("Assets/scenes/other.rvescene", "[[objects]]\nid = \"a\"\n");
        project.write(
            "prefabs.rveprefabs",
            "# каталог\n[[prefabs]]\npath = \"/prefabs/q.rveprefab\"\n",
        );
        project.write("Assets/broken.rvescene", "objects = [");

        let remap = PathRemap::new("prefabs", "heavy");
        let scan = scan(&project.0, &assets, &remap);
        let mut sources = scan
            .references
            .iter()
            .map(|reference| (reference.source.to_string(), reference.count))
            .collect::<Vec<_>>();
        sources.sort();
        assert_eq!(
            sources,
            [
                ("Assets/prefabs/q.rveprefab".to_owned(), 2),
                ("Assets/scenes/main.rvescene".to_owned(), 2),
                ("prefabs.rveprefabs".to_owned(), 1),
            ]
        );
        assert_eq!(scan.errors.len(), 1, "{:?}", scan.errors);
        assert!(scan.errors[0].contains("broken.rvescene"));

        let (target, written) = rename_with_references(
            &project.0,
            &assets,
            "prefabs",
            "heavy",
            &scan.references,
            true,
        )
        .unwrap();
        assert_eq!(target, "heavy");
        assert_eq!(written.len(), 3);
        assert_eq!(
            project.read("Assets/scenes/main.rvescene"),
            SCENE.replace("/prefabs/", "/heavy/")
        );
        assert!(
            project
                .read("Assets/heavy/q.rveprefab")
                .contains("prefab = \"/heavy/p.rveprefab\"")
        );
        assert_eq!(
            project.read("prefabs.rveprefabs"),
            "# каталог\n[[prefabs]]\npath = \"/heavy/q.rveprefab\"\n"
        );
    }

    #[test]
    fn rewrite_that_breaks_validation_cancels_the_rename_before_any_change() {
        let project = TempProject::new();
        let assets = project.assets();
        let scene = "[[assets]]\npath = \"/models/a.fbx\"\n\n[[objects]]\nid = \"a\"\n\
                     [objects.mesh_renderer]\nmodel = \"/models/a.fbx\"\n";
        let other = "[[assets]]\npath = \"/models/a.fbx\"\n\n[[objects]]\nid = \"b\"\n";
        project.write("Assets/s.rvescene", scene);
        project.write("Assets/t.rvescene", other);
        project.write("Assets/models/a.fbx", "model");
        // Модель, переименованная в PNG, больше не модель: сцена с такой ссылкой невалидна.
        let remap = PathRemap::new("models/a.fbx", "models/a.png");
        let scan = scan(&project.0, &assets, &remap);
        assert_eq!(scan.references.len(), 2);

        let error = rename_with_references(
            &project.0,
            &assets,
            "models/a.fbx",
            "a.png",
            &scan.references,
            true,
        )
        .unwrap_err();
        assert!(error.contains("s.rvescene"), "{error}");
        assert_eq!(project.read("Assets/s.rvescene"), scene);
        assert_eq!(project.read("Assets/t.rvescene"), other);
        assert_eq!(project.read("Assets/models/a.fbx"), "model");
        assert!(!project.0.join("Assets/models/a.png").exists());
    }

    /// Проект со ссылками из трёх файлов на папку `prefabs`.
    fn three_referencing_files(project: &TempProject) -> Vec<(&'static str, String)> {
        let files = vec![
            ("Assets/scenes/a.rvescene", SCENE.to_owned()),
            ("Assets/scenes/b.rvescene", SCENE.replace("# сцена", "# b")),
            ("Assets/scenes/c.rvescene", SCENE.replace("# сцена", "# c")),
        ];
        project.write("Assets/prefabs/p.rveprefab", "[[objects]]\nid = \"root\"\n");
        for (path, text) in &files {
            project.write(path, text);
        }
        files
    }

    fn assert_project_unchanged(project: &TempProject, files: &[(&str, String)]) {
        for (path, text) in files {
            assert_eq!(&project.read(path), text, "{path}");
        }
        assert!(project.0.join("Assets/prefabs/p.rveprefab").is_file());
        assert!(!project.0.join("Assets/heavy").exists());
    }

    #[test]
    fn write_failure_in_the_middle_restores_written_files_and_the_original_name() {
        let project = TempProject::new();
        let assets = project.assets();
        let files = three_referencing_files(&project);
        let remap = PathRemap::new("prefabs", "heavy");
        let references = scan(&project.0, &assets, &remap).references;
        assert_eq!(references.len(), 3);

        let mut calls = 0;
        let error = rename_with_writer(
            &project.0,
            &assets,
            "prefabs",
            "heavy",
            &references,
            &mut |file, contents| {
                calls += 1;
                if calls == 2 {
                    return Err("диск переполнен".to_owned());
                }
                write_atomic(file, contents)
            },
        )
        .unwrap_err();
        assert!(error.contains("диск переполнен"), "{error}");
        assert!(error.contains("отменено"), "{error}");
        // Первая запись, сбой на второй и восстановление первой.
        assert_eq!(calls, 3);
        assert_project_unchanged(&project, &files);
    }

    #[test]
    fn failed_rollback_reports_every_file_left_changed() {
        let project = TempProject::new();
        let assets = project.assets();
        three_referencing_files(&project);
        let remap = PathRemap::new("prefabs", "heavy");
        let references = scan(&project.0, &assets, &remap).references;

        let mut calls = 0;
        let error = rename_with_writer(
            &project.0,
            &assets,
            "prefabs",
            "heavy",
            &references,
            &mut |file, contents| {
                calls += 1;
                match calls {
                    1 => write_atomic(file, contents),
                    _ => Err("нет доступа".to_owned()),
                }
            },
        )
        .unwrap_err();
        assert!(error.contains("не восстановлен"), "{error}");
        // Имя возвращается и тогда, когда файл восстановить не удалось.
        assert!(project.0.join("Assets/prefabs/p.rveprefab").is_file());
        assert!(!project.0.join("Assets/heavy").exists());
    }

    #[test]
    fn rename_without_reference_updates_and_case_only_rename_rewrite_and_roll_back() {
        let project = TempProject::new();
        let assets = project.assets();
        let files = three_referencing_files(&project);
        let remap = PathRemap::new("prefabs", "Prefabs");
        let references = scan(&project.0, &assets, &remap).references;

        let mut calls = 0;
        rename_with_writer(
            &project.0,
            &assets,
            "prefabs",
            "Prefabs",
            &references,
            &mut |_, _| {
                calls += 1;
                Err("сбой".to_owned())
            },
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        for (path, text) in &files {
            assert_eq!(&project.read(path), text, "{path}");
        }
        let names = fs::read_dir(project.0.join("Assets"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert!(names.contains(&"prefabs".to_owned()), "{names:?}");

        let (target, written) =
            rename_with_references(&project.0, &assets, "prefabs", "Prefabs", &references, true)
                .unwrap();
        assert_eq!(target, "Prefabs");
        assert_eq!(written.len(), 3);
        assert!(
            project
                .read("Assets/scenes/a.rvescene")
                .contains("/Prefabs/p.rveprefab")
        );

        let (target, written) =
            rename_with_references(&project.0, &assets, "Prefabs", "heavy", &references, false)
                .unwrap();
        assert_eq!(target, "heavy");
        assert!(written.is_empty());
        assert!(
            project
                .read("Assets/scenes/a.rvescene")
                .contains("/Prefabs/p.rveprefab")
        );
    }
}
