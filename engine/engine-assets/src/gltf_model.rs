//! Разбор glTF 2.0 (`.gltf` и `.glb`) в [`PreparedModel`].
//!
//! Крейт `gltf` проверяет структуру JSON и индексы, но не границы буферов, иерархию узлов и цели
//! каналов анимации, поэтому данные читаются из `gltf::json` с собственными проверками. Любая
//! ошибка содержимого — [`AssetError::Decode`] с путём модели.

use crate::animation::KEY_LIMIT;
use crate::prebuilt::{AlphaRecipe, MaterialRecipe, PreparedMesh, PreparedModel, TextureReference};
use crate::{
    AssetError, MeshPartBuilder, MikkGeometry, ModelAlphaMode, ModelAnimation, ModelInheritMode,
    ModelJoint, ModelKey, ModelMaterial, ModelMesh, ModelNode, ModelSkeleton, ModelTrack,
    ModelTransform, ModelVertex, TextureData, check_cancel, is_missing_texture_candidate,
    normalize, normalize_texture_reference, skin, tangent_from_layers,
};
use base64::Engine as _;
use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use gltf::json;
use json::accessor::{ComponentType, Type};
use json::animation::{Interpolation, Property};
use json::extensions::texture::TextureTransform;
use json::material::AlphaMode;
use json::mesh::{Mode, Primitive, Semantic};
use json::texture::WrappingMode;
use json::validation::Checked;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

const GLB_MAGIC: &[u8; 4] = b"glTF";
const GLB_JSON: u32 = 0x4E4F_534A;
const GLB_BIN: u32 = 0x004E_4942;
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Обязательные расширения, которые загрузчик действительно применяет.
const SUPPORTED_EXTENSIONS: &[&str] = &["KHR_texture_transform", "KHR_materials_emissive_strength"];

/// Предел элементов разреженного accessor без буфера: его `count` ничем не подкреплён в файле.
const VIRTUAL_ELEMENT_LIMIT: usize = 16 * 1024 * 1024;

/// Частота ключей, в которые запекается CUBICSPLINE.
const SPLINE_RATE: f64 = 60.0;

/// Масштаб оси, ниже которого матрица считается вырожденной: вершины после неё не восстановить.
const MIN_SCALE: f32 = 1e-6;

/// Допуск выхода UV за [0, 1] у текстур без повтора.
const CLAMP_TOLERANCE: f32 = 1e-3;

/// Читает внешний файл glTF по виртуальному пути.
type ReadFile<'a> = dyn FnMut(&str) -> Result<Vec<u8>, AssetError> + 'a;

/// Внешний файл, байты которого попадают в готовую модель.
pub(crate) struct EmbeddedFile {
    pub(crate) path: String,
    /// Без буфера модель не собрать; изображение может не использоваться.
    pub(crate) required: bool,
}

/// Готовит модель целиком: части, скелет, анимации и клипы файла.
pub(crate) fn prepare(
    bytes: &[u8],
    virtual_path: &str,
    path: &Path,
    cancel: &AtomicBool,
    read: &mut ReadFile<'_>,
) -> Result<PreparedModel, AssetError> {
    let decode = |message| decode_error(path, message);
    let file = GltfFile::open(bytes, virtual_path, path, read)?;
    check_cancel(cancel, path)?;
    let nodes = NodeTable::new(&file.root).map_err(decode)?;
    let animations = bake_animations(&file, &nodes).map_err(decode)?;

    let mut parts = Parts {
        file: &file,
        nodes: &nodes,
        path,
        cancel,
        skeleton: nodes
            .needs_skeleton(&file.root, &animations)
            .then(SkeletonBuilder::default),
        textures: Textures::default(),
        meshes: Vec::new(),
    };
    for (node, active) in nodes.active.iter().enumerate() {
        check_cancel(cancel, path)?;
        if *active {
            parts.add_node(node, read)?;
        }
    }
    let Parts {
        skeleton,
        textures,
        meshes,
        ..
    } = parts;

    // Без частей файл остаётся набором клипов: скелета модели у него нет.
    let skeleton = skeleton.filter(|_| !meshes.is_empty());
    let model_animations = skeleton.as_ref().map_or_else(Vec::new, |skeleton| {
        animations
            .iter()
            .filter_map(|animation| {
                let mut animation = animation.clone();
                animation
                    .tracks
                    .retain(|track| skeleton.names.contains(&track.node));
                (!animation.tracks.is_empty()).then_some(animation)
            })
            .collect()
    });
    Ok(PreparedModel {
        lods: Vec::new(),
        texture_references: textures.references,
        meshes: (!meshes.is_empty()).then_some(meshes),
        skeleton: skeleton.map(|builder| builder.skeleton),
        model_animations,
        has_animation_stacks: !file.root.animations.is_empty(),
        clips: name_clips(animations, file.root.animations.len(), path),
    })
}

/// Клипы файла без разбора геометрии и материалов.
pub(crate) fn clips(
    bytes: &[u8],
    virtual_path: &str,
    path: &Path,
    read: &mut ReadFile<'_>,
) -> Result<Vec<ModelAnimation>, AssetError> {
    let decode = |message| decode_error(path, message);
    let file = GltfFile::open(bytes, virtual_path, path, read)?;
    let nodes = NodeTable::new(&file.root).map_err(decode)?;
    let animations = bake_animations(&file, &nodes).map_err(decode)?;
    Ok(name_clips(animations, file.root.animations.len(), path))
}

/// Виртуальные пути всех внешних буферов и изображений в порядке файла, без повторов.
pub(crate) fn external_files(
    bytes: &[u8],
    virtual_path: &str,
    path: &Path,
) -> Result<Vec<String>, AssetError> {
    let mut files = Vec::new();
    for (file, _) in uris(bytes, virtual_path, path)? {
        if !files.contains(&file) {
            files.push(file);
        }
    }
    Ok(files)
}

/// Внешние файлы, которые преобразование встраивает в готовую модель: буферы и JPEG.
pub(crate) fn embedded_files(
    bytes: &[u8],
    virtual_path: &str,
    path: &Path,
) -> Result<Vec<EmbeddedFile>, AssetError> {
    let mut files: Vec<EmbeddedFile> = Vec::new();
    for (file, is_buffer) in uris(bytes, virtual_path, path)? {
        if !is_buffer && !is_jpeg_path(&file) {
            continue;
        }
        match files.iter_mut().find(|known| known.path == file) {
            Some(known) => known.required |= is_buffer,
            None => files.push(EmbeddedFile {
                path: file,
                required: is_buffer,
            }),
        }
    }
    Ok(files)
}

/// Внешние URI файла: виртуальный путь и признак буфера.
fn uris(bytes: &[u8], virtual_path: &str, path: &Path) -> Result<Vec<(String, bool)>, AssetError> {
    let decode = |message| decode_error(path, message);
    let (json, _) = split_container(bytes).map_err(decode)?;
    let root = parse_root(json).map_err(decode)?;
    let model = virtual_path.trim_start_matches('/');
    let buffers = root.buffers.iter().map(|buffer| (&buffer.uri, true));
    let images = root.images.iter().map(|image| (&image.uri, false));
    let mut files = Vec::new();
    for (uri, is_buffer) in buffers.chain(images) {
        if let Some(uri) = uri
            && let Some(file) = resolve_uri(model, uri).map_err(decode)?
        {
            files.push((file, is_buffer));
        }
    }
    Ok(files)
}

fn decode_error(path: &Path, message: String) -> AssetError {
    AssetError::Decode {
        path: path.to_owned(),
        message,
    }
}

// Контейнер и URI.

/// Делит файл на JSON и двоичный чанк GLB; у текстового `.gltf` чанка нет.
fn split_container(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), String> {
    if !bytes.starts_with(GLB_MAGIC) {
        return Ok((bytes, None));
    }
    let mut chunks = glb_chunks(bytes)?.into_iter();
    let json = match chunks.next() {
        Some((GLB_JSON, json)) => json,
        _ => return Err("первый чанк GLB должен содержать JSON".to_owned()),
    };
    let binary = chunks
        .next()
        .filter(|&(kind, _)| kind == GLB_BIN)
        .map(|(_, data)| data);
    Ok((json, binary))
}

