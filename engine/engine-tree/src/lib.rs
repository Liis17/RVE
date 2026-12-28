//! Процедурные деревья: формат `.rvetree`, пресеты, детерминированная генерация меша и текстур.
//!
//! Крейт не зависит от renderer и редактора. Дерево строится в метрах, +Y вверх, начало
//! координат — основание ствола. Одинаковый [`TreeAsset`] даёт побитово одинаковый результат.

mod error;
mod foliage;
mod format;
mod mesh;
mod presets;
mod rng;
mod skeleton;
mod texture;

pub use error::TreeError;
pub use format::{
    Bark, Branches, Foliage, FoliageLayout, LeafShape, Leaves, TREE_EXTENSION, TREE_FORMAT_VERSION,
    TreeAsset, TreeStyle, TreeWind, Trunk, limits,
};
pub use mesh::{MAX_TREE_VERTICES, TreeMesh, TreeModel, TreeVertex, generate};
pub use presets::{TreePreset, presets};
pub use texture::{BarkTextures, TreeTexture, bark_textures, leaf_texture};

/// Версия крейта (SemVer).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
