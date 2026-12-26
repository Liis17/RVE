use super::*;
use crate::{Assets, Model, decode_png};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

const JPEG: &[u8] = include_bytes!("../tests/fixtures/gltf/gradient.jpg");
const PNG: &[u8] = include_bytes!("../tests/fixtures/golden_texture.png");

struct TempAssets(PathBuf);

impl TempAssets {
    fn new(name: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("rve-gltf-{name}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn assets(&self) -> Assets {
        Assets::new(&self.0)
    }
}

impl Drop for TempAssets {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Документ glTF, буфер которого собирается по мере добавления accessors.
struct Doc {
    json: Value,
    bin: Vec<u8>,
}

impl Doc {
    fn new() -> Self {
        Self {
            json: json!({
                "asset": { "version": "2.0" },
                "scene": 0,
                "scenes": [{ "nodes": [0] }],
            }),
            bin: Vec::new(),
        }
    }

    fn push(&mut self, list: &str, value: Value) -> usize {
        let entries = self.json[list].as_array_mut();
        match entries {
            Some(entries) => {
                entries.push(value);
                entries.len() - 1
            }
            None => {
                self.json[list] = json!([value]);
                0
            }
        }
    }

    fn view(&mut self, bytes: &[u8]) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let offset = self.bin.len();
        self.bin.extend_from_slice(bytes);
        self.push(
            "bufferViews",
            json!({ "buffer": 0, "byteOffset": offset, "byteLength": bytes.len() }),
        )
    }

    fn floats<const N: usize>(&mut self, values: &[[f32; N]]) -> usize {
        let bytes: Vec<u8> = values
            .iter()
            .flatten()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let view = self.view(&bytes);
        let kind = match N {
            1 => "SCALAR",
            2 => "VEC2",
            3 => "VEC3",
            4 => "VEC4",
            _ => "MAT4",
        };
        let bound = |pick: fn(f32, f32) -> f32| -> Vec<f32> {
            (0..N)
                .map(|axis| values.iter().map(|value| value[axis]).reduce(pick).unwrap())
                .collect()
        };
        self.push(
            "accessors",
            json!({
                "bufferView": view, "componentType": 5126, "count": values.len(), "type": kind,
                "min": bound(f32::min), "max": bound(f32::max),
            }),
        )
    }

    fn shorts<const N: usize>(&mut self, values: &[[u16; N]]) -> usize {
        let bytes: Vec<u8> = values
            .iter()
            .flatten()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let view = self.view(&bytes);
        let kind = if N == 1 { "SCALAR" } else { "VEC4" };
        self.push(
            "accessors",
            json!({ "bufferView": view, "componentType": 5123, "count": values.len(), "type": kind }),
        )
    }

    /// Квадрат 1×1 в плоскости XY лицом к +Z; `v` растёт вниз, как в glTF.
    fn quad(&mut self) -> Value {
        let positions = self.floats(&QUAD);
        let normals = self.floats(&[[0.0, 0.0, 1.0]; 4]);
        let uvs = self.floats(&QUAD_UV);
        let indices = self.shorts(&[[0], [1], [2], [0], [2], [3]]);
        json!({
            "attributes": { "POSITION": positions, "NORMAL": normals, "TEXCOORD_0": uvs },
            "indices": indices,
        })
    }

    fn mesh(&mut self, primitive: Value) -> usize {
        self.push("meshes", json!({ "primitives": [primitive] }))
    }

    /// Документ с одним узлом, квадратом и материалом.
    fn with_material(material: Value) -> Self {
        let mut doc = Self::new();
        let mut quad = doc.quad();
        quad["material"] = json!(0);
        doc.push("materials", material);
        let mesh = doc.mesh(quad);
        doc.push("nodes", json!({ "mesh": mesh }));
        doc
    }

    fn texture(&mut self, image: Value) -> usize {
        let image = self.push("images", image);
        self.push("textures", json!({ "source": image }))
    }

    fn document(&self, uri: Option<&str>) -> Value {
        let mut json = self.json.clone();
        if !self.bin.is_empty() {
            let mut buffer = json!({ "byteLength": self.bin.len() });
            if let Some(uri) = uri {
                buffer["uri"] = json!(uri);
            }
            json["buffers"] = json!([buffer]);
        }
        json
    }

    fn glb(&self) -> Vec<u8> {
        glb(&self.document(None).to_string(), &self.bin)
    }

    /// Пишет `{name}.gltf` и `{name}.bin` в корень ресурсов.
    fn write(&self, temp: &TempAssets, name: &str) {
        let bin = format!("{name}.bin");
        temp.write(&bin, &self.bin);
        temp.write(
            &format!("{name}.gltf"),
            self.document(Some(&bin)).to_string().as_bytes(),
        );
    }

    fn load(&self) -> Result<Model, AssetError> {
        let temp = TempAssets::new("load");
        temp.write("model.glb", &self.glb());
        temp.assets().load_model("/model.glb")
    }

    fn decode_failure(&self) -> String {
        decode_message(self.load())
    }
}

const QUAD: [[f32; 3]; 4] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [1.0, 1.0, 0.0],
    [0.0, 1.0, 0.0],
];
const QUAD_UV: [[f32; 2]; 4] = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];

fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut json = json.as_bytes().to_vec();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bin = bin.to_vec();
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut output = GLB_MAGIC.to_vec();
    output.extend_from_slice(&2_u32.to_le_bytes());
    output.extend_from_slice(&((28 + json.len() + bin.len()) as u32).to_le_bytes());
    for (kind, data) in [(GLB_JSON, &json), (GLB_BIN, &bin)] {
        output.extend_from_slice(&(data.len() as u32).to_le_bytes());
        output.extend_from_slice(&kind.to_le_bytes());
        output.extend_from_slice(data);
    }
    output
}