/// Чанки GLB версии 2: тип и данные.
fn glb_chunks(bytes: &[u8]) -> Result<Vec<(u32, &[u8])>, String> {
    let word = |offset: usize| -> Result<u32, String> {
        bytes
            .get(offset..offset + 4)
            .map(|word| u32::from_le_bytes(word.try_into().expect("fixed slice")))
            .ok_or_else(|| "файл GLB обрезан".to_owned())
    };
    let version = word(4)?;
    if version != 2 {
        return Err(format!(
            "GLB версии {version} не поддерживается, ожидается 2"
        ));
    }
    let length = word(8)? as usize;
    if length < 12 || length > bytes.len() {
        return Err("длина в заголовке GLB не совпадает с размером файла".to_owned());
    }
    let mut chunks = Vec::new();
    let mut offset = 12;
    while offset < length {
        let size = word(offset)? as usize;
        let kind = word(offset + 4)?;
        let start = offset + 8;
        let data = bytes[..length]
            .get(start..start.saturating_add(size))
            .ok_or_else(|| "чанк GLB выходит за пределы файла".to_owned())?;
        chunks.push((kind, data));
        offset = start + size;
    }
    Ok(chunks)
}

fn parse_root(json: &[u8]) -> Result<json::Root, String> {
    let root = json::Root::from_slice(json).map_err(|error| format!("ошибка glTF: {error}"))?;
    if root.asset.version.split('.').next() != Some("2") {
        return Err(format!(
            "glTF версии {} не поддерживается, ожидается 2.x",
            root.asset.version
        ));
    }
    if let Some(extension) = root
        .extensions_required
        .iter()
        .find(|extension| !SUPPORTED_EXTENSIONS.contains(&extension.as_str()))
    {
        return Err(format!(
            "файл требует неподдерживаемое расширение glTF {extension}"
        ));
    }
    let document = gltf::Document::from_json(root).map_err(|error| match error {
        gltf::Error::Validation(errors) => {
            let errors: Vec<_> = errors
                .iter()
                .map(|(path, error)| format!("{path}: {error}"))
                .collect();
            format!("ошибка glTF: {}", errors.join("; "))
        }
        error => format!("ошибка glTF: {error}"),
    })?;
    Ok(document.into_json())
}

/// Виртуальный путь файла по URI модели `model` (без ведущего `/`); `None` — `data:` URI.
fn resolve_uri(model: &str, uri: &str) -> Result<Option<String>, String> {
    if uri
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        return Ok(None);
    }
    let invalid = |reason: &str| format!("URI {uri:?}: {reason}");
    let decoded = percent_decode(uri).ok_or_else(|| invalid("некорректное percent-кодирование"))?;
    if decoded.is_empty() {
        return Err(invalid("пустой путь"));
    }
    if decoded.starts_with('/') || decoded.contains([':', '\\']) {
        return Err(invalid(
            "нужен путь относительно модели с разделителем /, без схемы и диска",
        ));
    }
    normalize_texture_reference(model, &decoded, false)
        .map(|path| Some(format!("/{path}")))
        .ok_or_else(|| invalid("путь выходит за пределы каталога ресурсов или некорректен"))
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        if *first == b'%' {
            let digits = tail.get(..2)?;
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            bytes.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(*first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

fn percent_encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Относительный URI от модели к файлу; оба пути — без ведущего `/`.
fn relative_uri(model: &str, file: &str) -> String {
    let mut from: Vec<&str> = model.split('/').collect();
    from.pop();
    let to: Vec<&str> = file.split('/').collect();
    let common = from
        .iter()
        .zip(&to[..to.len() - 1])
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    percent_encode(&parts.join("/"))
}

fn data_uri(uri: &str) -> Result<Vec<u8>, String> {
    let (header, data) = uri
        .split_once(',')
        .ok_or_else(|| "data URI не содержит данных".to_owned())?;
    if !header.to_ascii_lowercase().ends_with(";base64") {
        return Err("data URI должен быть в кодировке base64".to_owned());
    }
    // Экспортёры опускают выравнивающие `=`.
    base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    )
    .decode(data)
    .map_err(|error| format!("некорректный base64 в data URI: {error}"))
}

/// Сырой доступ к URI: значения остаются срезами исходного JSON.
#[derive(Deserialize)]
struct RawGltf<'a> {
    #[serde(borrow, default)]
    buffers: Vec<RawUri<'a>>,
    #[serde(borrow, default)]
    images: Vec<RawImage<'a>>,
}

#[derive(Deserialize)]
struct RawUri<'a> {
    #[serde(borrow, default)]
    uri: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct RawImage<'a> {
    #[serde(borrow, default)]
    uri: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "mimeType")]
    mime_type: Option<&'a RawValue>,
}

/// URI буфера или изображения: литерал в исходном JSON и его значение.
struct UriLiteral<'a> {
    literal: &'a str,
    uri: String,
    /// Литерал `mimeType` изображения, если он задан.
    mime_type: Option<&'a str>,
}

fn json_text(bytes: &[u8]) -> Result<&str, String> {
    let (json, _) = split_container(bytes)?;
    std::str::from_utf8(json).map_err(|_| "JSON glTF не является UTF-8".to_owned())
}

fn raw_uris(text: &str) -> Result<Vec<UriLiteral<'_>>, String> {
    let invalid = |error: serde_json::Error| format!("ошибка glTF: {error}");
    let raw: RawGltf<'_> = serde_json::from_str(text).map_err(invalid)?;
    let buffers = raw.buffers.iter().map(|buffer| (buffer.uri, None));
    let images = raw.images.iter().map(|image| (image.uri, image.mime_type));
    buffers
        .chain(images)
        .filter_map(|(uri, mime_type)| Some((uri?.get(), mime_type.map(RawValue::get))))
        .map(|(literal, mime_type)| {
            Ok(UriLiteral {
                literal,
                uri: serde_json::from_str(literal).map_err(invalid)?,
                mime_type,
            })
        })
        .collect()
}

/// Виртуальные пути внешних файлов glTF — по одному на каждую ссылку, с повторами.
///
/// `path` — виртуальный путь модели. Data URI и URI, которые загрузчик не принимает, пропускаются.
pub fn gltf_references(bytes: &[u8], path: &str) -> Result<Vec<String>, String> {
    let model = path.trim_start_matches('/');
    Ok(raw_uris(json_text(bytes)?)?
        .iter()
        .filter_map(|reference| resolve_uri(model, &reference.uri).ok().flatten())
        .collect())
}

/// Переписывает относительные URI буферов и изображений glTF после перемещения файлов.
///
/// `old_path` и `new_path` — виртуальные пути модели до и после перемещения, `remap` возвращает
/// новый виртуальный путь перемещённого файла или `None`, если файл остался на месте. Меняются
/// только строки URI, остальной JSON и чанки GLB сохраняются побайтно. Возвращает новые байты и
/// число изменённых ссылок; `None` — менять нечего.
///
/// `image_type` — MIME-тип, если `remap` заменяет изображения файлами другого формата: им
/// обновляется явно заданный `mimeType` заменённых изображений, отсутствующий не добавляется.
///
/// URI, которые загрузчик не принимает (другая схема, выход из каталога ресурсов), не меняются.
pub fn rewrite_gltf_references(
    bytes: &[u8],
    old_path: &str,
    new_path: &str,
    image_type: Option<&str>,
    remap: impl Fn(&str) -> Option<String>,
) -> Result<Option<(Vec<u8>, usize)>, String> {
    let text = json_text(bytes)?;
    let old_model = old_path.trim_start_matches('/');
    let new_model = new_path.trim_start_matches('/');
    // Литерал — подсрез `text`, поэтому разность адресов равна его смещению.
    let range = |literal: &str| {
        let start = literal.as_ptr() as usize - text.as_ptr() as usize;
        start..start + literal.len()
    };
    let mut count = 0;
    let mut edits = Vec::new();
    for reference in raw_uris(text)? {
        let Ok(Some(old_file)) = resolve_uri(old_model, &reference.uri) else {
            continue;
        };
        let moved = remap(&old_file).map(|path| format!("/{}", path.trim_start_matches('/')));
        if let (Some(_), Some(image_type), Some(literal)) =
            (&moved, image_type, reference.mime_type)
        {
            edits.push((
                range(literal),
                serde_json::Value::from(image_type).to_string(),
            ));
        }
        let new_file = moved.unwrap_or(old_file);
        if resolve_uri(new_model, &reference.uri).is_ok_and(|file| file.as_ref() == Some(&new_file))
        {
            continue;
        }
        count += 1;
        let uri = relative_uri(new_model, new_file.trim_start_matches('/'));
        edits.push((range(reference.literal), format!("\"{uri}\"")));
    }
    if edits.is_empty() {
        return Ok(None);
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut rewritten = String::with_capacity(text.len());
    let mut end = 0;
    for (range, uri) in edits {
        rewritten.push_str(&text[end..range.start]);
        rewritten.push_str(&uri);
        end = range.end;
    }
    rewritten.push_str(&text[end..]);
    if !bytes.starts_with(GLB_MAGIC) {
        return Ok(Some((rewritten.into_bytes(), count)));
    }
    rebuild_glb(bytes, rewritten).map(|bytes| Some((bytes, count)))
}

/// Собирает GLB с новым JSON; остальные чанки переносятся без изменений.
fn rebuild_glb(bytes: &[u8], mut json: String) -> Result<Vec<u8>, String> {
    let too_big = |_| "GLB больше 4 ГиБ".to_owned();
    while !json.len().is_multiple_of(4) {
        json.push(' ');
    }
    let mut output = bytes[..12].to_vec();
    for (index, (kind, data)) in glb_chunks(bytes)?.into_iter().enumerate() {
        let data = if index == 0 { json.as_bytes() } else { data };
        let size = u32::try_from(data.len()).map_err(too_big)?;
        output.extend_from_slice(&size.to_le_bytes());
        output.extend_from_slice(&kind.to_le_bytes());
        output.extend_from_slice(data);
    }
    let length = u32::try_from(output.len()).map_err(too_big)?;
    output[8..12].copy_from_slice(&length.to_le_bytes());
    Ok(output)
}

// Буферы и accessors.

struct GltfFile<'a> {
    root: json::Root,
    buffers: Vec<Cow<'a, [u8]>>,
    /// Путь модели без ведущего `/`.
    model: &'a str,
}

