//! Иконки панелей Project и Hierarchy и компонентов Inspector: растеризованы из `IconsPack` при сборке (`build.rs`).

use crate::assets_fs::AssetKind;
use crate::scene_edit::ComponentKind;
use engine_render::{RenderError, Renderer};
use engine_scene::{ColliderShape, SceneObject};
use engine_ui::render::UiBridge;
use std::collections::HashMap;

/// Иконка из `IconsPack`: RGBA8 128×128 с предумноженным цветом (premultiplied), строки сверху вниз.
struct SourceIcon {
    name: &'static str,
    width: u32,
    height: u32,
    rgba: &'static [u8],
}

static SOURCES: &[SourceIcon] = include!(concat!(env!("OUT_DIR"), "/icons_generated.rs"));

/// PNG для системного drag-and-drop; исходники GPU содержат premultiplied RGBA.
pub fn drag_preview_png(name: &str) -> Result<Vec<u8>, String> {
    let source = SOURCES
        .iter()
        .find(|icon| icon.name == name)
        .ok_or_else(|| format!("не найдена иконка {name}"))?;
    const SIZE: u32 = 64;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let index =
                ((y * source.height / SIZE * source.width + x * source.width / SIZE) * 4) as usize;
            let pixel = &source.rgba[index..index + 4];
            let alpha = u32::from(pixel[3]);
            for color in &pixel[..3] {
                rgba.push(
                    (u32::from(*color) * 255 + alpha / 2)
                        .checked_div(alpha)
                        .unwrap_or(0)
                        .min(255) as u8,
                );
            }
            rgba.push(pixel[3]);
        }
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, SIZE, SIZE);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        writer
            .write_image_data(&rgba)
            .map_err(|error| error.to_string())?;
    }
    Ok(bytes)
}

/// Иконка папки в плитке. `.git` и `settings` (без учёта регистра) имеют свои рисунки;
/// остальные папки различаются только наличием содержимого.
pub fn folder_icon(name: &str, has_children: bool) -> &'static str {
    match (name, has_children) {
        (".git", true) => "Folders/folder-git",
        (".git", false) => "Folders/folder-git-empty",
        (_, true) if name.eq_ignore_ascii_case("settings") => "Folders/folder-settings",
        (_, false) if name.eq_ignore_ascii_case("settings") => "Folders/folder-settings-empty",
        (_, true) => "Folders/folder-files",
        (_, false) => "Folders/folder-empty",
    }
}

/// Пиктограмма категории ресурса. Для Other конкретный файл уточняет редактор,
/// не расширяя контракт AssetKind для скриптов/загрузчиков движка.
pub fn file_icon(kind: AssetKind) -> Option<&'static str> {
    Some(match kind {
        AssetKind::Scene => "Folders/scene",
        AssetKind::Prefab => "prefab",
        AssetKind::Ui => "ui-canvas",
        AssetKind::Script => "script",
        AssetKind::Texture => "texture",
        AssetKind::Hdr => "hdr-environment",
        AssetKind::CameraSettings => "camera-settings",
        AssetKind::PostProcess => "post-process-volume",
        AssetKind::Material => "material",
        AssetKind::Shader => "shader",
        AssetKind::ScreenShader => "screen-shader",
        AssetKind::PhysicsMaterial => "physics-material",
        AssetKind::Audio => "audio-file",
        AssetKind::Terrain => "terrain",
        AssetKind::Model => "3d-model",
        AssetKind::Other => return None,
    })
}

