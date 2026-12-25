//! Сборка модели из дерева `.rvetree`: меш и текстуры генерирует `engine-tree`.

use crate::{
    AssetError, Assets, Model, ModelAlphaMode, ModelMaterial, ModelMesh, ModelVertex, TextureData,
    check_cancel,
};
use engine_tree::{TreeAsset, TreeMesh, TreeStyle, TreeTexture};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Шероховатость листвы: матовая поверхность со слабым бликом.
const LEAF_ROUGHNESS: f32 = 0.8;

/// Данные ветра вершины дерева. Все значения в пространстве модели.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelTreeVertex {
    /// Множитель albedo в линейном RGB (AO кроны, градиент, оттенок листа).
    pub color: [f32; 3],
    /// Максимальное смещение вершины от изгиба ствола/ветки, метры (0 у корня).
    pub bend: f32,
    /// Максимальное смещение от трепета листа, метры (0 у коры и у черешка).
    pub flutter: f32,
    /// Фаза 0..1, одинаковая у вершин одного листа / одной ветки.
    pub phase: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelTreeKind {
    Bark,
    Leaves,
}

/// Поверхность дерева: по ней renderer выбирает встроенный шейдер деревьев.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelTreeSurface {
    pub fall: Option<LeafFall>,
    pub kind: ModelTreeKind,
    /// Пиксельные текстуры стиля ps1: выборка без фильтрации.
    pub pixelated: bool,
    /// Сила просвечивания листьев против света, 0..1; у коры 0.
    pub translucency: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeafFall {
    pub rate: f32,
    pub lifetime: f32,
    pub collisions: bool,
    pub size: f32,
    pub atlas: bool,
}

pub(crate) fn is_tree(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(engine_tree::TREE_EXTENSION))
}

pub(crate) fn parse(bytes: &[u8], path: &Path) -> Result<TreeAsset, AssetError> {
    let source = std::str::from_utf8(bytes).map_err(|error| decode_error(path, error))?;
    TreeAsset::parse(source).map_err(|error| decode_error(path, error))
}

fn decode_error(path: &Path, error: impl ToString) -> AssetError {
    AssetError::Decode {
        path: path.to_owned(),
        message: error.to_string(),
    }
}

/// Часть 0 — кора, следующая — листья; пустая часть пропускается, её вид задаёт `material.tree`.
pub(crate) fn build(
    tree: &TreeAsset,
    path: &Path,
    assets: &Assets,
    cancel: &AtomicBool,
) -> Result<Model, AssetError> {
    check_cancel(cancel, path)?;
    let generated = engine_tree::generate(tree).map_err(|error| decode_error(path, error))?;
    let pixelated = tree.style == TreeStyle::Ps1;
    let mut model = Model {
        lods: Vec::new(),
        meshes: Vec::new(),
        textures: Vec::new(),
        skeleton: None,
        animations: Vec::new(),
    };

    if !generated.bark.indices.is_empty() {
        check_cancel(cancel, path)?;
        // Процедурная карта нормалей повторяет рисунок процедурной albedo и чужой текстуре не подходит.
        let (albedo, procedural_normal) = match &tree.bark.texture {
            Some(texture) => (assets.load_texture(texture)?, None),
            None => {
                let textures = engine_tree::bark_textures(tree);
                (texture_data(textures.albedo), textures.normal)
            }
        };
        let normal = match &tree.bark.normal_texture {
            Some(texture) => Some(assets.load_texture(texture)?),
            None => procedural_normal.map(texture_data),
        };
        let material = ModelMaterial {
            base_color: tree.bark.color,
            roughness: tree.bark.roughness,
            base_color_texture: Some(push_texture(&mut model, albedo)),
            normal_texture: normal.map(|normal| push_texture(&mut model, normal)),
            tree: Some(ModelTreeSurface {
                fall: None,
                kind: ModelTreeKind::Bark,
                pixelated,
                translucency: 0.0,
            }),
            ..ModelMaterial::default()
        };
        model.meshes.push(mesh(generated.bark, material));
    }

    if !generated.leaves.indices.is_empty() {
        check_cancel(cancel, path)?;
        let albedo = match &tree.leaves.texture {
            Some(texture) => assets.load_texture(texture)?,
            None => texture_data(engine_tree::leaf_texture(tree)),
        };
        let material = ModelMaterial {
            roughness: LEAF_ROUGHNESS,
            alpha_mode: ModelAlphaMode::Mask {
                cutoff: tree.leaves.alpha_cutoff,
            },
            double_sided: true,
            base_color_texture: Some(push_texture(&mut model, albedo)),
            tree: Some(ModelTreeSurface {
                fall: tree.leaves.falling.then_some(LeafFall {
                    rate: tree.leaves.fall_rate,
                    lifetime: tree.leaves.lifetime,
                    collisions: tree.leaves.collisions,
                    size: tree.foliage.leaf_size,
                    atlas: tree.leaves.texture.is_none(),
                }),
                kind: ModelTreeKind::Leaves,
                pixelated,
                translucency: tree.leaves.translucency,
            }),
            ..ModelMaterial::default()
        };
        model.meshes.push(mesh(generated.leaves, material));
    }
    check_cancel(cancel, path)?;
    Ok(model)
}

fn texture_data(texture: TreeTexture) -> TextureData {
    TextureData {
        width: texture.width,
        height: texture.height,
        rgba: texture.rgba,
    }
}

fn push_texture(model: &mut Model, texture: TextureData) -> usize {
    model.textures.push(texture);
    model.textures.len() - 1
}

fn mesh(mesh: TreeMesh, material: ModelMaterial) -> ModelMesh {
    let (vertices, tree) = mesh
        .vertices
        .iter()
        .map(|vertex| {
            (
                ModelVertex {
                    position: vertex.position,
                    normal: vertex.normal,
                    uv: vertex.uv,
                    tangent: vertex.tangent,
                },
                ModelTreeVertex {
                    color: vertex.color,
                    bend: vertex.bend,
                    flutter: vertex.flutter,
                    phase: vertex.phase,
                },
            )
        })
        .unzip();
    ModelMesh {
        vertices,
        indices: mesh.indices,
        material,
        skin: None,
        tree: Some(tree),
    }
}
