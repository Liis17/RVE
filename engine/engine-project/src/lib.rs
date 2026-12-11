//! Project files and startup configuration shared by engine tools and applications.

mod bootstrap;
mod input_settings;
mod prefab_catalog;
mod project_settings;
mod release_layout;

pub use bootstrap::{BootstrapConfig, BootstrapPresentMode, BootstrapReflexMode};
pub use input_settings::{GamepadSettings, InputAction, InputActionKind, InputSettings};
pub use prefab_catalog::{
    PREFAB_CATALOG_FILE_NAME, PREFAB_CATALOG_RELEASE_PATH, PrefabCatalogEntry, PrefabCatalogFile,
};
pub use project_settings::{
    AudioSettings, AudioSpatializer, LayerSettings, LocalizationSettings, MAX_LAYERS,
    NetworkSettings, PhysicsSettings, ProjectRequirements, ProjectScene, ProjectSettings,
    RuntimeSettings, SaveSettings, TagSettings, WindowSettings,
};
pub use release_layout::{
    STEAM_AUDIO_MACOS_LIBRARY_FILE_NAME, STEAM_AUDIO_WINDOWS_LIBRARY_FILE_NAME,
};

/// Версия крейта `engine-project`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