/// Один выбор для Project, Inspector и системного drag-and-drop. Размер/наличие
/// файла не опрашивается: список и карточку перетаскивания рисуем каждый кадр.
pub fn project_file_icon(path: &str) -> &'static str {
    // Дерево — модель, но в списке файлов отличается от FBX.
    if crate::assets_fs::is_tree(path) {
        return "tree";
    }
    if let Some(icon) = file_icon(AssetKind::of(path)) {
        return icon;
    }
    if crate::image_convert::is_convertible(path) {
        return "texture";
    }
    if engine_project::SplashMedia::from_path(path) == Some(engine_project::SplashMedia::Video) {
        return "animation-clip";
    }
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    for (extension, icon) in [
        ("rveacoustic", "acoustic-material"),
        ("rveacoustics", "acoustic-probes"),
        ("rvenav", "Folders/scene"),
        ("rvepadpreset", "pad-preset"),
        ("rvetchunk", "terrain"),
        ("rvetfar", "terrain"),
        ("rveterraingen", "terrain"),
        ("rvegeo", "terrain"),
        ("rveprefabs", "prefab"),
        ("rveproject", "project-settings"),
        ("rves", "project-settings"),
        ("cube", "color-lut"),
        ("ttf", "font"),
        ("otf", "font"),
        ("rs", "script"),
    ] {
        if ext.eq_ignore_ascii_case(extension) {
            return icon;
        }
    }
    "file"
}

/// Иконка заголовка Lua- и Rust-скрипта в Inspector.
pub const SCRIPT_ICON: &str = "script";

/// Иконки панели инструментов: Move, Rotate, Scale, Global, Local и Snap.
pub const TOOL_ICONS: [&str; 6] = [
    "move-tool",
    "rotate-tool",
    "scale-tool",
    "world-space",
    "local-space",
    "grid-snap",
];

/// Каждый поддерживаемый компонент Inspector имеет узнаваемую пиктограмму.
pub fn component_icon(kind: ComponentKind) -> &'static str {
    match kind {
        ComponentKind::Transform => "rve-gizmo-cube",
        ComponentKind::Camera => "camera",
        ComponentKind::MeshRenderer => "mesh-renderer",
        ComponentKind::DirectionalLight => "directional-light",
        ComponentKind::Decal => "texture",
        ComponentKind::ReflectionProbe => "hdr-environment",
        ComponentKind::PointLight => "point-light",
        ComponentKind::SpotLight => "spot-light",
        ComponentKind::Projector => "area-light",
        ComponentKind::Collider => "collider",
        ComponentKind::RigidBody => "rigidbody",
        ComponentKind::CharacterController => "character-controller",
        ComponentKind::PlayerController => "pad-preset",
        ComponentKind::NpcController => "navmesh-agent",
        ComponentKind::Vision => "object-visible",
        ComponentKind::Hearing => "audio-listener",
        ComponentKind::Joint => "joint",
        ComponentKind::AudioSource => "audio-component",
        ComponentKind::AudioZone => "audio-zone",
        ComponentKind::AcousticShape => "acoustic-shape",
        ComponentKind::AcousticProbes => "acoustic-probes",
        ComponentKind::Animator => "animation-controller",
        ComponentKind::ParticleEmitter => "particle-system",
        ComponentKind::VolumetricFog => "volumetric-fog",
        ComponentKind::NetworkIdentity => "network-identity",
        ComponentKind::NetworkTransform => "network-transform",
        ComponentKind::UiCanvas => "ui-canvas",
        ComponentKind::Spline => "spline",
        ComponentKind::SplineMesh => "spline-mesh",
        ComponentKind::TrailRenderer => "trail",
        ComponentKind::Terrain => "terrain",
        ComponentKind::LodGroup => "lod-group",
        ComponentKind::Environment => "environment",
    }
}

