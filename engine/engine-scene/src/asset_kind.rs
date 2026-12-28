//! Asset categories shared by project tools and script parameter schemas.

/// Asset kind inferred from a virtual path's file extension.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AssetKind {
    Ui,
    Scene,
    Prefab,
    Terrain,
    CameraSettings,
    PostProcess,
    ScreenShader,
    PhysicsMaterial,
    Material,
    Shader,
    Model,
    Texture,
    Hdr,
    Audio,
    Script,
    Other,
}

impl AssetKind {
    pub fn of(path: &str) -> Self {
        let extension = path
            .rsplit('/')
            .next()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(_, extension)| extension.to_ascii_lowercase());
        match extension.as_deref() {
            Some("rveui") => Self::Ui,
            Some("rvescene") => Self::Scene,
            Some("rveprefab") => Self::Prefab,
            Some("rveterrain") => Self::Terrain,
            Some("camerasettings") => Self::CameraSettings,
            Some("postprocess") => Self::PostProcess,
            Some("glsl") => Self::ScreenShader,
            Some("rvephysmat") => Self::PhysicsMaterial,
            Some("rvemat") => Self::Material,
            Some("rveshader") => Self::Shader,
            Some("fbx" | "gltf" | "glb" | "rvetree") => Self::Model,
            Some("png") => Self::Texture,
            Some("hdr") => Self::Hdr,
            Some("wav" | "ogg" | "rvesound") => Self::Audio,
            Some("lua") => Self::Script,
            _ => Self::Other,
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "ui" => Self::Ui,
            "scene" => Self::Scene,
            "prefab" => Self::Prefab,
            "terrain" => Self::Terrain,
            "camera_settings" => Self::CameraSettings,
            "post_process" => Self::PostProcess,
            "screen_shader" => Self::ScreenShader,
            "physics_material" => Self::PhysicsMaterial,
            "material" => Self::Material,
            "shader" => Self::Shader,
            "model" => Self::Model,
            "texture" => Self::Texture,
            "hdr" => Self::Hdr,
            "audio" => Self::Audio,
            "script" => Self::Script,
            "other" => Self::Other,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::Scene => "scene",
            Self::Prefab => "prefab",
            Self::Terrain => "terrain",
            Self::CameraSettings => "camera_settings",
            Self::PostProcess => "post_process",
            Self::ScreenShader => "screen_shader",
            Self::PhysicsMaterial => "physics_material",
            Self::Material => "material",
            Self::Shader => "shader",
            Self::Model => "model",
            Self::Texture => "texture",
            Self::Hdr => "hdr",
            Self::Audio => "audio",
            Self::Script => "script",
            Self::Other => "other",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AssetKind;

    #[test]
    fn ui_assets_are_classified_and_round_trip_by_name() {
        assert_eq!(AssetKind::of("ui/hud.RVEUI"), AssetKind::Ui);
        assert_eq!(AssetKind::parse("ui"), Some(AssetKind::Ui));
        assert_eq!(AssetKind::Ui.name(), "ui");
    }

    #[test]
    fn every_model_format_is_a_model() {
        for path in ["a.fbx", "a.gltf", "models/a.GLB", "a.rvetree"] {
            assert_eq!(AssetKind::of(path), AssetKind::Model, "{path}");
        }
        assert_eq!(AssetKind::of("a.bin"), AssetKind::Other);
    }

    #[test]
    fn sound_events_are_audio_assets() {
        assert_eq!(AssetKind::of("audio/hit.RVESOUND"), AssetKind::Audio);
        assert_eq!(AssetKind::of("audio/hit.wav"), AssetKind::Audio);
        assert_eq!(AssetKind::of("audio/hit.ogg"), AssetKind::Audio);
    }

    #[test]
    fn terrain_assets_are_classified_and_round_trip_by_name() {
        assert_eq!(
            AssetKind::of("terrain/island.RVETERRAIN"),
            AssetKind::Terrain
        );
        assert_eq!(AssetKind::parse("terrain"), Some(AssetKind::Terrain));
        assert_eq!(AssetKind::Terrain.name(), "terrain");
    }
}