impl<'a> GltfFile<'a> {
    fn open(
        bytes: &'a [u8],
        virtual_path: &'a str,
        path: &Path,
        read: &mut ReadFile<'_>,
    ) -> Result<Self, AssetError> {
        let decode = |message| decode_error(path, message);
        let (json, binary) = split_container(bytes).map_err(decode)?;
        let root = parse_root(json).map_err(decode)?;
        let model = virtual_path.trim_start_matches('/');
        let mut buffers = Vec::with_capacity(root.buffers.len());
        for (index, buffer) in root.buffers.iter().enumerate() {
            let data = match &buffer.uri {
                Some(uri) => Cow::Owned(match resolve_uri(model, uri).map_err(decode)? {
                    Some(file) => read(&file)?,
                    None => data_uri(uri).map_err(decode)?,
                }),
                // Чанк BIN относится только к первому буферу.
                None => Cow::Borrowed(binary.filter(|_| index == 0).ok_or_else(|| {
                    decode(format!("буфер {index} не содержит ни URI, ни чанка GLB"))
                })?),
            };
            if (data.len() as u64) < buffer.byte_length.0 {
                return Err(decode(format!(
                    "буфер {index} короче заявленного: {} из {} байт",
                    data.len(),
                    buffer.byte_length.0
                )));
            }
            buffers.push(data);
        }
        Ok(Self {
            root,
            buffers,
            model,
        })
    }

    /// Байты bufferView и шаг между элементами.
    fn view(&self, index: usize) -> Result<(&[u8], Option<usize>), String> {
        let view = &self.root.buffer_views[index];
        let start = view.byte_offset.unwrap_or_default().0 as usize;
        let data = start
            .checked_add(view.byte_length.0 as usize)
            .and_then(|end| self.buffers[view.buffer.value()].get(start..end))
            .ok_or_else(|| format!("bufferView {index} выходит за пределы буфера"))?;
        Ok((data, view.byte_stride.map(|stride| stride.0)))
    }

    /// `count` элементов bufferView с проверкой границ и шаг между ними.
    fn elements(
        &self,
        view: usize,
        offset: u64,
        count: usize,
        size: usize,
    ) -> Result<(&[u8], usize), String> {
        let (data, stride) = self.view(view)?;
        let stride = stride.unwrap_or(size);
        if stride < size {
            return Err(format!("byteStride bufferView {view} меньше элемента"));
        }
        let length = match count.checked_sub(1) {
            Some(last) => last
                .checked_mul(stride)
                .and_then(|length| length.checked_add(size)),
            None => Some(0),
        };
        let offset = offset as usize;
        length
            .and_then(|length| offset.checked_add(length))
            .and_then(|end| data.get(offset..end))
            .map(|data| (data, stride))
            .ok_or_else(|| format!("accessor выходит за пределы bufferView {view}"))
    }

    /// Читает accessor ожидаемой формы; `component` выбирает декодер по типу компонента и
    /// признаку `normalized`, `None` — тип для этих данных запрещён.
    fn read<T: Copy + Default, const N: usize>(
        &self,
        index: usize,
        what: &str,
        shape: Type,
        component: fn(ComponentType, bool) -> Option<Decoder<T>>,
    ) -> Result<Vec<[T; N]>, String> {
        debug_assert_eq!(shape.multiplicity(), N);
        let context = |message: String| format!("{what}: {message}");
        let accessor = &self.root.accessors[index];
        let kind = valid(&accessor.component_type)?.0;
        let decoder = component(kind, accessor.normalized)
            .filter(|_| matches!(accessor.type_, Checked::Valid(actual) if actual == shape))
            .ok_or_else(|| format!("{what}: accessor {index} имеет недопустимый тип данных"))?;
        let count = accessor.count.0 as usize;
        let size = kind.size();
        let element = |bytes: &[u8]| -> [T; N] {
            std::array::from_fn(|axis| decoder(&bytes[axis * size..(axis + 1) * size]))
        };

        let mut values: Vec<[T; N]> = match accessor.buffer_view {
            Some(view) => {
                let offset = accessor.byte_offset.unwrap_or_default().0;
                let (data, stride) = self
                    .elements(view.value(), offset, count, N * size)
                    .map_err(context)?;
                (0..count).map(|i| element(&data[i * stride..])).collect()
            }
            // Accessor без данных бывает у сжатых расширениями мешей: нули дали бы пустую форму.
            None if accessor.sparse.is_none() => {
                return Err(format!("{what}: accessor {index} не содержит данных"));
            }
            None if count > VIRTUAL_ELEMENT_LIMIT => {
                return Err(format!("{what}: accessor {index} слишком велик"));
            }
            None => vec![[T::default(); N]; count],
        };
        if let Some(sparse) = &accessor.sparse {
            let replaced = sparse.count.0 as usize;
            let index_kind = valid(&sparse.indices.component_type)?.0;
            let index_size = index_kind.size();
            let read_index = unsigned(index_kind, false)
                .ok_or_else(|| format!("{what}: accessor {index} имеет недопустимые индексы"))?;
            let (indices, index_stride) = self
                .elements(
                    sparse.indices.buffer_view.value(),
                    sparse.indices.byte_offset.0,
                    replaced,
                    index_size,
                )
                .map_err(context)?;
            let (data, stride) = self
                .elements(
                    sparse.values.buffer_view.value(),
                    sparse.values.byte_offset.0,
                    replaced,
                    N * size,
                )
                .map_err(context)?;
            for i in 0..replaced {
                let start = i * index_stride;
                let target = read_index(&indices[start..start + index_size]) as usize;
                *values.get_mut(target).ok_or_else(|| {
                    format!("{what}: индекс разреженного accessor {index} вне диапазона")
                })? = element(&data[i * stride..]);
            }
        }
        Ok(values)
    }

    /// Конечные float-значения.
    fn floats<const N: usize>(
        &self,
        index: usize,
        what: &str,
        shape: Type,
    ) -> Result<Vec<[f32; N]>, String> {
        let values = self.read(index, what, shape, float)?;
        if values.iter().flatten().all(|value: &f32| value.is_finite()) {
            Ok(values)
        } else {
            Err(format!("{what}: значения должны быть конечными"))
        }
    }
}

fn valid<T>(value: &Checked<T>) -> Result<&T, String> {
    match value {
        Checked::Valid(value) => Ok(value),
        Checked::Invalid => Err("недопустимое значение перечисления glTF".to_owned()),
    }
}

/// Читает один компонент accessor из его байтов.
type Decoder<T> = fn(&[u8]) -> T;

/// Декодер float-компонента; целые типы допустимы только нормализованными.
fn float(kind: ComponentType, normalized: bool) -> Option<Decoder<f32>> {
    Some(match (kind, normalized) {
        (ComponentType::F32, _) => {
            |bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        }
        (ComponentType::U8, true) => |bytes| f32::from(bytes[0]) / 255.0,
        (ComponentType::I8, true) => |bytes| (f32::from(bytes[0] as i8) / 127.0).max(-1.0),
        (ComponentType::U16, true) => {
            |bytes| f32::from(u16::from_le_bytes([bytes[0], bytes[1]])) / 65_535.0
        }
        (ComponentType::I16, true) => {
            |bytes| (f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_767.0).max(-1.0)
        }
        _ => return None,
    })
}

fn unsigned(kind: ComponentType, normalized: bool) -> Option<Decoder<u32>> {
    if normalized {
        return None;
    }
    Some(match kind {
        ComponentType::U8 => |bytes| u32::from(bytes[0]),
        ComponentType::U16 => |bytes| u32::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        ComponentType::U32 => |bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        _ => return None,
    })
}