/// Иконка строки Hierarchy по компонентам объекта. При нескольких компонентах
/// побеждает первый: камера, свет (направленный, точечный, прожектор), Mesh Renderer.
/// Затем выбирается компонент или скрипт, а чистый Transform остаётся пустым объектом.
pub fn object_icon(object: &SceneObject) -> &'static str {
    // Полное деструктурирование: новый компонент SceneObject не скомпилируется,
    // пока не решено, делает ли он объект непустым.
    let SceneObject {
        id: _,
        name: _,
        parent: _,
        active: _,
        tag: _,
        layer: _,
        is_static: _,
        transform: _,
        camera,
        mesh_renderer,
        terrain,
        lod_group,
        directional_light,
        point_light,
        spot_light,
        // Проектор есть только у объекта со spot_light: иконку выбирает свет.
        projector: _,
        environment,
        collider,
        rigid_body,
        player_controller,
        npc_controller,
        vision,
        hearing,
        character_controller,
        joint,
        audio_source,
        audio_zone,
        acoustic_shape,
        acoustic_probes,
        animator,

        particle_emitter,
        volumetric_fog,
        decal,
        reflection_probe,
        network_identity,
        network_transform,
        ui_canvas,
        spline,
        spline_mesh,
        trail_renderer,
        lite_scripts,
        heavy_scripts,
        keep_on_load: _,
    } = object;
    if camera.is_some() {
        return "camera";
    }
    if directional_light.is_some() {
        return "directional-light";
    }
    if decal.is_some() {
        return component_icon(ComponentKind::Decal);
    }
    if reflection_probe.is_some() {
        return component_icon(ComponentKind::ReflectionProbe);
    }
    if point_light.is_some() {
        return "point-light";
    }
    if spot_light.is_some() {
        return "spot-light";
    }
    if mesh_renderer.is_some() {
        return "mesh-cube";
    }
    if let Some(collider) = collider {
        return if collider.trigger {
            "trigger-volume"
        } else {
            match collider.shape {
                ColliderShape::Sphere => "sphere-collider",
                ColliderShape::Capsule => "capsule-collider",
                ColliderShape::Box | ColliderShape::ConvexMesh | ColliderShape::TriangleMesh => {
                    "collider"
                }
            }
        };
    }
    for (present, kind) in [
        (terrain.is_some(), ComponentKind::Terrain),
        (environment.is_some(), ComponentKind::Environment),
        (lod_group.is_some(), ComponentKind::LodGroup),
        (player_controller.is_some(), ComponentKind::PlayerController),
        (npc_controller.is_some(), ComponentKind::NpcController),
        (vision.is_some(), ComponentKind::Vision),
        (hearing.is_some(), ComponentKind::Hearing),
        (rigid_body.is_some(), ComponentKind::RigidBody),
        (
            character_controller.is_some(),
            ComponentKind::CharacterController,
        ),
        (joint.is_some(), ComponentKind::Joint),
        (audio_source.is_some(), ComponentKind::AudioSource),
        (audio_zone.is_some(), ComponentKind::AudioZone),
        (acoustic_shape.is_some(), ComponentKind::AcousticShape),
        (acoustic_probes.is_some(), ComponentKind::AcousticProbes),
        (animator.is_some(), ComponentKind::Animator),
        (particle_emitter.is_some(), ComponentKind::ParticleEmitter),
        (volumetric_fog.is_some(), ComponentKind::VolumetricFog),
        (network_identity.is_some(), ComponentKind::NetworkIdentity),
        (network_transform.is_some(), ComponentKind::NetworkTransform),
        (ui_canvas.is_some(), ComponentKind::UiCanvas),
        (spline_mesh.is_some(), ComponentKind::SplineMesh),
        (spline.is_some(), ComponentKind::Spline),
        (trail_renderer.is_some(), ComponentKind::TrailRenderer),
    ] {
        if present {
            return component_icon(kind);
        }
    }
    if lite_scripts.is_empty() && heavy_scripts.is_empty() {
        "empty-object"
    } else {
        SCRIPT_ICON
    }
}

/// UI-текстуры иконок. Загружаются один раз и живут до конца работы редактора:
/// renderer создаётся вместе с окном, а набор иконок фиксирован сборкой.
#[derive(Default)]
pub struct IconCache {
    textures: HashMap<&'static str, egui::TextureId>,
    loaded: bool,
}

