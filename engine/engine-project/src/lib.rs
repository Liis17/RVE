//! Project files and startup configuration shared by engine tools and applications.

mod bootstrap;
mod input_settings;
mod prefab_catalog;
mod project_settings;
mod release_layout;
mod splash;

pub use bootstrap::{
    BootstrapConfig, BootstrapFogQuality, BootstrapPresentMode, BootstrapReflexMode,
};
pub use input_settings::{GamepadSettings, InputAction, InputActionKind, InputSettings};
pub use prefab_catalog::{
    PREFAB_CATALOG_FILE_NAME, PREFAB_CATALOG_RELEASE_PATH, PrefabCatalogEntry, PrefabCatalogFile,
};
pub use project_settings::{
    AudioSettings, AudioSpatializer, LayerSettings, LocalizationSettings, MAX_LAYERS,
    NetworkSettings, PhysicsSettings, ProjectRequirements, ProjectScene, ProjectSettings,
    RuntimeSettings, SaveSettings, SteamSettings, TagSettings, WindowSettings,
};
pub use release_layout::{
    STEAM_AUDIO_MACOS_LIBRARY_FILE_NAME, STEAM_AUDIO_WINDOWS_LIBRARY_FILE_NAME,
};
pub use splash::{
    MAX_SPLASH_ITEMS, MAX_SPLASH_SCALE, MAX_SPLASH_SECONDS, SplashEffect, SplashItem, SplashMedia,
    SplashSequence, SplashSettings, SplashSkip, SplashVisual,
};

/// Версия крейта `engine-project`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