// Узлы и скелет.

/// Имена без пустых и повторов: первое вхождение сохраняет имя, повтор получает суффикс `_N`,
/// безымянный элемент — `{prefix}_{индекс}`. Имена, записанные в файле, важнее созданных.
fn unique_names<'a>(names: impl Iterator<Item = Option<&'a str>>, prefix: &str) -> Vec<String> {
    let names: Vec<Option<&str>> = names
        .map(|name| name.filter(|name| !name.is_empty()))
        .collect();
    let explicit: HashSet<&str> = names.iter().copied().flatten().collect();
    let mut used = HashSet::new();
    let mut suffixes: HashMap<String, usize> = HashMap::new();
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let base = name.map_or_else(|| format!("{prefix}_{index}"), str::to_owned);
            let taken = name.is_none() && explicit.contains(base.as_str());
            if !taken && used.insert(base.clone()) {
                return base;
            }
            let suffix = suffixes.entry(base.clone()).or_default();
            loop {
                *suffix += 1;
                let candidate = format!("{base}_{suffix}");
                if !explicit.contains(candidate.as_str()) && used.insert(candidate.clone()) {
                    return candidate;
                }
            }
        })
        .collect()
}

/// Иерархия узлов файла: родители, мировые матрицы и узлы активной сцены.
struct NodeTable {
    names: Vec<String>,
    parents: Vec<Option<usize>>,
    world: Vec<Mat4>,
    active: Vec<bool>,
}

impl NodeTable {
    fn new(root: &json::Root) -> Result<Self, String> {
        let count = root.nodes.len();
        let mut parents = vec![None; count];
        for parent in 0..count {
            for child in children(root, parent) {
                if parents[child].replace(parent).is_some() {
                    return Err(format!("узел {child} имеет несколько родителей"));
                }
            }
        }
        // Обход от корней: родитель у каждого узла один, поэтому узлы цикла недостижимы.
        let roots: Vec<usize> = (0..count).filter(|&node| parents[node].is_none()).collect();
        let mut world = vec![Mat4::IDENTITY; count];
        let mut visited = 0;
        let mut stack = roots.clone();
        while let Some(node) = stack.pop() {
            visited += 1;
            let parent = parents[node].map_or(Mat4::IDENTITY, |parent| world[parent]);
            world[node] = parent * local_matrix(&root.nodes[node], node)?;
            if !world[node].is_finite() {
                return Err(format!("узел {node} имеет некорректную трансформацию"));
            }
            stack.extend(children(root, node));
        }
        if visited != count {
            return Err("иерархия узлов содержит цикл".to_owned());
        }
        // Активна сцена по умолчанию, иначе первая; файл без сцен загружается целиком.
        let scene = root.scene.map_or(0, |scene| scene.value());
        let mut stack = match root.scenes.get(scene) {
            Some(scene) => scene.nodes.iter().map(|node| node.value()).collect(),
            None => roots,
        };
        let mut active = vec![false; count];
        while let Some(node) = stack.pop() {
            if !std::mem::replace(&mut active[node], true) {
                stack.extend(children(root, node));
            }
        }
        Ok(Self {
            names: unique_names(root.nodes.iter().map(|node| node.name.as_deref()), "node"),
            parents,
            world,
            active,
        })
    }

    /// Обратимая матрица, в которой запекаются вершины узла с жёсткой привязкой.
    ///
    /// Обычно это мировая матрица позы покоя. Если узел или его предок в покое сплющен (масштаб 0
    /// до первого ключа анимации), вырожденные оси берутся с масштабом 1: анимация сможет
    /// вернуть геометрию, а саму позу покоя даёт палитра.
    fn bind_world(&self, root: &json::Root, node: usize) -> Result<Mat4, String> {
        if usable_rigid_bind(self.world[node]) {
            return Ok(self.world[node]);
        }
        let mut bind = Mat4::IDENTITY;
        let mut next = Some(node);
        while let Some(node) = next {
            let mut local = local_transform(&root.nodes[node], node)?;
            for scale in &mut local.scale {
                if scale.abs() < MIN_SCALE {
                    *scale = 1.0;
                }
            }
            bind = transform_matrix(local) * bind;
            next = self.parents[node];
        }
        Ok(if usable_rigid_bind(bind) {
            bind
        } else {
            Mat4::IDENTITY
        })
    }

    /// Скелет нужен при skin или дорожках анимации: тогда кости получают все части.
    fn needs_skeleton(&self, root: &json::Root, animations: &[ModelAnimation]) -> bool {
        !animations.is_empty()
            || root
                .nodes
                .iter()
                .zip(&self.active)
                .any(|(node, active)| *active && node.mesh.is_some() && node.skin.is_some())
    }
}

fn children(root: &json::Root, node: usize) -> impl Iterator<Item = usize> + '_ {
    root.nodes[node]
        .children
        .iter()
        .flatten()
        .map(|child| child.value())
}

fn local_matrix(node: &json::Node, index: usize) -> Result<Mat4, String> {
    match node.matrix {
        Some(matrix) => Ok(Mat4::from_cols_array(&matrix)),
        None => local_transform(node, index).map(transform_matrix),
    }
}

/// Локальная поза узла; матрица раскладывается на перенос, поворот и масштаб.
fn local_transform(node: &json::Node, index: usize) -> Result<ModelTransform, String> {
    if let Some(matrix) = node.matrix {
        let largest = matrix
            .iter()
            .fold(1.0, |max: f32, value| max.max(value.abs()));
        let matrix = Mat4::from_cols_array(&matrix);
        let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
        let transform = ModelTransform {
            translation: translation.to_array(),
            rotation: rotation.to_array(),
            scale: scale.to_array(),
        };
        if !matrix.abs_diff_eq(transform_matrix(transform), 1e-4 * largest) {
            return Err(format!(
                "матрица узла {index} не раскладывается на перенос, поворот и масштаб; скелету нужен TRS"
            ));
        }
        return Ok(transform);
    }
    let rotation = node
        .rotation
        .map_or([0.0, 0.0, 0.0, 1.0], |rotation| rotation.0);
    Ok(ModelTransform {
        translation: node.translation.unwrap_or_default(),
        rotation: unit_quaternion(rotation)
            .ok_or_else(|| format!("поворот узла {index} не является кватернионом"))?,
        scale: node.scale.unwrap_or([1.0; 3]),
    })
}

fn transform_matrix(transform: ModelTransform) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        transform.scale.into(),
        Quat::from_array(transform.rotation),
        transform.translation.into(),
    )
}

fn unit_quaternion(value: [f32; 4]) -> Option<[f32; 4]> {
    let quaternion = Quat::from_array(value);
    let length = quaternion.length();
    (length.is_finite() && length > 1e-6).then(|| (quaternion / length).to_array())
}

/// Матрица, в которой запекаются вершины skin, и индексы его костей в палитре модели.
struct SkinBinding {
    bake: Mat4,
    joints: Vec<u32>,
}

#[derive(Default)]
struct SkeletonBuilder {
    skeleton: ModelSkeleton,
    names: HashSet<String>,
    nodes: HashMap<usize, usize>,
    skins: HashMap<usize, SkinBinding>,
}

impl SkeletonBuilder {
    /// Узел скелета вместе с предками: родитель всегда стоит раньше потомка.
    fn node(&mut self, root: &json::Root, table: &NodeTable, node: usize) -> Result<usize, String> {
        let mut missing = Vec::new();
        let mut next = Some(node);
        while let Some(node) = next.filter(|node| !self.nodes.contains_key(node)) {
            missing.push(node);
            next = table.parents[node];
        }
        for node in missing.into_iter().rev() {
            let name = table.names[node].clone();
            self.names.insert(name.clone());
            self.nodes.insert(node, self.skeleton.nodes.len());
            self.skeleton.nodes.push(ModelNode {
                name,
                parent: table.parents[node].map(|parent| self.nodes[&parent]),
                inherit_mode: ModelInheritMode::Normal,
                inherit_scale_node: None,
                rest: local_transform(&root.nodes[node], node)?,
            });
        }
        Ok(self.nodes[&node])
    }

    fn push_joint(&mut self, node: usize, inverse_bind: Mat4) -> Result<u32, String> {
        let index = u32::try_from(self.skeleton.joints.len())
            .map_err(|_| "в модели слишком много костей".to_owned())?;
        self.skeleton.joints.push(ModelJoint {
            node,
            inverse_bind: inverse_bind.to_cols_array_2d(),
        });
        Ok(index)
    }