fn decode_message<T: std::fmt::Debug>(result: Result<T, AssetError>) -> String {
    match result {
        Err(AssetError::Decode { message, .. }) => message,
        other => panic!("ожидалась ошибка Decode, получено {other:?}"),
    }
}

fn assert_close<const N: usize>(actual: [f32; N], expected: [f32; N]) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| (actual - expected).abs() < 1e-5),
        "{actual:?} != {expected:?}"
    );
}

/// Нормали граней по порядку обхода.
fn face_normals(mesh: &ModelMesh) -> Vec<[f32; 3]> {
    mesh.indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|triangle| {
            let [a, b, c] =
                triangle.map(|index| Vec3::from(mesh.vertices[index as usize].position));
            normalize((b - a).cross(c - a).to_array())
        })
        .collect()
}

/// Модель, клипы и PNG-зависимости RVEMODEL совпадают с исходным файлом, а `.bin` и JPEG ему
/// больше не нужны.
fn assert_prebuilt_matches(temp: &TempAssets, path: &str, png_files: &[&str]) {
    let loose = temp.assets();
    let ready = loose.convert_model(path).unwrap();
    let release = TempAssets::new("release");
    release.write(path.trim_start_matches('/'), &ready);
    for file in png_files {
        release.write(file, &fs::read(temp.0.join(file)).unwrap());
    }
    let release = release.assets();
    // У файла только с клипами модели нет в обоих видах.
    assert_eq!(release.load_model(path).ok(), loose.load_model(path).ok());
    assert_eq!(
        release.load_animations(path).ok(),
        loose.load_animations(path).ok()
    );
    assert_eq!(
        release.model_dependencies(path).unwrap(),
        loose.model_dependencies(path).unwrap()
    );
}

#[test]
fn static_mesh_bakes_node_transforms_and_keeps_winding_of_mirrored_nodes() {
    let mut doc = Doc::new();
    let quad = doc.quad();
    let mesh = doc.mesh(quad);
    doc.push(
        "nodes",
        json!({ "children": [1, 2], "translation": [0.0, 0.0, 5.0] }),
    );
    doc.push(
        "nodes",
        json!({ "mesh": mesh, "translation": [10.0, 0.0, 0.0] }),
    );
    doc.push("nodes", json!({ "mesh": mesh, "scale": [-2.0, 1.0, 1.0] }));
    let temp = TempAssets::new("mesh");
    doc.write(&temp, "mesh");
    let model = temp.assets().load_model("/mesh.gltf").unwrap();

    assert!(model.skeleton.is_none());
    assert_eq!(model.meshes.len(), 2);
    let [plain, mirrored] = &model.meshes[..] else {
        unreachable!()
    };
    let positions: Vec<_> = plain
        .vertices
        .iter()
        .map(|vertex| vertex.position)
        .collect();
    assert_eq!(
        positions,
        QUAD.map(|[x, y, z]| [x + 10.0, y, z + 5.0]).to_vec()
    );
    let uvs: Vec<_> = plain.vertices.iter().map(|vertex| vertex.uv).collect();
    assert_eq!(uvs, QUAD_UV.to_vec(), "v glTF не переворачивается");
    assert_eq!(mirrored.vertices[2].position, [-2.0, 1.0, 5.0]);
    for mesh in &model.meshes {
        assert_eq!(mesh.indices.len(), 6);
        assert!(face_normals(mesh).iter().all(|n| *n == [0.0, 0.0, 1.0]));
        assert!(
            mesh.vertices
                .iter()
                .all(|vertex| vertex.normal == [0.0, 0.0, 1.0])
        );
    }
    assert_prebuilt_matches(&temp, "/mesh.gltf", &[]);
}

#[test]
fn imported_and_generated_tangents_share_direction_and_sign() {
    let material = json!({ "normalTexture": { "index": 0 } });
    let mut models = Vec::new();
    for imported in [true, false] {
        let mut doc = Doc::new();
        let mut quad = doc.quad();
        if imported {
            quad["attributes"]["TANGENT"] = json!(doc.floats(&[[1.0, 0.0, 0.0, 1.0]; 4]));
        }
        quad["material"] = json!(0);
        doc.push("materials", material.clone());
        let view = doc.view(PNG);
        doc.texture(json!({ "bufferView": view, "mimeType": "image/png" }));
        let mesh = doc.mesh(quad);
        doc.json["scenes"][0]["nodes"] = json!([0, 1]);
        doc.push("nodes", json!({ "mesh": mesh }));
        doc.push("nodes", json!({ "mesh": mesh, "scale": [-1.0, 1.0, 1.0] }));
        models.push(doc.load().unwrap());
    }
    for model in &models {
        // Bitangent = cross(normal, tangent) * w остаётся +Y — в сторону убывания `v`.
        for (mesh, tangent) in model
            .meshes
            .iter()
            .zip([[1.0, 0.0, 0.0, 1.0], [-1.0, 0.0, 0.0, -1.0]])
        {
            for vertex in &mesh.vertices {
                assert_close(vertex.tangent, tangent);
            }
        }
    }
}

#[test]
fn strips_and_fans_keep_winding_and_missing_normals_are_flat() {
    for (mode, order) in [(5, [0, 1, 3, 2]), (6, [0, 1, 2, 3])] {
        let mut doc = Doc::new();
        let positions = doc.floats(&order.map(|index: usize| QUAD[index]));
        let mesh = doc.mesh(json!({ "attributes": { "POSITION": positions }, "mode": mode }));
        doc.push("nodes", json!({ "mesh": mesh }));
        let model = doc.load().unwrap();
        assert_eq!(face_normals(&model.meshes[0]), [[0.0, 0.0, 1.0]; 2]);
        assert!(
            model.meshes[0]
                .vertices
                .iter()
                .all(|vertex| vertex.normal == [0.0, 0.0, 1.0] && vertex.tangent == [0.0; 4])
        );
    }

    // Точки и линии движок не рисует.
    let mut doc = Doc::new();
    let positions = doc.floats(&QUAD);
    let mesh = doc.mesh(json!({ "attributes": { "POSITION": positions }, "mode": 0 }));
    doc.push("nodes", json!({ "mesh": mesh }));
    assert!(doc.decode_failure().contains("нет треугольников"));
}