impl IconCache {
    fn button_image(&self, ui: &egui::Ui, name: &str, label: &str) -> Option<egui::Image<'static>> {
        self.get(name).map(|texture| {
            // Рисунок в строке 16pt; не уменьшаем саму область нажатия.
            let side = (ui.spacing().interact_size.y - 4.0).clamp(10.0, 16.0);
            egui::Image::new(egui::load::SizedTexture::new(
                texture,
                egui::Vec2::splat(side),
            ))
            .alt_text(label)
        })
    }

    pub fn button<'a>(&self, ui: &egui::Ui, name: &str, label: &'a str) -> egui::Button<'a> {
        egui::Button::opt_image_and_text(self.button_image(ui, name, label), Some(label.into()))
    }

    /// Для компактной навигации и транспорта: прежняя текстовая кнопка доступна
    /// до загрузки текстур. Смысл передаётся также подсказке и accessibility API.
    pub fn compact(
        &self,
        ui: &mut egui::Ui,
        name: &str,
        fallback: &str,
        label: &str,
        enabled: bool,
        selected: Option<bool>,
    ) -> egui::Response {
        let mut button = match self.button_image(ui, name, label) {
            Some(image) => {
                egui::Button::image(image).min_size(egui::Vec2::splat(ui.spacing().interact_size.y))
            }
            None => egui::Button::new(fallback),
        };
        if let Some(selected) = selected {
            button = button.selected(selected);
        }
        let response = ui.add_enabled(enabled, button);
        response.widget_info(|| match selected {
            Some(selected) => egui::WidgetInfo::selected(
                egui::WidgetType::Button,
                response.enabled(),
                selected,
                label,
            ),
            None => egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label),
        });
        response.on_hover_text(label)
    }

    /// Тест ручного ввода с теми же RGBA, что в renderer; handle удерживает текстуру
    /// до последнего кадра теста. Производственная загрузка остаётся в UiBridge.
    #[cfg(test)]
    pub(crate) fn load_test_texture(
        &mut self,
        ctx: &egui::Context,
        name: &'static str,
    ) -> egui::TextureHandle {
        let source = SOURCES.iter().find(|icon| icon.name == name).unwrap();
        let handle = ctx.load_texture(
            name,
            egui::ColorImage::from_rgba_premultiplied(
                [source.width as usize, source.height as usize],
                source.rgba,
            ),
            egui::TextureOptions::LINEAR,
        );
        self.textures.insert(name, handle.id());
        handle
    }

    /// Загружает все иконки в GPU при первом вызове; вызывается до построения UI.
    pub fn upload(
        &mut self,
        renderer: &mut Renderer,
        bridge: &mut UiBridge,
    ) -> Result<(), RenderError> {
        if self.loaded {
            return Ok(());
        }
        for icon in SOURCES {
            let texture = renderer.create_ui_texture(icon.width, icon.height, icon.rgba)?;
            self.textures
                .insert(icon.name, bridge.register_texture(texture));
        }
        self.loaded = true;
        Ok(())
    }

    /// Текстура иконки по имени из `IconsPack` без расширения; до загрузки — `None`.
    pub fn get(&self, name: &str) -> Option<egui::TextureId> {
        self.textures.get(name).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::default_light;
    use engine_files::VirtualPath;
    use engine_scene::MeshRenderer;
    use std::path::Path;

    #[test]
    fn native_drag_icons_are_visible_rgba_pngs_with_transparent_backgrounds() {
        for name in ["file", "Folders/folder-files", "material"] {
            let bytes = drag_preview_png(name).unwrap();
            let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut rgba).unwrap();
            assert_eq!(
                (info.width, info.height, info.color_type),
                (64, 64, png::ColorType::Rgba)
            );
            assert!(rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 0));
            assert!(rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 255));
        }
        assert!(drag_preview_png("not-an-icon").is_err());
    }

    fn mesh_renderer() -> MeshRenderer {
        MeshRenderer {
            model: VirtualPath::parse("/models/cube.fbx").unwrap(),
            texture: None,
            material: None,
            materials: Vec::new(),
        }
    }

    #[test]
    fn folder_icon_follows_git_settings_and_content_rules() {
        assert_eq!(folder_icon(".git", true), "Folders/folder-git");
        assert_eq!(folder_icon(".git", false), "Folders/folder-git-empty");
        for name in ["settings", "Settings", "SETTINGS"] {
            assert_eq!(folder_icon(name, true), "Folders/folder-settings");
            assert_eq!(folder_icon(name, false), "Folders/folder-settings-empty");
        }
        assert_eq!(folder_icon("Models", true), "Folders/folder-files");
        assert_eq!(folder_icon("Models", false), "Folders/folder-empty");
        assert_eq!(folder_icon("git", true), "Folders/folder-files");
    }

    #[test]
    fn every_folder_icon_choice_is_in_the_generated_list() {
        for name in [".git", "settings", "Models"] {
            for has_children in [true, false] {
                let icon = folder_icon(name, has_children);
                assert!(SOURCES.iter().any(|source| source.name == icon), "{icon}");
            }
        }
    }

    #[test]
    fn every_project_mapping_uses_an_embedded_icon_and_keeps_the_generic_fallback() {
        for (path, icon) in [
            ("a.rvescene", "Folders/scene"),
            ("a.rveprefab", "prefab"),
            ("a.rveui", "ui-canvas"),
            ("a.PnG", "texture"),
            ("source.EXR", "texture"),
            ("source.jpg", "texture"),
            ("source.tif", "texture"),
            ("splash.MOV", "animation-clip"),
            ("splash.M4V", "animation-clip"),
            ("splash.mp4", "animation-clip"),
            ("splash.webm", "file"),
            ("a.HDR", "hdr-environment"),
            ("a.FBX", "3d-model"),
            ("a.RVETREE", "tree"),
            ("a.lua", "script"),
            ("a.RS", "script"),
            ("a.rveterrain", "terrain"),
            ("a.rvetchunk", "terrain"),
            ("a.rvetfar", "terrain"),
            ("a.camerasettings", "camera-settings"),
            ("a.postprocess", "post-process-volume"),
            ("a.GLSL", "screen-shader"),
            ("a.rvephysmat", "physics-material"),
            ("a.RVEMAT", "material"),
            ("a.rveshader", "shader"),
            ("a.wav", "audio-file"),
            ("a.ogg", "audio-file"),
            ("a.rvesound", "audio-file"),
            ("a.RVEACOUSTIC", "acoustic-material"),
            ("a.rveacoustics", "acoustic-probes"),
            ("a.rvenav", "Folders/scene"),
            ("a.rvepadpreset", "pad-preset"),
            ("a.cube", "color-lut"),
            ("a.ttf", "font"),
            ("a.otf", "font"),
            ("a.rveproject", "project-settings"),
            ("a.rves", "project-settings"),
            ("a.rveprefabs", "prefab"),
            ("jpg.folder/untyped", "file"),
            ("unknown.zz", "file"),
            ("no-extension", "file"),
        ] {
            assert_eq!(project_file_icon(path), icon, "{path}");
            assert!(SOURCES.iter().any(|s| s.name == icon), "{icon}");
        }
    }

    #[test]
    fn every_tool_and_inspector_component_has_a_registered_icon() {
        use ComponentKind::*;
        let all = [
            Transform,
            Terrain,
            Camera,
            MeshRenderer,
            LodGroup,
            DirectionalLight,
            Decal,
            ReflectionProbe,
            PointLight,
            SpotLight,
            Projector,
            Environment,
            Collider,
            RigidBody,
            PlayerController,
            NpcController,
            Vision,
            Hearing,
            CharacterController,
            Joint,
            AudioSource,
            AudioZone,
            AcousticShape,
            AcousticProbes,
            Animator,
            ParticleEmitter,
            VolumetricFog,
            NetworkIdentity,
            NetworkTransform,
            UiCanvas,
            Spline,
            SplineMesh,
            TrailRenderer,
        ];
        let mut component_names = std::collections::HashSet::new();
        for kind in all {
            let icon = component_icon(kind);
            assert!(
                component_names.insert(icon),
                "ambiguous component: {kind:?}"
            );
            assert!(SOURCES.iter().any(|s| s.name == icon), "{icon}");
        }
        for icon in TOOL_ICONS.into_iter().chain([
            "nav-up",
            "nav-back",
            "nav-forward",
            "bake-acoustics",
            "play",
            "pause",
            "stop",
            "copy",
            "clear",
            "pin",
            SCRIPT_ICON,
        ]) {
            assert!(SOURCES.iter().any(|s| s.name == icon), "{icon}");
        }
    }

    #[test]
    fn only_transform_objects_get_the_empty_object_icon() {
        let empty = SceneObject {
            id: "empty".to_owned(),
            name: Some("Empty".to_owned()),
            parent: Some("root".to_owned()),
            ..SceneObject::default()
        };
        assert_eq!(object_icon(&empty), "empty-object");
        assert!(SOURCES.iter().any(|source| source.name == "empty-object"));
        let with_collider = SceneObject {
            collider: Some(Default::default()),
            ..empty.clone()
        };
        assert_eq!(object_icon(&with_collider), "collider");
        let with_audio = SceneObject {
            audio_source: Some(engine_scene::AudioSourceComponent::with_clip(
                VirtualPath::parse("/audio/jump.wav").unwrap(),
            )),
            ..empty.clone()
        };
        assert_eq!(object_icon(&with_audio), "audio-component");
        let with_zone = SceneObject {
            audio_zone: Some(engine_scene::AudioZoneComponent::default()),
            ..empty.clone()
        };
        assert_eq!(object_icon(&with_zone), "audio-zone");
        let with_ui = SceneObject {
            ui_canvas: Some(engine_scene::UiCanvasComponent {
                document: VirtualPath::parse("/ui/hud.rveui").unwrap(),
                visible: true,
                layer: None,
            }),
            ..empty.clone()
        };
        assert_eq!(object_icon(&with_ui), "ui-canvas");
        let with_script = SceneObject {
            lite_scripts: vec![engine_scene::LiteScript {
                path: VirtualPath::parse("/scripts/spin.lua").unwrap(),
                params: Default::default(),
                enabled: true,
            }],
            ..empty
        };
        assert_eq!(object_icon(&with_script), "script");
    }

    #[test]
    fn object_icon_prefers_camera_then_lights_then_mesh() {
        let mut object = SceneObject::default();
        assert_eq!(object_icon(&object), "empty-object");
        object.mesh_renderer = Some(mesh_renderer());
        assert_eq!(object_icon(&object), "mesh-cube");
        object.spot_light = Some(Default::default());
        assert_eq!(object_icon(&object), "spot-light");
        object.point_light = Some(Default::default());
        assert_eq!(object_icon(&object), "point-light");
        object.directional_light = Some(default_light());
        assert_eq!(object_icon(&object), "directional-light");
        object.camera = Some(Default::default());
        assert_eq!(object_icon(&object), "camera");
    }

    #[test]
    fn collider_variants_and_trigger_are_recognizable_in_hierarchy() {
        for (shape, trigger, expected) in [
            (ColliderShape::Box, false, "collider"),
            (ColliderShape::Sphere, false, "sphere-collider"),
            (ColliderShape::Capsule, false, "capsule-collider"),
            (ColliderShape::Sphere, true, "trigger-volume"),
        ] {
            let object = SceneObject {
                collider: Some(engine_scene::ColliderComponent {
                    shape,
                    trigger,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(object_icon(&object), expected);
            assert!(SOURCES.iter().any(|s| s.name == expected));
        }
    }

    #[test]
    fn generated_list_contains_every_folder_svg_as_premultiplied_rgba() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../IconsPack/Folders");
        let mut expected = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "svg"))
            .map(|path| format!("Folders/{}", path.file_stem().unwrap().to_string_lossy()))
            .collect::<Vec<_>>();
        expected.sort();
        let mut names = SOURCES
            .iter()
            .map(|source| source.name)
            .filter(|name| name.starts_with("Folders/"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, expected);

        for source in SOURCES {
            assert_eq!(
                source.rgba.len(),
                (source.width * source.height * 4) as usize
            );
            let (pixels, _) = source.rgba.as_chunks::<4>();
            assert!(
                pixels
                    .iter()
                    .all(|pixel| pixel[..3].iter().all(|channel| *channel <= pixel[3])),
                "{}: цвет больше альфы, premultiplied нарушен",
                source.name
            );
            assert!(
                pixels.iter().any(|pixel| pixel[3] > 0),
                "{}: изображение полностью прозрачно",
                source.name
            );
        }
    }
}