    /// Жёсткая привязка частей к собственному узлу: матрица запекания вершин и кость.
    /// `inverse_bind` обратна матрице запекания, поэтому палитра даёт `world(t) * vertex`.
    fn rigid_joint(
        &mut self,
        root: &json::Root,
        table: &NodeTable,
        node: usize,
    ) -> Result<(Mat4, u32), String> {
        let index = self.node(root, table, node)?;
        let bake = table.bind_world(root, node)?;
        Ok((bake, self.push_joint(index, bake.inverse())?))
    }

    /// Кости skin. Трансформация узла меша по спецификации не участвует, поэтому вершины
    /// переводятся в позу файла матрицей первой кости: статический показ модели, её границы и
    /// коллайдер совпадают с позой покоя, а палитра в ней почти единичная.
    fn skin(
        &mut self,
        file: &GltfFile<'_>,
        table: &NodeTable,
        skin: usize,
    ) -> Result<&SkinBinding, String> {
        if !self.skins.contains_key(&skin) {
            let source = &file.root.skins[skin];
            let inverse_bind: Vec<Mat4> = match source.inverse_bind_matrices {
                Some(accessor) => file
                    .floats::<16>(accessor.value(), "inverseBindMatrices", Type::Mat4)?
                    .iter()
                    .map(Mat4::from_cols_array)
                    .collect(),
                None => vec![Mat4::IDENTITY; source.joints.len()],
            };
            if source.joints.is_empty() || inverse_bind.len() < source.joints.len() {
                return Err(format!(
                    "skin {skin}: число костей и inverseBindMatrices не совпадает"
                ));
            }
            let bind = table.world[source.joints[0].value()] * inverse_bind[0];
            // Почти единичная матрица — шум округления: вершины остаются как в файле.
            let bake = if bind.abs_diff_eq(Mat4::IDENTITY, 1e-4) || !is_invertible(bind) {
                Mat4::IDENTITY
            } else {
                bind
            };
            let from_model = bake.inverse();
            let mut joints = Vec::with_capacity(source.joints.len());
            for (joint, inverse_bind) in source.joints.iter().zip(inverse_bind) {
                let node = self.node(&file.root, table, joint.value())?;
                joints.push(self.push_joint(node, inverse_bind * from_model)?);
            }
            self.skins.insert(skin, SkinBinding { bake, joints });
        }
        Ok(&self.skins[&skin])
    }
}

fn is_invertible(matrix: Mat4) -> bool {
    matrix.determinant() != 0.0 && matrix.inverse().is_finite()
}

/// Матрица обратима без потери геометрии. Определитель сравнивается после нормировки осей: у
/// сплющенной и повёрнутой матрицы он из-за округления не равен нулю точно.
fn usable_rigid_bind(matrix: Mat4) -> bool {
    let linear = Mat3::from_mat4(matrix);
    let axes = [linear.x_axis, linear.y_axis, linear.z_axis];
    if axes.iter().any(|axis| axis.length() < MIN_SCALE) {
        return false;
    }
    let [x, y, z] = axes.map(|axis| axis / axis.length());
    x.cross(y).dot(z).abs() > MIN_SCALE && is_invertible(matrix)
}

// Геометрия.

struct Parts<'a> {
    file: &'a GltfFile<'a>,
    nodes: &'a NodeTable,
    path: &'a Path,
    cancel: &'a AtomicBool,
    skeleton: Option<SkeletonBuilder>,
    textures: Textures,
    meshes: Vec<PreparedMesh>,
}

impl Parts<'_> {
    fn add_node(&mut self, node: usize, read: &mut ReadFile<'_>) -> Result<(), AssetError> {
        let file = self.file;
        let path = self.path;
        let decode = |message| decode_error(path, message);
        let source = &file.root.nodes[node];
        let Some(mesh_index) = source.mesh.map(|mesh| mesh.value()) else {
            return Ok(());
        };
        let placement = match (&mut self.skeleton, source.skin) {
            (Some(skeleton), Some(skin)) => {
                let binding = skeleton
                    .skin(file, self.nodes, skin.value())
                    .map_err(decode)?;
                Placement {
                    bake: binding.bake,
                    rigid: Some(binding.joints[0]),
                    palette: Some(binding.joints.clone()),
                }
            }
            (Some(skeleton), None) => {
                let (bake, joint) = skeleton
                    .rigid_joint(&file.root, self.nodes, node)
                    .map_err(decode)?;
                Placement {
                    bake,
                    rigid: Some(joint),
                    palette: None,
                }
            }
            (None, _) => Placement {
                bake: self.nodes.world[node],
                rigid: None,
                palette: None,
            },
        };
        let default_material = json::Material::default();
        for (index, primitive) in file.root.meshes[mesh_index].primitives.iter().enumerate() {
            check_cancel(self.cancel, path)?;
            let context =
                |message: String| decode(format!("меш {mesh_index}, примитив {index}: {message}"));
            if !matches!(
                valid(&primitive.mode).map_err(context)?,
                Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan
            ) {
                continue;
            }
            let material = primitive.material.map_or(&default_material, |material| {
                &file.root.materials[material.value()]
            });
            let (recipe, mapping) = self.textures.material(file, material, path, read)?;
            let mesh = build_part(file, primitive, &placement, &mapping).map_err(context)?;
            if let Some(mesh) = mesh {
                self.meshes.push(PreparedMesh {
                    vertices: mesh.vertices,
                    indices: mesh.indices,
                    skin: mesh.skin,
                    material: recipe,
                });
            }
        }
        Ok(())
    }
}

/// Место частей узла в модели и их связь со скелетом.
struct Placement {
    /// Матрица, в которой запекаются вершины.
    bake: Mat4,
    /// Кость для вершин без весов; `None` у статической модели.
    rigid: Option<u32>,
    /// Кости skin узла в порядке `skin.joints`.
    palette: Option<Vec<u32>>,
}