#[test]
fn sparse_accessor_replaces_only_listed_elements() {
    let mut doc = Doc::new();
    let mut quad = doc.quad();
    let indices = doc.view(&2_u16.to_le_bytes());
    let moved: Vec<u8> = [3.0_f32, 4.0, 0.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let values = doc.view(&moved);
    let position = quad["attributes"]["POSITION"].as_u64().unwrap() as usize;
    doc.json["accessors"][position]["sparse"] = json!({
        "count": 1,
        "indices": { "bufferView": indices, "componentType": 5123 },
        "values": { "bufferView": values },
    });
    quad["attributes"].as_object_mut().unwrap().remove("NORMAL");
    let mesh = doc.mesh(quad);
    doc.push("nodes", json!({ "mesh": mesh }));
    let model = doc.load().unwrap();
    assert_eq!(model.meshes[0].vertices[1].position, QUAD[1]);
    assert_eq!(model.meshes[0].vertices[2].position, [3.0, 4.0, 0.0]);
}

#[test]
fn material_keeps_alpha_mode_cutoff_factors_and_normal_scale() {
    for (alpha, expected, opacity) in [
        (json!({}), ModelAlphaMode::Opaque, 1.0),
        (json!({ "alphaMode": "BLEND" }), ModelAlphaMode::Blend, 0.25),
        (
            json!({ "alphaMode": "MASK" }),
            ModelAlphaMode::Mask { cutoff: 0.5 },
            0.25,
        ),
        (
            json!({ "alphaMode": "MASK", "alphaCutoff": 0.75 }),
            ModelAlphaMode::Mask { cutoff: 0.75 },
            0.25,
        ),
    ] {
        let mut material = json!({
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.5, 0.25, 1.0, 0.25],
                "metallicFactor": 0.75,
                "roughnessFactor": 0.5,
                "metallicRoughnessTexture": { "index": 0 },
            },
            "normalTexture": { "index": 0, "scale": -0.5 },
            "occlusionTexture": { "index": 0, "strength": 0.25 },
            "emissiveFactor": [0.5, 0.0, 1.0],
            "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 4.0 } },
            "doubleSided": true,
        });
        material
            .as_object_mut()
            .unwrap()
            .extend(alpha.as_object().unwrap().clone());
        let mut doc = Doc::with_material(material);
        doc.json["extensionsUsed"] = json!(["KHR_materials_emissive_strength"]);
        let view = doc.view(PNG);
        doc.texture(json!({ "bufferView": view, "mimeType": "image/png" }));
        let temp = TempAssets::new("material");
        temp.write("material.glb", &doc.glb());
        let model = temp.assets().load_model("/material.glb").unwrap();

        // Одно изображение читают три карты, metallic-roughness не перепаковывается.
        assert_eq!(model.textures, [decode_png(PNG).unwrap()]);
        assert_eq!(
            model.meshes[0].material,
            ModelMaterial {
                lit_slots: [None; 5],
                base_color: [0.5, 0.25, 1.0],
                metallic: 0.75,
                roughness: 0.5,
                emissive: [2.0, 0.0, 4.0],
                opacity,
                alpha_mode: expected,
                double_sided: true,
                base_color_texture: None,
                metallic_roughness_texture: Some(0),
                normal_texture: Some(0),
                emissive_texture: None,
                occlusion_texture: Some(0),
                normal_scale: -0.5,
                occlusion_strength: 0.25,
                tree: None,
            }
        );
        assert_prebuilt_matches(&temp, "/material.glb", &[]);
    }
}

