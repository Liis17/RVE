//! Lightweight Lua and ABI-loaded Rust scripts for scene objects.

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

mod abi_host;
mod abi_string;
mod actions;
mod component_writes;
mod host;
mod library;
mod lifecycle;
mod lite;
mod math_lua;
mod navigation;
mod net;
mod npc;
mod perception;
mod physics;
mod platform;
mod platform_lua;
mod save_file;
mod save_migration;
mod save_writer;
mod scene_state;
mod script_refs;
mod terrain;
mod timeline;
mod transaction;
mod types;
mod ui;
mod ui_lua;

mod ui_assets;
mod ui_input;

pub use actions::PlayerInput;
pub use engine_gui::{document::UiDocument, events::UiEvent, paint::UiImageData, system::UiSystem};
pub use engine_scene::{ParamKind, ParamSchema, ParamSpec, ParamValue};
pub use host::{
    CommandError, MAX_ANIMATION_MARKERS_PER_FRAME, ScenePrefabs, ScriptHost, ScriptInterruptHandle,
    ScriptLoadError, ScriptLoadOptions, ScriptUpdateProfile, lite_properties,
};
pub use library::{ScriptLibrary, ScriptLibraryError};
pub use lifecycle::{
    PrefabCatalog, PrefabKind, PrefabRequest, PrefabSpec, PrefabStatus, SpawnedObject, WorldChanges,
};
pub use platform::{FileDialogFilter, FileDialogKind, FileDialogRequest, PlatformRequest};
pub use rve_sdk::{Key, MouseButton};
pub use save_file::{SaveData, decode_save_data, encode_save_data};
pub use save_migration::{LuaSaveMigration, SaveSchema};
pub use terrain::{TerrainMiss, TerrainSnapshot};
pub use types::{
    GamepadRequest, MAX_RUMBLE_SECONDS, RumbleRequest, ScriptCursor, ScriptEvent, ScriptEventLevel,
    ScriptFrameTime, ScriptInput, ScriptParams, ScriptTime, ScriptTransform,
};
pub use ui_assets::{
    PreparedUi, UiAssetSource, UiRegistration, UiRegistry, is_ui_document, load_localization,
    load_ui,
};
pub use ui_input::{UiInputBridge, UiTick};