/// Собирает часть из примитива; `None` — в примитиве нет треугольников.
fn build_part(
    file: &GltfFile<'_>,
    primitive: &Primitive,
    placement: &Placement,
    mapping: &UvMapping,
) -> Result<Option<ModelMesh>, String> {
    let attribute = |semantic: Semantic| {
        primitive
            .attributes
            .get(&Checked::Valid(semantic))
            .map(|accessor| accessor.value())
    };
    let positions =
        attribute(Semantic::Positions).ok_or_else(|| "нет атрибута POSITION".to_owned())?;
    let positions: Vec<[f32; 3]> = file.floats(positions, "POSITION", Type::Vec3)?;
    let count = positions.len();
    let same_count = |length: usize, what: &str| {
        if length == count {
            Ok(())
        } else {
            Err(format!("{what}: {length} значений для {count} вершин"))
        }
    };
    let normals: Option<Vec<[f32; 3]>> = attribute(Semantic::Normals)
        .map(|accessor| file.floats(accessor, "NORMAL", Type::Vec3))
        .transpose()?;
    if let Some(normals) = &normals {
        same_count(normals.len(), "NORMAL")?;
    }
    let uv_set = format!("TEXCOORD_{}", mapping.set);
    let uvs: Option<Vec<[f32; 2]>> = attribute(Semantic::TexCoords(mapping.set))
        .map(|accessor| file.floats(accessor, &uv_set, Type::Vec2))
        .transpose()?;
    match &uvs {
        Some(uvs) => same_count(uvs.len(), &uv_set)?,
        None if mapping.textured => {
            return Err(format!("текстурам материала нужен атрибут {uv_set}"));
        }
        None => {}
    }
    // Тангенсы файла относятся к его нормалям и непреобразованным UV.
    let tangents: Option<Vec<[f32; 4]>> = attribute(Semantic::Tangents)
        .filter(|_| normals.is_some() && mapping.transform.is_none())
        .map(|accessor| file.floats(accessor, "TANGENT", Type::Vec4))
        .transpose()?;
    if let Some(tangents) = &tangents {
        same_count(tangents.len(), "TANGENT")?;
    }
    let influences = match (placement.rigid, &placement.palette) {
        (Some(rigid), Some(palette)) => {
            Some(read_influences(file, primitive, count, rigid, palette)?)
        }
        (Some(rigid), None) => Some(vec![([rigid, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); count]),
        (None, _) => None,
    };

    let indices = triangle_indices(file, primitive, count)?;
    if indices.is_empty() {
        return Ok(None);
    }
    let bake = placement.bake;
    let linear = Mat3::from_mat4(bake);
    let mirrored = linear.determinant() < 0.0;
    // Матрица кофакторов — обратная транспонированная без деления: переживает нулевой масштаб.
    let side = if mirrored { -1.0 } else { 1.0 };
    let normal_matrix = Mat3::from_cols(
        linear.y_axis.cross(linear.z_axis) * side,
        linear.z_axis.cross(linear.x_axis) * side,
        linear.x_axis.cross(linear.y_axis) * side,
    );
    let mut corners = Vec::with_capacity(indices.len());
    for triangle in indices.as_chunks::<3>().0 {
        let points = triangle.map(|index| bake.transform_point3(positions[index as usize].into()));
        if !points.iter().all(|point| point.is_finite()) {
            return Err("координаты вершины переполняются после трансформации".to_owned());
        }
        // Без нормалей спецификация требует плоское освещение по граням.
        let flat = (points[1] - points[0]).cross(points[2] - points[0]) * side;
        for (&index, position) in triangle.iter().zip(points) {
            let index = index as usize;
            let source_normal = normals.as_ref().map(|normals| Vec3::from(normals[index]));
            let normal = source_normal.map_or(flat, |normal| normal_matrix * normal);
            let normal = normalize(normal.to_array());
            let tangent = match (&tangents, source_normal) {
                (Some(tangents), Some(source_normal)) => {
                    let [x, y, z, w] = tangents[index];
                    let tangent = Vec3::new(x, y, z);
                    // Bitangent переносится как направление: зеркальный узел меняет знак `w`.
                    let bitangent = source_normal.cross(tangent) * w;
                    tangent_from_layers(
                        normal,
                        (linear * tangent).to_array(),
                        (linear * bitangent).to_array(),
                    )
                }
                _ => [0.0; 4],
            };
            corners.push(ModelVertex {
                position: position.to_array(),
                normal,
                uv: uvs
                    .as_ref()
                    .map_or([0.0; 2], |uvs| mapping.apply(uvs[index])),
                tangent,
            });
        }
    }
    mapping.check_uvs(&corners)?;
    if tangents.is_none() && uvs.is_some() {
        // Тип ошибки bevy_mikktspace пуст; угол без результата остаётся с нулевым tangent.
        let _ = bevy_mikktspace::generate_tangents(&mut MikkGeometry {
            corners: &mut corners,
            mirrored,
        });
    }
    let mut builder = MeshPartBuilder::new(corners.len(), influences.is_some());
    for (&index, vertex) in indices.iter().zip(corners) {
        let influence = influences
            .as_ref()
            .map(|influences| influences[index as usize]);
        builder.push(vertex, influence).map_err(str::to_owned)?;
    }
    Ok(Some(builder.finish(ModelMaterial::default(), mirrored)))
}

/// Индексы вершин по три на треугольник; полосы и веера раскладываются.
fn triangle_indices(
    file: &GltfFile<'_>,
    primitive: &Primitive,
    vertex_count: usize,
) -> Result<Vec<u32>, String> {
    let indices: Vec<u32> = match primitive.indices {
        Some(accessor) => file
            .read(accessor.value(), "индексы", Type::Scalar, unsigned)?
            .into_iter()
            .map(|[index]| index)
            .collect(),
        None => {
            let count = u32::try_from(vertex_count)
                .map_err(|_| "в примитиве больше u32::MAX вершин".to_owned())?;
            (0..count).collect()
        }
    };
    if indices.iter().any(|&index| index as usize >= vertex_count) {
        return Err("индекс вершины вне диапазона".to_owned());
    }
    match valid(&primitive.mode)? {
        Mode::TriangleStrip => Ok(indices
            .windows(3)
            .enumerate()
            .flat_map(|(index, triangle)| {
                // Нечётные треугольники полосы меняют порядок, сохраняя направление обхода.
                let odd = index % 2;
                [triangle[0], triangle[1 + odd], triangle[2 - odd]]
            })
            .collect()),
        Mode::TriangleFan => Ok(indices
            .get(1..)
            .unwrap_or_default()
            .windows(2)
            .flat_map(|edge| [edge[0], edge[1], indices[0]])
            .collect()),
        _ if !indices.len().is_multiple_of(3) => {
            Err("число индексов треугольников не кратно трём".to_owned())
        }
        _ => Ok(indices),
    }
}

type Influence = ([u32; 4], [f32; 4]);

/// Веса вершин из всех наборов `JOINTS_n`/`WEIGHTS_n`: остаются четыре крупнейших.
fn read_influences(
    file: &GltfFile<'_>,
    primitive: &Primitive,
    count: usize,
    rigid: u32,
    palette: &[u32],
) -> Result<Vec<Influence>, String> {
    let mut sets = Vec::new();
    for (semantic, accessor) in &primitive.attributes {
        let Checked::Valid(Semantic::Joints(set)) = semantic else {
            continue;
        };
        let weights = primitive
            .attributes
            .get(&Checked::Valid(Semantic::Weights(*set)))
            .ok_or_else(|| format!("нет атрибута WEIGHTS_{set}"))?;
        let joints: Vec<[u32; 4]> = file.read(accessor.value(), "JOINTS", Type::Vec4, unsigned)?;
        let weights: Vec<[f32; 4]> = file.floats(weights.value(), "WEIGHTS", Type::Vec4)?;
        if joints.len() != count || weights.len() != count {
            return Err(format!(
                "число JOINTS_{set} или WEIGHTS_{set} не совпадает с числом вершин"
            ));
        }
        sets.push((joints, weights));
    }
    if sets.is_empty() {
        return Err("узел со skin требует атрибуты JOINTS_0 и WEIGHTS_0".to_owned());
    }
    let mut influences = Vec::with_capacity(count);
    let mut candidates = Vec::with_capacity(sets.len() * 4);
    for vertex in 0..count {
        candidates.clear();
        for (joints, weights) in &sets {
            for (joint, weight) in joints[vertex].into_iter().zip(weights[vertex]) {
                if weight > 0.0 {
                    let joint = palette
                        .get(joint as usize)
                        .ok_or_else(|| format!("индекс кости {joint} вне диапазона skin"))?;
                    candidates.push((*joint, weight));
                }
            }
        }
        influences.push(skin::influences(candidates.iter().copied(), rigid));
    }
    Ok(influences)
}

// Материалы и текстуры.

/// `KHR_texture_transform`: смещение, поворот и масштаб UV.
#[derive(Clone, Copy, Debug, PartialEq)]
struct UvTransform {
    offset: [f32; 2],
    rotation: f32,
    scale: [f32; 2],
}

impl UvTransform {
    const IDENTITY: Self = Self {
        offset: [0.0; 2],
        rotation: 0.0,
        scale: [1.0; 2],
    };
}

/// UV, по которым материал читает все свои текстуры.
#[derive(Default)]
struct UvMapping {
    set: u32,
    transform: Option<UvTransform>,
    textured: bool,
    /// Оси U и V, по которым хотя бы одна текстура не повторяется.
    clamped: [bool; 2],
}

impl UvMapping {
    fn apply(&self, uv: [f32; 2]) -> [f32; 2] {
        let Some(transform) = self.transform else {
            return uv;
        };
        // Порядок как в glTF Sample Renderer: масштаб, поворот, смещение.
        let (sin, cos) = transform.rotation.sin_cos();
        let [u, v] = (Vec2::from(uv) * Vec2::from(transform.scale)).to_array();
        [
            cos * u + sin * v + transform.offset[0],
            cos * v - sin * u + transform.offset[1],
        ]
    }

    /// Renderer всегда повторяет текстуру; CLAMP и MIRROR неотличимы от повтора только в [0, 1].
    fn check_uvs(&self, corners: &[ModelVertex]) -> Result<(), String> {
        if !corners
            .iter()
            .flat_map(|corner| corner.uv)
            .all(f32::is_finite)
        {
            return Err("UV должны быть конечными".to_owned());
        }
        let allowed = -CLAMP_TOLERANCE..=1.0 + CLAMP_TOLERANCE;
        let outside = corners.iter().any(|corner| {
            (0..2).any(|axis| self.clamped[axis] && !allowed.contains(&corner.uv[axis]))
        });
        if outside {
            return Err(
                "sampler CLAMP_TO_EDGE или MIRRORED_REPEAT с UV вне [0, 1] не поддерживается: движок повторяет текстуру (REPEAT)"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

/// Ссылка материала на текстуру: индекс, набор UV и трансформация.
struct TextureUse {
    texture: usize,
    set: u32,
    transform: Option<UvTransform>,
}

impl TextureUse {
    fn new(texture: usize, set: u32, transform: Option<&TextureTransform>) -> Self {
        Self {
            texture,
            set: transform
                .and_then(|transform| transform.tex_coord)
                .unwrap_or(set),
            transform: transform
                .map(|transform| UvTransform {
                    offset: transform.offset.0,
                    rotation: transform.rotation.0,
                    scale: transform.scale.0,
                })
                .filter(|transform| *transform != UvTransform::IDENTITY),
        }
    }

    fn info(info: &json::texture::Info) -> Self {
        let transform = info
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.texture_transform.as_ref());
        Self::new(info.index.value(), info.tex_coord, transform)
    }

    /// Для normal и occlusion крейт отдаёт расширение необработанным JSON.
    fn raw(
        texture: usize,
        set: u32,
        extensions: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<Self, String> {
        let transform: Option<TextureTransform> = extensions
            .and_then(|extensions| extensions.get("KHR_texture_transform"))
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| format!("KHR_texture_transform: {error}"))?;
        Ok(Self::new(texture, set, transform.as_ref()))
    }
}

/// Изображения, использованные материалами, в порядке первого обращения.
#[derive(Default)]
struct Textures {
    indices: HashMap<usize, usize>,
    references: Vec<TextureReference>,
}

impl Textures {
    fn material(
        &mut self,
        file: &GltfFile<'_>,
        material: &json::Material,
        path: &Path,
        read: &mut ReadFile<'_>,
    ) -> Result<(MaterialRecipe, UvMapping), AssetError> {
        let name = material.name.as_deref().unwrap_or("без имени");
        let context = |message: String| decode_error(path, format!("материал {name:?}: {message}"));
        let pbr = &material.pbr_metallic_roughness;
        let base_color = pbr.base_color_texture.as_ref().map(TextureUse::info);
        let metallic_roughness = pbr
            .metallic_roughness_texture
            .as_ref()
            .map(TextureUse::info);
        let emissive = material.emissive_texture.as_ref().map(TextureUse::info);
        let normal = material
            .normal_texture
            .as_ref()
            .map(|texture| {
                let extensions = texture.extensions.as_ref().map(|value| &value.others);
                TextureUse::raw(texture.index.value(), texture.tex_coord, extensions)
            })
            .transpose()
            .map_err(context)?;
        let occlusion = material
            .occlusion_texture
            .as_ref()
            .map(|texture| {
                let extensions = texture.extensions.as_ref().map(|value| &value.others);
                TextureUse::raw(texture.index.value(), texture.tex_coord, extensions)
            })
            .transpose()
            .map_err(context)?;
        let mapping = uv_mapping(
            &file.root,
            [
                &base_color,
                &metallic_roughness,
                &normal,
                &occlusion,
                &emissive,
            ],
        )
        .map_err(context)?;
        let mut source = |texture: Option<TextureUse>| {
            texture
                .map(|texture| self.intern(file, texture.texture, path, read))
                .transpose()
        };
        let base_color_source = source(base_color)?;
        let metallic_roughness_source = source(metallic_roughness)?;
        let normal_source = source(normal)?;
        let occlusion_source = source(occlusion)?;
        let emissive_source = source(emissive)?;

        let factor = |value: f32, name: &str| unit(value, name).map_err(context);
        let [r, g, b, opacity] = pbr.base_color_factor.0;
        let alpha = match valid(&material.alpha_mode).map_err(context)? {
            AlphaMode::Opaque => ModelAlphaMode::Opaque,
            AlphaMode::Blend => ModelAlphaMode::Blend,
            AlphaMode::Mask => ModelAlphaMode::Mask {
                cutoff: factor(
                    material.alpha_cutoff.map_or(0.5, |cutoff| cutoff.0),
                    "alphaCutoff",
                )?,
            },
        };
        let strength = material
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.emissive_strength.as_ref())
            .map_or(1.0, |strength| strength.emissive_strength.0);
        if !(strength.is_finite() && strength >= 0.0) {
            return Err(context(
                "emissiveStrength должен быть конечным и не меньше нуля".to_owned(),
            ));
        }
        let [red, green, blue] = material.emissive_factor.0;
        let emissive = [
            factor(red, "emissiveFactor")? * strength,
            factor(green, "emissiveFactor")? * strength,
            factor(blue, "emissiveFactor")? * strength,
        ];
        let normal_scale = material
            .normal_texture
            .as_ref()
            .map_or(1.0, |texture| texture.scale);
        if !normal_scale.is_finite() {
            return Err(context(
                "normalTexture.scale должен быть конечным".to_owned(),
            ));
        }
        let recipe = MaterialRecipe {
            base_color: [
                factor(r, "baseColorFactor")?,
                factor(g, "baseColorFactor")?,
                factor(b, "baseColorFactor")?,
            ],
            metallic: factor(pbr.metallic_factor.0, "metallicFactor")?,
            roughness: factor(pbr.roughness_factor.0, "roughnessFactor")?,
            emissive,
            // OPAQUE игнорирует альфу целиком, включая фактор.
            opacity: if alpha == ModelAlphaMode::Opaque {
                1.0
            } else {
                factor(opacity, "baseColorFactor")?
            },
            double_sided: material.double_sided,
            occlusion_strength: match &material.occlusion_texture {
                Some(texture) => factor(texture.strength.0, "occlusionTexture.strength")?,
                None => 1.0,
            },
            base_color_source,
            normal_source,
            // Карта glTF уже хранит roughness в G и metallic в B.
            roughness_source: metallic_roughness_source,
            metalness_source: metallic_roughness_source,
            emissive_source,
            occlusion_source,
            opacity_source: None,
            normal_scale,
            alpha: AlphaRecipe::Explicit(alpha),
        };
        Ok((recipe, mapping))
    }

    fn intern(
        &mut self,
        file: &GltfFile<'_>,
        texture: usize,
        path: &Path,
        read: &mut ReadFile<'_>,
    ) -> Result<usize, AssetError> {
        let image = file.root.textures[texture].source.value();
        if let Some(&index) = self.indices.get(&image) {
            return Ok(index);
        }
        let reference = image_reference(file, image, path, read)?;
        let index = self.references.len();
        self.references.push(reference);
        self.indices.insert(image, index);
        Ok(index)
    }
}

/// Фактор материала из [0, 1]; ошибка округления экспортёра исправляется.
fn unit(value: f32, name: &str) -> Result<f32, String> {
    if (-1e-4..=1.0 + 1e-4).contains(&value) {
        Ok(value.clamp(0.0, 1.0))
    } else {
        Err(format!("{name} должен быть в [0, 1], получено {value}"))
    }
}

/// Общие UV текстур материала: вершина движка хранит один набор.
fn uv_mapping(root: &json::Root, uses: [&Option<TextureUse>; 5]) -> Result<UvMapping, String> {
    let mut mapping = UvMapping::default();
    for texture in uses.into_iter().flatten() {
        if mapping.textured && (mapping.set, mapping.transform) != (texture.set, texture.transform)
        {
            return Err(
                "текстуры используют разные наборы TEXCOORD или KHR_texture_transform; движок хранит один набор UV"
                    .to_owned(),
            );
        }
        mapping.textured = true;
        mapping.set = texture.set;
        mapping.transform = texture.transform;
        if let Some(sampler) = root.textures[texture.texture].sampler {
            let sampler = &root.samplers[sampler.value()];
            for (clamped, wrap) in mapping
                .clamped
                .iter_mut()
                .zip([&sampler.wrap_s, &sampler.wrap_t])
            {
                *clamped |= *valid(wrap)? != WrappingMode::Repeat;
            }
        }
    }
    Ok(mapping)
}

fn image_reference(
    file: &GltfFile<'_>,
    index: usize,
    path: &Path,
    read: &mut ReadFile<'_>,
) -> Result<TextureReference, AssetError> {
    let image = &file.root.images[index];
    let context = |message: String| decode_error(path, format!("изображение {index}: {message}"));
    let unsupported = || context("поддерживаются только PNG и JPEG".to_owned());
    let mut name = image
        .name
        .clone()
        .unwrap_or_else(|| format!("image_{index}"));
    let bytes = if let Some(view) = image.buffer_view {
        file.view(view.value()).map_err(context)?.0.to_vec()
    } else if let Some(uri) = &image.uri {
        match resolve_uri(file.model, uri).map_err(context)? {
            None => data_uri(uri).map_err(context)?,
            Some(texture) if has_extension(&texture, "png") => {
                // Ведущий `/` задаёт путь от корня ресурсов: поиск по имени файла не нужен.
                return Ok(TextureReference::External {
                    name,
                    filename: texture,
                    relative_filename: String::new(),
                    absolute_filename: String::new(),
                });
            }
            Some(texture) if is_jpeg_path(&texture) => {
                let bytes = read(&texture).map_err(|error| match &error {
                    AssetError::Io { path: missing, .. }
                        if is_missing_texture_candidate(&error) =>
                    {
                        AssetError::MissingTexture {
                            model: path.to_owned(),
                            texture: texture.clone(),
                            tried: vec![missing.clone()],
                        }
                    }
                    _ => error,
                })?;
                name = texture;
                bytes
            }
            Some(_) => return Err(unsupported()),
        }
    } else {
        return Err(context("нет ни uri, ни bufferView".to_owned()));
    };
    if bytes.starts_with(PNG_MAGIC) {
        Ok(TextureReference::Embedded { name, png: bytes })
    } else if bytes.starts_with(JPEG_MAGIC) {
        Ok(TextureReference::Jpeg { name, bytes })
    } else {
        Err(unsupported())
    }
}

fn has_extension(path: &str, expected: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(expected))
}

fn is_jpeg_path(path: &str) -> bool {
    has_extension(path, "jpg") || has_extension(path, "jpeg")
}

/// Размеры и пиксели RGB8.
fn jpeg_rgb(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(bytes));
    let pixels = decoder
        .decode()
        .map_err(|error| format!("ошибка JPEG: {error}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "ошибка JPEG: нет заголовка".to_owned())?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    if pixels.len() != width as usize * height as usize * 3 {
        return Err("неподдерживаемое цветовое пространство JPEG".to_owned());
    }
    Ok((width, height, pixels))
}

pub(crate) fn decode_jpeg(bytes: &[u8]) -> Result<TextureData, String> {
    let (width, height, rgb) = jpeg_rgb(bytes)?;
    Ok(TextureData {
        width,
        height,
        rgba: rgb
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
    })
}

/// Перекодирует JPEG в PNG без потерь: пиксели готовой модели совпадают с исходными.
pub(crate) fn jpeg_to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let (width, height, rgb) = jpeg_rgb(bytes)?;
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&rgb))
        .map_err(|error| format!("ошибка записи PNG: {error}"))?;
    Ok(output)
}