#[test]
fn material_factors_outside_the_renderer_range_are_errors() {
    for (material, name) in [
        (
            json!({ "alphaMode": "MASK", "alphaCutoff": 1.5 }),
            "alphaCutoff",
        ),
        (
            json!({ "emissiveFactor": [-1.0, 0.0, 0.0] }),
            "emissiveFactor",
        ),
        (
            json!({ "emissiveFactor": [0.0, 1.5, 0.0] }),
            "emissiveFactor",
        ),
        // Слабый множитель не делает недопустимый исходный фактор допустимым.
        (
            json!({
                "emissiveFactor": [2.0, 0.0, 0.0],
                "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": 0.25 } },
            }),
            "emissiveFactor",
        ),
        (
            json!({
                "emissiveFactor": [1.0, 0.0, 0.0],
                "extensions": { "KHR_materials_emissive_strength": { "emissiveStrength": -1.0 } },
            }),
            "emissiveStrength",
        ),
    ] {
        let message = Doc::with_material(material).decode_failure();
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn textures_load_from_files_buffers_and_data_uris() {
    let png = decode_png(PNG).unwrap();
    let jpeg = decode_jpeg(JPEG).unwrap();
    assert_eq!((jpeg.width, jpeg.height), (16, 16));
    assert!(jpeg.rgba[60] > 200 && jpeg.rgba[0] < 40, "{:?}", jpeg.rgba);
    let data_uri = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(PNG)
    );
    let mut doc = Doc::new();
    let quad = doc.quad();
    let embedded = doc.view(JPEG);
    let images = [
        (json!({ "uri": "../tex/wall%20a.png" }), &png),
        (json!({ "uri": "wall.jpg" }), &jpeg),
        (json!({ "uri": data_uri }), &png),
        (
            json!({ "bufferView": embedded, "mimeType": "image/jpeg" }),
            &jpeg,
        ),
    ];
    let mut primitives = Vec::new();
    for (image, _) in &images {
        let texture = doc.texture(image.clone());
        let material = doc.push(
            "materials",
            json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": texture } } }),
        );
        let mut primitive = quad.clone();
        primitive["material"] = json!(material);
        primitives.push(primitive);
    }
    // Изображение, которым не пользуется ни один материал, не мешает загрузке.
    doc.push("images", json!({ "uri": "unused.jpg" }));
    let mesh = doc.push("meshes", json!({ "primitives": primitives }));
    doc.push("nodes", json!({ "mesh": mesh }));

    let temp = TempAssets::new("textures");
    temp.write("models/house.bin", &doc.bin);
    temp.write(
        "models/house.gltf",
        doc.document(Some("house.bin")).to_string().as_bytes(),
    );
    temp.write("tex/wall a.png", PNG);
    temp.write("models/wall.jpg", JPEG);
    let assets = temp.assets();
    let model = assets.load_model("/models/house.gltf").unwrap();
    for (mesh, (_, expected)) in model.meshes.iter().zip(&images) {
        let texture = mesh.material.base_color_texture.unwrap();
        assert_eq!(&&model.textures[texture], expected);
    }

    // Пакету нужен только внешний PNG, кешу и наблюдателю — все исходные файлы.
    assert_eq!(
        assets.model_dependencies("/models/house.gltf").unwrap(),
        ["/tex/wall a.png"]
    );
    assert_eq!(
        assets
            .model_source_dependencies("/models/house.gltf")
            .unwrap(),
        [
            "/models/house.bin",
            "/tex/wall a.png",
            "/models/wall.jpg",
            "/models/unused.jpg"
        ]
    );
    let source = assets.read_model_source("/models/house.gltf").unwrap();
    assert_eq!(
        source.files().map(|(path, _)| path).collect::<Vec<_>>(),
        ["/models/house.bin", "/models/wall.jpg"]
    );
    assert_prebuilt_matches(&temp, "/models/house.gltf", &["tex/wall a.png"]);

    fs::remove_file(temp.0.join("models/wall.jpg")).unwrap();
    assert!(matches!(
        assets.load_model("/models/house.gltf"),
        Err(AssetError::MissingTexture { texture, .. }) if texture == "/models/wall.jpg"
    ));
    temp.write("models/wall.jpg", &JPEG[..200]);
    assert!(assets.load_model("/models/house.gltf").is_err());
}

#[test]
fn clamped_samplers_and_mixed_uvs_are_rejected_instead_of_ignored() {
    let textured = |uvs: [[f32; 2]; 4], sampler: Value| {
        let mut doc = Doc::with_material(
            json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }),
        );
        let uvs = doc.floats(&uvs);
        doc.json["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(uvs);
        let view = doc.view(PNG);
        doc.texture(json!({ "bufferView": view, "mimeType": "image/png" }));
        doc.push("samplers", sampler);
        doc.json["textures"][0]["sampler"] = json!(0);
        doc
    };
    let tiled = QUAD_UV.map(|[u, v]| [u * 3.0, v]);
    let clamp_u = json!({ "wrapS": 33071 });
    assert!(textured(tiled, json!({})).load().is_ok());
    assert!(textured(QUAD_UV, clamp_u.clone()).load().is_ok());
    assert!(textured(tiled, json!({ "wrapT": 33648 })).load().is_ok());
    let message = textured(tiled, clamp_u).decode_failure();
    assert!(message.contains("CLAMP_TO_EDGE"), "{message}");

    let mut mixed = textured(QUAD_UV, json!({}));
    mixed.json["materials"][0]["occlusionTexture"] = json!({ "index": 0, "texCoord": 1 });
    let message = mixed.decode_failure();
    assert!(message.contains("TEXCOORD"), "{message}");
}

#[test]
fn texture_transform_is_applied_to_vertex_uvs() {
    let transform = json!({
        "KHR_texture_transform": {
            "offset": [0.5, 0.25],
            "rotation": std::f32::consts::FRAC_PI_2,
            "scale": [2.0, 3.0],
        }
    });
    let mut doc = Doc::with_material(json!({
        "pbrMetallicRoughness": {
            "baseColorTexture": { "index": 0, "extensions": transform.clone() }
        },
        "normalTexture": { "index": 0, "extensions": transform },
    }));
    doc.json["extensionsUsed"] = json!(["KHR_texture_transform"]);
    doc.json["extensionsRequired"] = json!(["KHR_texture_transform"]);
    let view = doc.view(PNG);
    doc.texture(json!({ "bufferView": view, "mimeType": "image/png" }));
    let model = doc.load().unwrap();
    for (vertex, [u, v]) in model.meshes[0].vertices.iter().zip(QUAD_UV) {
        assert_close(vertex.uv, [3.0 * v + 0.5, -2.0 * u + 0.25]);
    }
}

/// Полоса из четырёх вершин со skin из двух костей; узел меша сдвинут на 100.
fn skinned(inverse_bind: Option<[[f32; 16]; 2]>) -> Doc {
    let mut doc = Doc::new();
    let mut quad = doc.quad();
    quad["attributes"]["JOINTS_0"] =
        json!(doc.shorts(&[[0, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 0, 0]]));
    quad["attributes"]["WEIGHTS_0"] = json!(doc.floats(&[[1.0, 0.0, 0.0, 0.0]; 4]));
    let mesh = doc.mesh(quad);
    let mut skin = json!({ "joints": [1, 2] });
    if let Some(matrices) = inverse_bind {
        skin["inverseBindMatrices"] = json!(doc.floats(&matrices));
    }
    doc.push("skins", skin);
    doc.json["scenes"][0]["nodes"] = json!([0, 1]);
    doc.push(
        "nodes",
        json!({ "mesh": mesh, "skin": 0, "translation": [100.0, 0.0, 0.0] }),
    );
    doc.push(
        "nodes",
        json!({ "name": "Hip", "translation": [0.0, 2.0, 0.0], "children": [2] }),
    );
    doc.push("nodes", json!({ "translation": [0.0, 1.0, 0.0] }));
    doc
}