// Анимации.

/// Имена клипов отдельного файла: stem, если анимация одна, иначе `stem:имя`.
fn name_clips(mut clips: Vec<ModelAnimation>, count: usize, path: &Path) -> Vec<ModelAnimation> {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("clip");
    for clip in &mut clips {
        clip.name = if count == 1 {
            stem.to_owned()
        } else {
            format!("{stem}:{}", clip.name)
        };
    }
    clips
}

/// Анимации файла с ключами переноса, поворота или масштаба; веса morph targets пропускаются.
fn bake_animations(file: &GltfFile<'_>, nodes: &NodeTable) -> Result<Vec<ModelAnimation>, String> {
    let animations = &file.root.animations;
    let names = unique_names(
        animations.iter().map(|animation| animation.name.as_deref()),
        "animation",
    );
    let mut budget = KEY_LIMIT;
    let mut baked = Vec::new();
    for (animation, name) in animations.iter().zip(names) {
        let tracks = bake_tracks(file, nodes, animation, &mut budget)
            .map_err(|message| format!("анимация {name:?}: {message}"))?;
        if tracks.is_empty() {
            continue;
        }
        let duration = tracks
            .iter()
            .flat_map(|track| {
                [
                    track.translation.last().map(|key| key.time),
                    track.rotation.last().map(|key| key.time),
                    track.scale.last().map(|key| key.time),
                ]
            })
            .flatten()
            .fold(0.0, f32::max);
        baked.push(ModelAnimation {
            name,
            duration,
            tracks,
            markers: Vec::new(),
            file_marker_warnings: Vec::new(),
            marker_warnings: Vec::new(),
        });
    }
    Ok(baked)
}