fn translation(y: f32) -> [f32; 16] {
    Mat4::from_translation(Vec3::new(0.0, y, 0.0)).to_cols_array()
}

#[test]
fn skin_ignores_the_mesh_node_and_bakes_the_rest_pose() {
    // Обычная привязка: вершины остаются как в файле. Без inverseBindMatrices они заданы
    // относительно костей и переводятся в позу файла.
    for (inverse_bind, offset) in [
        (Some([translation(-2.0), translation(-3.0)]), 0.0),
        (None, 2.0),
    ] {
        let doc = skinned(inverse_bind);
        let temp = TempAssets::new("skin");
        doc.write(&temp, "skin");
        let model = temp.assets().load_model("/skin.gltf").unwrap();
        let mesh = &model.meshes[0];
        for (vertex, [x, y, z]) in mesh.vertices.iter().zip(QUAD) {
            assert_close(vertex.position, [x, y + offset, z]);
        }
        let skin = mesh.skin.as_ref().unwrap();
        assert_eq!(skin.joints[0][0], 0);
        assert_eq!(skin.joints[2][0], 1);

        let skeleton = model.skeleton.as_ref().unwrap();
        let names: Vec<_> = skeleton
            .nodes
            .iter()
            .map(|node| (node.name.as_str(), node.parent))
            .collect();
        assert_eq!(names, [("Hip", None), ("node_2", Some(0))]);
        // Палитра первой кости в позе покоя единичная.
        let palette = Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0))
            * Mat4::from_cols_array_2d(&skeleton.joints[0].inverse_bind);
        assert!(palette.abs_diff_eq(Mat4::IDENTITY, 1e-5));
        assert_prebuilt_matches(&temp, "/skin.gltf", &[]);
    }
}

#[test]
fn several_weight_sets_keep_the_four_largest_influences() {
    let mut doc = skinned(None);
    let joints = doc.shorts(&[[1, 0, 0, 0]; 4]);
    let weights = doc.floats(&[[3.0, 0.0, 0.0, 0.0]; 4]);
    let attributes = &mut doc.json["meshes"][0]["primitives"][0]["attributes"];
    attributes["JOINTS_1"] = json!(joints);
    attributes["WEIGHTS_1"] = json!(weights);
    let model = doc.load().unwrap();
    let skin = model.meshes[0].skin.as_ref().unwrap();
    assert_eq!(skin.joints[0], [1, 0, 0, 0]);
    assert_eq!(skin.weights[0], [0.75, 0.25, 0.0, 0.0]);

    doc.json["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("WEIGHTS_1");
    assert!(doc.decode_failure().contains("WEIGHTS_1"));
}

/// Добавляет анимацию с одним каналом и возвращает её индекс.
fn animate<const N: usize>(
    doc: &mut Doc,
    name: Option<&str>,
    (node, path): (usize, &str),
    interpolation: &str,
    times: &[f32],
    values: &[[f32; N]],
) -> usize {
    let times: Vec<_> = times.iter().map(|&time| [time]).collect();
    let input = doc.floats(&times);
    let output = doc.floats(values);
    let mut animation = json!({
        "channels": [{ "sampler": 0, "target": { "node": node, "path": path } }],
        "samplers": [{ "input": input, "output": output, "interpolation": interpolation }],
    });
    if let Some(name) = name {
        animation["name"] = json!(name);
    }
    doc.push("animations", animation)
}

#[test]
fn animation_channels_bake_linear_step_and_cubic_keys() {
    let mut doc = Doc::new();
    let quad = doc.quad();
    let mesh = doc.mesh(quad);
    doc.push("nodes", json!({ "mesh": mesh, "name": "Door" }));
    animate(
        &mut doc,
        Some("Open"),
        (0, "rotation"),
        "LINEAR",
        &[0.0, 2.0],
        &[[0.0, 0.0, 0.0, 2.0], [0.0, 1.0, 0.0, 0.0]],
    );
    animate(
        &mut doc,
        Some("Open"),
        (0, "translation"),
        "STEP",
        &[0.0, 1.0],
        &[[1.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
    );
    animate(
        &mut doc,
        None,
        (0, "scale"),
        "CUBICSPLINE",
        &[0.0, 1.0],
        &[
            [0.0; 3], [1.0; 3], [0.0; 3], // первый ключ
            [0.0; 3], [3.0; 3], [0.0; 3], // второй ключ
        ],
    );
    let temp = TempAssets::new("animation");
    doc.write(&temp, "door");
    let model = temp.assets().load_model("/door.gltf").unwrap();

    let names: Vec<_> = model
        .animations
        .iter()
        .map(|animation| animation.name.as_str())
        .collect();
    assert_eq!(names, ["Open", "Open_1", "animation_2"]);
    let clips = temp.assets().load_animations("/door.gltf").unwrap();
    let names: Vec<_> = clips.iter().map(|clip| clip.name.as_str()).collect();
    assert_eq!(names, ["door:Open", "door:Open_1", "door:animation_2"]);

    let rotation = &model.animations[0].tracks[0].rotation;
    assert_eq!(model.animations[0].duration, 2.0);
    assert_eq!(model.animations[0].tracks[0].node, "Door");
    assert_eq!(
        rotation[0].value,
        [0.0, 0.0, 0.0, 1.0],
        "кватернион нормализуется"
    );

    let step: Vec<_> = model.animations[1].tracks[0]
        .translation
        .iter()
        .map(|key| (key.time, key.value[0]))
        .collect();
    assert_eq!(step, [(0.0, 1.0), (1.0_f32.next_down(), 1.0), (1.0, 5.0)]);

    let cubic = &model.animations[2].tracks[0].scale;
    assert_eq!(cubic.len(), 61);
    assert_close(cubic[15].value, [1.0 + 2.0 * 0.156_25; 3]);
    assert_close(cubic[30].value, [2.0; 3]);
    assert_eq!((cubic[60].time, cubic[60].value), (1.0, [3.0; 3]));

    // Анимированная модель без skin получает жёсткую привязку к своему узлу.
    assert!(model.meshes[0].skin.is_some());
    assert_prebuilt_matches(&temp, "/door.gltf", &[]);
}

#[test]
fn single_animation_clip_is_named_after_the_file_and_needs_no_mesh() {
    let mut doc = Doc::new();
    doc.push("nodes", json!({ "name": "Hip" }));
    animate(
        &mut doc,
        Some("mixamo.com"),
        (0, "translation"),
        "LINEAR",
        &[0.0, 1.0],
        &[[0.0; 3], [1.0; 3]],
    );
    let temp = TempAssets::new("clip");
    doc.write(&temp, "walk");
    let clips = temp.assets().load_animations("/walk.gltf").unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].name, "walk");
    assert!(decode_message(temp.assets().load_model("/walk.gltf")).contains("нет треугольников"));
    assert_prebuilt_matches(&temp, "/walk.gltf", &[]);
}

#[test]
fn invalid_animation_data_is_a_decode_error() {
    type Keys = (&'static [f32], &'static [[f32; 3]]);
    let cases: [(Keys, usize, &str); 3] = [
        ((&[1.0, 1.0], &[[0.0; 3]; 2]), 0, "строго возрастать"),
        ((&[0.0, 1.0], &[[0.0; 3]; 3]), 0, "числу ключей"),
        ((&[0.0, 1.0], &[[0.0; 3]; 2]), 7, "отсутствующий узел"),
    ];
    for ((times, values), node, expected) in cases {
        let mut doc = Doc::new();
        doc.push("nodes", json!({}));
        animate(
            &mut doc,
            None,
            (node, "translation"),
            "LINEAR",
            times,
            values,
        );
        let message = doc.decode_failure();
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn names_are_unique_and_explicit_names_win() {
    let names = [
        None,
        Some("Arm"),
        Some("Arm"),
        Some("node_0"),
        Some(""),
        Some("Arm_1"),
    ];
    assert_eq!(
        unique_names(names.into_iter(), "node"),
        ["node_0_1", "Arm", "Arm_2", "node_0", "node_4", "Arm_1"]
    );
}

#[test]
fn uris_stay_inside_assets() {
    assert_eq!(
        resolve_uri("models/a/hero.gltf", "../tex/a%20b.png").unwrap(),
        Some("/models/tex/a b.png".to_owned())
    );
    assert_eq!(
        resolve_uri("hero.gltf", "data:image/png;base64,AA==").unwrap(),
        None
    );
    for uri in [
        "",
        "../../hero.bin",
        "/hero.bin",
        "https://example.com/hero.bin",
        "file:///hero.bin",
        "C:/hero.bin",
        "..\\hero.bin",
        "%2e%2e/%2e%2e/hero.bin",
        "bad%2",
    ] {
        assert!(resolve_uri("models/hero.gltf", uri).is_err(), "{uri}");
    }

    let mut doc = Doc::new();
    let quad = doc.quad();
    let mesh = doc.mesh(quad);
    doc.push("nodes", json!({ "mesh": mesh }));
    let temp = TempAssets::new("uri");
    temp.write(
        "hero.gltf",
        doc.document(Some("../outside.bin")).to_string().as_bytes(),
    );
    let assets = temp.assets();
    decode_message(assets.load_model("/hero.gltf"));
    decode_message(assets.read_model_source("/hero.gltf"));
    decode_message(assets.model_source_dependencies("/hero.gltf"));
}

#[test]
fn required_extensions_must_be_supported() {
    let mut doc = Doc::with_material(json!({}));
    doc.json["extensionsUsed"] = json!(["KHR_draco_mesh_compression", "KHR_materials_clearcoat"]);
    assert!(doc.load().is_ok(), "необязательные расширения пропускаются");
    doc.json["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
    let message = doc.decode_failure();
    assert!(message.contains("KHR_draco_mesh_compression"), "{message}");
}

#[test]
fn damaged_files_are_decode_errors() {
    let doc = Doc::with_material(json!({}));
    let glb_bytes = doc.glb();
    let temp = TempAssets::new("damaged");
    let load = |bytes: &[u8]| {
        temp.write("model.glb", bytes);
        temp.assets().load_model("/model.glb")
    };
    assert!(load(&glb_bytes).is_ok());
    for length in [4, 11, 16, 40, glb_bytes.len() - 1] {
        decode_message(load(&glb_bytes[..length]));
    }
    decode_message(load(b"not a model"));
    decode_message(load(b""));

    let broken = |change: fn(&mut Value)| {
        let mut doc = Doc::with_material(json!({}));
        change(&mut doc.json);
        doc.decode_failure()
    };
    // Accessor за границей bufferView, bufferView за границей буфера, индекс вне вершин.
    broken(|json| json["accessors"][0]["count"] = json!(5000));
    broken(|json| json["bufferViews"][0]["byteLength"] = json!(1_000_000));
    broken(|json| json["bufferViews"][3]["byteOffset"] = json!(12));
    broken(|json| json["accessors"][1]["count"] = json!(3));
    let message = broken(|json| {
        json["nodes"] = json!([{ "children": [1] }, { "children": [0] }]);
    });
    assert!(message.contains("цикл"), "{message}");

    // Короткий и отсутствующий `.bin`.
    doc.write(&temp, "short");
    temp.write("short.bin", &doc.bin[..8]);
    decode_message(temp.assets().load_model("/short.gltf"));
    fs::remove_file(temp.0.join("short.bin")).unwrap();
    assert!(matches!(
        temp.assets().load_model("/short.gltf"),
        Err(AssetError::Io { .. })
    ));
}

#[test]
fn rewriting_references_changes_only_uri_strings() {
    let text = "{\n  \"asset\": { \"version\": \"2.0\" },\n  \"buffers\" : [ { \"uri\" : \"hero.bin\", \"byteLength\": 3 } ],\n  \"images\": [{\"uri\":\"../tex/a%20b.png\"}, {\"uri\":\"data:image/png;base64,AA==\"}, {\"bufferView\":0}]\n}";
    let path = "/models/hero.gltf";
    assert_eq!(
        gltf_references(text.as_bytes(), path).unwrap(),
        ["/models/hero.bin", "/tex/a b.png"]
    );
    let rewrite = |new_path: &str, from: &str, to: &str| {
        rewrite_gltf_references(text.as_bytes(), path, new_path, None, |file| {
            file.strip_prefix(from).map(|rest| format!("{to}{rest}"))
        })
        .unwrap()
        .map(|(bytes, count)| (String::from_utf8(bytes).unwrap(), count))
    };
    assert_eq!(rewrite(path, "/other", "/new"), None);
    assert_eq!(
        rewrite(path, "/models/hero.bin", "/models/body.bin"),
        Some((text.replace("hero.bin", "body.bin"), 1))
    );
    // Перенос модели без её файлов пересчитывает оба пути.
    assert_eq!(
        rewrite("/props/big/hero.gltf", "/other", "/new"),
        Some((
            text.replace("\"hero.bin\"", "\"../../models/hero.bin\"")
                .replace("../tex/", "../../tex/"),
            2
        ))
    );
    // Папка, переехавшая вместе с буфером, меняет только путь наружу.
    assert_eq!(
        rewrite("/props/big/hero.gltf", "/models", "/props/big"),
        Some((text.replace("../tex/", "../../tex/"), 1))
    );

    let binary = glb(text, b"abc");
    let (rewritten, count) = rewrite_gltf_references(&binary, path, path, None, |file| {
        (file == "/tex/a b.png").then(|| "/tex/новый.png".to_owned())
    })
    .unwrap()
    .unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        gltf_references(&rewritten, path).unwrap(),
        ["/models/hero.bin", "/tex/новый.png"]
    );
    let chunks = glb_chunks(&rewritten).unwrap();
    assert_eq!(chunks[1], (GLB_BIN, &b"abc\0"[..]));
    assert!(gltf_references(b"{", path).is_err());
}

#[test]
fn converted_images_update_only_their_explicit_mime_type() {
    let text = "{\"asset\":{\"version\":\"2.0\"},\n \"buffers\":[{\"uri\":\"wall.bin\",\"byteLength\":3}],\n \"images\":[{\"mimeType\" : \"image/jpeg\", \"uri\":\"wall.jpg\"},{\"uri\":\"wall.jpg\"},{\"uri\":\"roof.jpg\",\"mimeType\":\"image/jpeg\"},{\"bufferView\":0,\"mimeType\":\"image/jpeg\"},{\"uri\":\"data:image/jpeg;base64,AA==\",\"mimeType\":\"image/jpeg\"}]}";
    let path = "/models/house.gltf";
    let remap = |file: &str| (file == "/models/wall.jpg").then(|| "/models/wall.png".to_owned());
    let expected = text.replace("wall.jpg", "wall.png").replace(
        "\"mimeType\" : \"image/jpeg\"",
        "\"mimeType\" : \"image/png\"",
    );
    let (rewritten, count) =
        rewrite_gltf_references(text.as_bytes(), path, path, Some("image/png"), remap)
            .unwrap()
            .unwrap();
    assert_eq!(count, 2);
    assert_eq!(String::from_utf8(rewritten).unwrap(), expected);

    // Переименование без смены формата mimeType не трогает.
    let (renamed, _) = rewrite_gltf_references(text.as_bytes(), path, path, None, remap)
        .unwrap()
        .unwrap();
    assert_eq!(
        String::from_utf8(renamed).unwrap(),
        text.replace("wall.jpg", "wall.png")
    );

    let (binary, _) =
        rewrite_gltf_references(&glb(text, b"abc"), path, path, Some("image/png"), remap)
            .unwrap()
            .unwrap();
    let chunks = glb_chunks(&binary).unwrap();
    assert_eq!(
        std::str::from_utf8(chunks[0].1).unwrap().trim_end(),
        expected
    );
    assert_eq!(chunks[1], (GLB_BIN, &b"abc\0"[..]));
}

/// Вершины части после палитры, в которой каждый узел скелета стоит в позе `pose`.
fn posed_vertices(
    model: &Model,
    pose: impl Fn(&ModelNode) -> ModelTransform,
) -> Vec<(ModelVertex, [f32; 3])> {
    let skeleton = model.skeleton.as_ref().unwrap();
    let mut world: Vec<Mat4> = Vec::new();
    for node in &skeleton.nodes {
        let parent = node.parent.map_or(Mat4::IDENTITY, |parent| world[parent]);
        world.push(parent * transform_matrix(pose(node)));
    }
    let mesh = &model.meshes[0];
    let skin = mesh.skin.as_ref().unwrap();
    mesh.vertices
        .iter()
        .zip(&skin.joints)
        .map(|(vertex, joints)| {
            let joint = &skeleton.joints[joints[0] as usize];
            let palette = world[joint.node] * Mat4::from_cols_array_2d(&joint.inverse_bind);
            let posed = palette.transform_point3(vertex.position.into());
            (*vertex, posed.to_array())
        })
        .collect()
}

#[test]
fn collapsed_rest_scale_keeps_the_geometry_for_animation() {
    let shift = Vec3::new(2.0, 0.0, 0.0);
    let turn = Quat::from_rotation_z(0.6);
    // Масштаб узла, поворот родителя; ожидаемая поза считается напрямую из `world * vertex`.
    for (scale, parent_rotation) in [
        ([0.0, 0.0, 0.0], Quat::IDENTITY),
        ([1.0, 0.0, 1.0], Quat::IDENTITY),
        ([1.0, 0.0, 1.0], turn),
        ([1e-9, 1e-9, 1e-9], turn),
    ] {
        let mut doc = Doc::new();
        let quad = doc.quad();
        let mesh = doc.mesh(quad);
        doc.push(
            "nodes",
            json!({ "name": "Root", "rotation": parent_rotation.to_array(), "children": [1] }),
        );
        doc.push(
            "nodes",
            json!({
                "name": "Prop", "mesh": mesh, "translation": shift.to_array(),
                "rotation": turn.to_array(), "scale": scale,
            }),
        );
        animate(
            &mut doc,
            Some("Appear"),
            (1, "scale"),
            "LINEAR",
            &[0.0, 1.0],
            &[scale, [1.0; 3]],
        );
        let temp = TempAssets::new("collapsed");
        doc.write(&temp, "prop");
        let model = temp.assets().load_model("/prop.gltf").unwrap();
        let world = |scale: [f32; 3]| {
            Mat4::from_quat(parent_rotation)
                * Mat4::from_scale_rotation_translation(scale.into(), turn, shift)
        };
        let expect = |matrix: Mat4| QUAD.map(|point| matrix.transform_point3(point.into()));

        let rest = posed_vertices(&model, |node| node.rest);
        let shown = posed_vertices(&model, |node| {
            let mut pose = node.rest;
            if node.name == "Prop" {
                pose.scale = model.animations[0].tracks[0].scale[1].value;
            }
            pose
        });
        let (rest_expected, full) = (expect(world(scale)), expect(world([1.0; 3])));
        let (min, max) = model.bounds().unwrap();
        assert_close(min, full.into_iter().reduce(Vec3::min).unwrap().to_array());
        assert_close(max, full.into_iter().reduce(Vec3::max).unwrap().to_array());
        for index in 0..QUAD.len() {
            assert_close(rest[index].1, rest_expected[index].to_array());
            assert_close(shown[index].1, full[index].to_array());
            // Без аниматора, для границ и коллайдера часть стоит на месте в полном размере.
            assert_close(shown[index].0.position, full[index].to_array());
            let normal = shown[index].0.normal;
            assert!((Vec3::from(normal).length() - 1.0).abs() < 1e-5);
        }
        assert_prebuilt_matches(&temp, "/prop.gltf", &[]);
    }
}

#[test]
fn collapsed_parent_keeps_the_geometry_of_its_children() {
    let mut doc = Doc::new();
    let quad = doc.quad();
    let mesh = doc.mesh(quad);
    doc.push(
        "nodes",
        json!({ "name": "Root", "translation": [0.0, 3.0, 0.0], "scale": [0.0, 0.0, 0.0], "children": [1] }),
    );
    doc.push(
        "nodes",
        json!({ "name": "Prop", "mesh": mesh, "translation": [2.0, 0.0, 0.0], "scale": [2.0, 2.0, 2.0] }),
    );
    animate(
        &mut doc,
        None,
        (0, "scale"),
        "LINEAR",
        &[0.0, 1.0],
        &[[0.0; 3], [1.0; 3]],
    );
    let model = doc.load().unwrap();
    let shown = posed_vertices(&model, |node| ModelTransform {
        scale: node
            .rest
            .scale
            .map(|scale| if scale == 0.0 { 1.0 } else { scale }),
        ..node.rest
    });
    for ((_, position), [x, y, z]) in shown.into_iter().zip(QUAD) {
        assert_close(position, [2.0 * x + 2.0, 2.0 * y + 3.0, 2.0 * z]);
    }
}

#[test]
fn ordinary_and_static_nodes_bake_their_world_matrix() {
    // Обратимый узел со скелетом: маленький и зеркальный масштаб вырожденным не считается.
    for scale in [[0.001; 3], [-2.0, 1.0, 0.001]] {
        let mut doc = Doc::new();
        let quad = doc.quad();
        let mesh = doc.mesh(quad);
        doc.push(
            "nodes",
            json!({ "mesh": mesh, "translation": [2.0, 0.0, 0.0], "scale": scale }),
        );
        animate(
            &mut doc,
            None,
            (0, "translation"),
            "LINEAR",
            &[0.0],
            &[[2.0, 0.0, 0.0]],
        );
        let model = doc.load().unwrap();
        for ((vertex, posed), point) in posed_vertices(&model, |node| node.rest)
            .into_iter()
            .zip(QUAD)
        {
            let expected = std::array::from_fn(|axis| {
                point[axis] * scale[axis] + if axis == 0 { 2.0 } else { 0.0 }
            });
            assert_close(vertex.position, expected);
            assert_close(posed, expected);
        }
    }
    // Модель без скелета оживить нечем: сплющенный узел остаётся плоским.
    let mut doc = Doc::new();
    let quad = doc.quad();
    let mesh = doc.mesh(quad);
    doc.push(
        "nodes",
        json!({ "mesh": mesh, "translation": [2.0, 0.0, 0.0], "scale": [1.0, 0.0, 1.0] }),
    );
    let model = doc.load().unwrap();
    assert!(model.skeleton.is_none());
    for (vertex, [x, _, z]) in model.meshes[0].vertices.iter().zip(QUAD) {
        assert_close(vertex.position, [x + 2.0, 0.0, z]);
    }
}