/// Дорожки узлов в порядке первого канала.
fn bake_tracks(
    file: &GltfFile<'_>,
    nodes: &NodeTable,
    animation: &json::Animation,
    budget: &mut usize,
) -> Result<Vec<ModelTrack>, String> {
    let mut tracks: Vec<ModelTrack> = Vec::new();
    let mut indices: HashMap<usize, usize> = HashMap::new();
    for channel in &animation.channels {
        let property = valid(&channel.target.path)?;
        if matches!(property, Property::MorphTargetWeights) {
            continue;
        }
        // Валидатор крейта не проверяет цель канала.
        let node = channel.target.node.value();
        let name = nodes
            .names
            .get(node)
            .ok_or_else(|| format!("канал ссылается на отсутствующий узел {node}"))?;
        let index = *indices.entry(node).or_insert_with(|| {
            tracks.push(ModelTrack {
                node: name.clone(),
                translation: Vec::new(),
                rotation: Vec::new(),
                scale: Vec::new(),
            });
            tracks.len() - 1
        });
        let track = &mut tracks[index];
        let sampler = &animation.samplers[channel.sampler.value()];
        let output = sampler.output.value();
        let repeated = if matches!(property, Property::Rotation) {
            let values = file.floats(output, "rotation", Type::Vec4)?;
            let keys = bake_keys(file, sampler, &values, budget, unit_quaternion)?;
            !std::mem::replace(&mut track.rotation, keys).is_empty()
        } else {
            let values = file.floats(output, "translation или scale", Type::Vec3)?;
            let keys = bake_keys(file, sampler, &values, budget, Some)?;
            let slot = if matches!(property, Property::Scale) {
                &mut track.scale
            } else {
                &mut track.translation
            };
            !std::mem::replace(slot, keys).is_empty()
        };
        if repeated {
            return Err(format!("два канала меняют одно свойство узла {node}"));
        }
    }
    Ok(tracks)
}

/// Приводит канал к ключам с линейной интерполяцией.
///
/// STEP держит значение до следующего ключа двумя ключами на соседних f32, CUBICSPLINE
/// вычисляется на сетке [`SPLINE_RATE`]. `fix` нормализует значение и отклоняет вырожденное.
fn bake_keys<const N: usize>(
    file: &GltfFile<'_>,
    sampler: &json::animation::Sampler,
    values: &[[f32; N]],
    budget: &mut usize,
    fix: fn([f32; N]) -> Option<[f32; N]>,
) -> Result<Vec<ModelKey<[f32; N]>>, String> {
    let too_many = || "в файле слишком много ключей анимации".to_owned();
    let times: Vec<f32> = file
        .floats(sampler.input.value(), "время ключей", Type::Scalar)?
        .into_iter()
        .map(|[time]| time)
        .collect();
    let interpolation = *valid(&sampler.interpolation)?;
    let per_key = match interpolation {
        Interpolation::CubicSpline => 3,
        Interpolation::Linear | Interpolation::Step => 1,
    };
    if times.is_empty() || Some(values.len()) != times.len().checked_mul(per_key) {
        return Err("число значений не соответствует числу ключей".to_owned());
    }
    if times[0] < 0.0 || times.windows(2).any(|pair| pair[1] <= pair[0]) {
        return Err("время ключей должно быть неотрицательным и строго возрастать".to_owned());
    }
    let mut push = |keys: &mut Vec<_>, time: f32, value: [f32; N]| {
        *budget = budget.checked_sub(1).ok_or_else(too_many)?;
        let value =
            fix(value).ok_or_else(|| "ключ поворота не является кватернионом".to_owned())?;
        keys.push(ModelKey { time, value });
        Ok::<(), String>(())
    };
    let mut keys = Vec::with_capacity(times.len());
    match interpolation {
        Interpolation::Linear => {
            for (&time, &value) in times.iter().zip(values) {
                push(&mut keys, time, value)?;
            }
        }
        Interpolation::Step => {
            for (index, (&time, &value)) in times.iter().zip(values).enumerate() {
                push(&mut keys, time, value)?;
                if let Some(next) = times.get(index + 1) {
                    let hold = next.next_down();
                    if hold > time {
                        push(&mut keys, hold, value)?;
                    }
                }
            }
        }
        Interpolation::CubicSpline => {
            // Тройки: входная касательная, значение, выходная касательная.
            let triples = values.as_chunks::<3>().0;
            for (index, (&time, &[_, start, out_tangent])) in times.iter().zip(triples).enumerate()
            {
                push(&mut keys, time, start)?;
                let Some((&next, &[in_tangent, end, _])) =
                    times.get(index + 1).zip(triples.get(index + 1))
                else {
                    break;
                };
                let length = f64::from(next) - f64::from(time);
                let steps = (length * SPLINE_RATE).ceil();
                if steps > KEY_LIMIT as f64 {
                    return Err(too_many());
                }
                let mut previous = time;
                for step in 1..steps as usize {
                    let s = step as f64 / steps;
                    let at = (f64::from(time) + length * s) as f32;
                    // На больших временах соседние шаги сливаются в один f32.
                    if at <= previous || at >= next {
                        continue;
                    }
                    previous = at;
                    let (s2, s3) = (s * s, s * s * s);
                    let value = std::array::from_fn(|axis| {
                        ((2.0 * s3 - 3.0 * s2 + 1.0) * f64::from(start[axis])
                            + length * (s3 - 2.0 * s2 + s) * f64::from(out_tangent[axis])
                            + (3.0 * s2 - 2.0 * s3) * f64::from(end[axis])
                            + length * (s3 - s2) * f64::from(in_tangent[axis]))
                            as f32
                    });
                    push(&mut keys, at, value)?;
                }
            }
        }
    }
    Ok(keys)
}

#[cfg(test)]
#[path = "gltf_model_tests.rs"]
mod tests;
