//! Parsed material and surface-shader assets used by Inspector and viewport rendering.

use crate::asset_watch::AssetChanges;
use crate::assets_fs::{AssetEntry, AssetKind};
use crate::project::OpenProject;
use engine_render::{
    ShaderCompileError, SurfaceLighting, SurfaceProperty, SurfacePropertyKind, SurfaceShaderSource,
    SurfaceTextureFallback, TextureColorSpace,
};
use engine_scene::{
    MaterialAsset, ShaderAsset, ShaderColorSpace, ShaderLighting, ShaderPropertyDefault,
    ShaderPropertyKind, TextureFallback,
};
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
struct MaterialHistory {
    undo: Vec<MaterialAsset>,
    redo: Vec<MaterialAsset>,
}

impl MaterialHistory {
    fn push(stack: &mut Vec<MaterialAsset>, value: MaterialAsset) {
        if stack.len() >= 32 {
            stack.remove(0);
        }
        stack.push(value);
    }
}

#[derive(Clone, Debug)]
pub struct CachedMaterial {
    pub asset: Option<MaterialAsset>,
    /// In-memory edits are rendered immediately and persisted when the UI commits the edit.
    pub draft: Option<MaterialAsset>,
    pub revision: u64,
    pub error: Option<String>,
    history: MaterialHistory,
}

impl CachedMaterial {
    pub fn effective_asset(&self) -> Option<&MaterialAsset> {
        self.draft.as_ref().or(self.asset.as_ref())
    }
}

#[derive(Clone, Debug)]
pub struct CachedShader {
    pub asset: Option<ShaderAsset>,
    pub source: Option<String>,
    pub revision: u64,
    pub error: Option<String>,
    /// Результат компиляции последней разобранной версии; пересчитывается только при смене `revision`.
    pub compile: Option<Result<(), ShaderCompileError>>,
}

/// Project asset cache. A failed external edit records its error while keeping the last valid
/// parsed version available to the renderer.
#[derive(Default)]
pub struct MaterialLibrary {
    materials: HashMap<String, CachedMaterial>,
    shaders: HashMap<String, CachedShader>,
    pub(crate) next_revision: u64,
}

impl MaterialLibrary {
    pub fn remap_paths(&mut self, remap: &crate::asset_refs::PathRemap) {
        self.materials = std::mem::take(&mut self.materials)
            .into_iter()
            .map(|(path, mut entry)| {
                for material in [entry.asset.as_mut(), entry.draft.as_mut()]
                    .into_iter()
                    .flatten()
                    .chain(entry.history.undo.iter_mut())
                    .chain(entry.history.redo.iter_mut())
                {
                    if let Some(shader) = &mut material.shader
                        && let Some(path) =
                            remap.map_asset_path(shader.as_str().trim_start_matches('/'))
                        && let Ok(mapped) = engine_files::VirtualPath::parse(&path)
                    {
                        *shader = mapped;
                    }
                    for property in material.properties.values_mut() {
                        if let toml::Value::String(path) = property {
                            let mapped = if path.starts_with('/') {
                                remap.map(path)
                            } else {
                                remap.map_asset_path(path)
                            };
                            if let Some(mapped) = mapped {
                                *path = mapped;
                            }
                        }
                    }
                }
                (remap.map_asset_path(&path).unwrap_or(path), entry)
            })
            .collect();
    }

    pub fn refresh_all(&mut self, project: &OpenProject, entries: &[AssetEntry]) {
        let mut materials = Vec::new();
        let mut shaders = Vec::new();
        collect(entries, &mut materials, &mut shaders);
        self.materials.retain(|path, _| materials.contains(path));
        self.shaders.retain(|path, _| shaders.contains(path));
        for path in materials {
            self.reload_material(project, &path);
        }
        for path in shaders {
            self.reload_shader(project, &path);
        }
    }

    pub fn refresh_changed(&mut self, project: &OpenProject, changes: &AssetChanges) {
        if changes.rescan {
            return;
        }
        for path in changes.material_paths() {
            self.reload_material(project, path.as_str());
        }
        for path in changes.shader_paths() {
            self.reload_shader(project, path.as_str());
        }
        for path in &changes.directory_paths {
            for asset in self.materials.keys().cloned().collect::<Vec<_>>() {
                if asset.starts_with(path.as_str()) {
                    self.reload_material(project, &asset);
                }
            }
            for asset in self.shaders.keys().cloned().collect::<Vec<_>>() {
                if asset.starts_with(path.as_str()) {
                    self.reload_shader(project, &asset);
                }
            }
        }
    }

    pub fn material(&self, path: &str) -> Option<&CachedMaterial> {
        self.materials.get(path)
    }

    pub fn decal_material(
        &self,
        path: &str,
    ) -> Result<engine_scene::ResolvedMaterialAsset, String> {
        let cached = self
            .material(path)
            .ok_or_else(|| format!("{path}: материал отсутствует"))?;
        if cached.draft.is_none()
            && let Some(error) = &cached.error
        {
            return Err(error.clone());
        }
        cached
            .effective_asset()
            .ok_or_else(|| format!("{path}: нет данных материала"))?
            .resolve_decal()
    }

    pub fn decal_paths(&self) -> Vec<engine_files::VirtualPath> {
        let mut paths: Vec<_> = self
            .materials
            .keys()
            .filter(|path| self.decal_material(path).is_ok())
            .filter_map(|path| engine_files::VirtualPath::parse(path).ok())
            .collect();
        paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        paths
    }

    pub fn shader(&self, path: &str) -> Option<&CachedShader> {
        self.shaders.get(path)
    }

    pub fn shader_paths(&self) -> impl Iterator<Item = &str> {
        self.shaders.keys().map(String::as_str)
    }

    pub fn shader_source(&self, path: &str) -> Option<SurfaceShaderSource> {
        let shader = self.shaders.get(path)?.asset.as_ref()?;
        Some(surface_source(shader))
    }

    /// Applies an editor draft to the live material cache without writing the asset yet.
    pub fn set_material_draft(&mut self, path: &str, draft: MaterialAsset) {
        let Some(entry) = self.materials.get_mut(path) else {
            return;
        };
        if entry.effective_asset() == Some(&draft) {
            return;
        }
        self.next_revision = self
            .next_revision
            .max(entry.revision)
            .wrapping_add(1)
            .max(1);
        entry.revision = self.next_revision;
        entry.draft = Some(draft);
    }

    pub fn history_value(&self, path: &str, redo: bool) -> Option<&MaterialAsset> {
        let entry = self.materials.get(path)?;
        if redo {
            entry.history.redo.last()
        } else {
            entry.history.undo.last()
        }
    }

    pub fn accept_history(&mut self, path: &str, asset: MaterialAsset, redo: bool) {
        let Some(entry) = self.materials.get_mut(path) else {
            return;
        };
        if let Some(old) = entry.asset.take() {
            if redo {
                entry.history.redo.pop();
                MaterialHistory::push(&mut entry.history.undo, old);
            } else {
                entry.history.undo.pop();
                MaterialHistory::push(&mut entry.history.redo, old);
            }
        }
        self.next_revision = self
            .next_revision
            .max(entry.revision)
            .wrapping_add(1)
            .max(1);
        entry.revision = self.next_revision;
        entry.asset = Some(asset);
        entry.draft = None;
        entry.error = None;
    }

    /// Marks an atomically written material as committed and clears its in-memory draft.
    pub fn mark_material_saved(&mut self, path: &str, asset: MaterialAsset) {
        let Some(entry) = self.materials.get_mut(path) else {
            return;
        };
        if entry.asset.as_ref() != Some(&asset) || entry.draft.is_some() || entry.error.is_some() {
            self.next_revision = self
                .next_revision
                .max(entry.revision)
                .wrapping_add(1)
                .max(1);
            entry.revision = self.next_revision;
        }
        if let Some(old) = entry.asset.replace(asset.clone())
            && old != asset
        {
            MaterialHistory::push(&mut entry.history.undo, old);
            entry.history.redo.clear();
        }
        entry.draft = None;
        entry.error = None;
    }

    fn reload_material(&mut self, project: &OpenProject, path: &str) {
        let source = project.read_text(path);
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        let revision = self.next_revision;
        let entry = self
            .materials
            .entry(path.to_owned())
            .or_insert(CachedMaterial {
                asset: None,
                draft: None,
                revision,
                error: None,
                history: MaterialHistory::default(),
            });
        match source.and_then(|source| {
            MaterialAsset::parse(path, &source)
                .map(|asset| (source, asset))
                .map_err(|error| error.to_string())
        }) {
            Ok((_, asset)) => {
                let source_changed = entry.asset.as_ref() != Some(&asset) || entry.error.is_some();
                if source_changed {
                    entry.revision = revision;
                    entry.draft = None;
                    entry.history = MaterialHistory::default();
                } else if entry.draft.as_ref() == Some(&asset) {
                    entry.draft = None;
                }
                entry.asset = Some(asset);
                entry.error = None;
            }
            Err(error) => entry.error = Some(error),
        }
    }

    fn reload_shader(&mut self, project: &OpenProject, path: &str) {
        let source = project.read_text(path);
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        let revision = self.next_revision;
        let entry = self.shaders.entry(path.to_owned()).or_insert(CachedShader {
            asset: None,
            source: None,
            revision,
            error: None,
            compile: None,
        });
        match source.and_then(|source| {
            ShaderAsset::parse(path, &source)
                .map(|asset| (source, asset))
                .map_err(|error| error.to_string())
        }) {
            Ok((source, asset)) => {
                if entry.source.as_deref() != Some(&source) || entry.error.is_some() {
                    entry.revision = revision;
                    entry.compile = Some(
                        engine_render::compile_surface_shader(&surface_source(&asset)).map(|_| ()),
                    );
                }
                entry.source = Some(source);
                entry.asset = Some(asset);
                entry.error = None;
            }
            Err(error) => entry.error = Some(error),
        }
    }
}

pub fn surface_source(shader: &ShaderAsset) -> SurfaceShaderSource {
    let schema = shader.layout();
    SurfaceShaderSource {
        lighting: match shader.lighting {
            ShaderLighting::Lit => SurfaceLighting::Lit,
            ShaderLighting::Unlit => SurfaceLighting::Unlit,
        },
        properties: schema
            .properties
            .into_iter()
            .map(|layout| {
                let property = layout.property;
                SurfaceProperty {
                    name: property.name,
                    kind: match property.kind {
                        ShaderPropertyKind::Float => SurfacePropertyKind::Float,
                        ShaderPropertyKind::Vec2 => SurfacePropertyKind::Vec2,
                        ShaderPropertyKind::Vec3 => SurfacePropertyKind::Vec3,
                        ShaderPropertyKind::Vec4 => SurfacePropertyKind::Vec4,
                        ShaderPropertyKind::Color => SurfacePropertyKind::Color,
                        ShaderPropertyKind::Texture => SurfacePropertyKind::Texture,
                    },
                    slot: layout.slot,
                    color_space: property.color_space.map(|space| match space {
                        ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                        ShaderColorSpace::Linear => TextureColorSpace::Linear,
                    }),
                    fallback: match property.fallback.unwrap_or_default() {
                        TextureFallback::White => SurfaceTextureFallback::White,
                        TextureFallback::Black => SurfaceTextureFallback::Black,
                        TextureFallback::Normal => SurfaceTextureFallback::Normal,
                    },
                }
            })
            .collect(),
        code: shader.code.clone(),
    }
}

pub fn shader_schema(shader: Option<&ShaderAsset>) -> engine_scene::ShaderSchema {
    shader.map_or_else(engine_scene::ShaderSchema::lit, ShaderAsset::layout)
}

pub fn material_to_toml_value(property: &engine_scene::ShaderProperty) -> Option<toml::Value> {
    match &property.default {
        ShaderPropertyDefault::Numeric(values) if values.len() == 1 => {
            Some(toml::Value::Float(f64::from(values[0])))
        }
        ShaderPropertyDefault::Numeric(values) => Some(toml::Value::Array(
            values
                .iter()
                .map(|value| toml::Value::Float(f64::from(*value)))
                .collect(),
        )),
        ShaderPropertyDefault::Texture(path) => path
            .as_ref()
            .map(|path| toml::Value::String(path.as_str().to_owned())),
    }
}

fn collect(entries: &[AssetEntry], materials: &mut Vec<String>, shaders: &mut Vec<String>) {
    for entry in entries {
        if entry.is_dir {
            collect(&entry.children, materials, shaders);
        } else {
            match AssetKind::of(&entry.path) {
                AssetKind::Material => materials.push(entry.path.clone()),
                AssetKind::Shader => shaders.push(entry.path.clone()),
                _ => {}
            }
        }
    }
}

/// Sorts material and shader paths for stable inspector choices.
pub fn sorted_paths(paths: impl Iterator<Item = String>) -> Vec<String> {
    let mut paths = paths.collect::<Vec<_>>();
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsed_surface_source_uses_schema_slots_and_property_types() {
        let shader =
            ShaderAsset::parse("surface.rveshader", &ShaderAsset::template("Surface")).unwrap();
        let source = surface_source(&shader);
        assert_eq!(source.lighting, SurfaceLighting::Lit);
        assert_eq!(source.properties[0].name, "tint");
        assert_eq!(source.properties[0].slot, 0);
        assert_eq!(source.properties[0].kind, SurfacePropertyKind::Color);
        assert_eq!(source.properties[1].kind, SurfacePropertyKind::Texture);
    }

    #[test]
    fn decal_picker_excludes_custom_shaders_and_failed_reloads() {
        let mut library = MaterialLibrary::default();
        for path in ["z.rvemat", "a.rvemat", "custom.rvemat", "broken.rvemat"] {
            library.materials.insert(
                path.to_owned(),
                CachedMaterial {
                    asset: Some(MaterialAsset::default()),
                    draft: None,
                    revision: 1,
                    error: (path == "broken.rvemat").then(|| "broken".to_owned()),
                    history: MaterialHistory::default(),
                },
            );
        }
        library.set_material_draft(
            "custom.rvemat",
            MaterialAsset {
                shader: Some(engine_files::VirtualPath::parse("custom.rveshader").unwrap()),
                ..MaterialAsset::default()
            },
        );
        let paths = library.decal_paths();
        assert_eq!(
            paths.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
            ["a.rvemat", "z.rvemat"]
        );
        assert!(library.decal_material("missing.rvemat").is_err());
    }

    #[test]
    fn material_draft_updates_revision_and_committing_clears_it() {
        let committed = MaterialAsset::default();
        let mut library = MaterialLibrary::default();
        library.materials.insert(
            "materials/test.rvemat".to_owned(),
            CachedMaterial {
                asset: Some(committed.clone()),
                draft: None,
                revision: 1,
                error: None,
                history: MaterialHistory::default(),
            },
        );
        let mut draft = committed.clone();
        draft.double_sided = true;
        library.set_material_draft("materials/test.rvemat", draft.clone());
        let cached = library.material("materials/test.rvemat").unwrap();
        assert!(cached.revision > 1);
        assert_eq!(cached.effective_asset(), Some(&draft));
        assert_eq!(cached.asset.as_ref(), Some(&committed));

        library.mark_material_saved("materials/test.rvemat", draft.clone());
        let cached = library.material("materials/test.rvemat").unwrap();
        assert_eq!(cached.effective_asset(), Some(&draft));
        assert!(cached.draft.is_none());
        assert_eq!(cached.asset.as_ref(), Some(&draft));
    }

    #[test]
    fn compile_status_is_recorded_on_reload_and_kept_for_unchanged_source() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-editor-compile-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let assets = root.join("Assets");
        std::fs::create_dir_all(assets.join("shaders")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n",
        )
        .unwrap();
        let shader_path = assets.join("shaders/broken.rveshader");
        std::fs::write(
            &shader_path,
            "[shader]\nlighting = \"lit\"\n---\nvoid surface(inout Surface s) { s.albedo = vec3(;\n}\n",
        )
        .unwrap();
        let project = OpenProject::open(&root).unwrap();
        let mut library = MaterialLibrary::default();
        let path = "shaders/broken.rveshader";
        library.reload_shader(&project, path);
        let cached = library.shader(path).unwrap();
        assert!(
            matches!(cached.compile, Some(Err(_))),
            "{:?}",
            cached.compile
        );
        let revision = cached.revision;

        library.reload_shader(&project, path);
        let cached = library.shader(path).unwrap();
        assert_eq!(cached.revision, revision);
        assert!(matches!(cached.compile, Some(Err(_))));

        std::fs::write(&shader_path, ShaderAsset::template("Fixed")).unwrap();
        library.reload_shader(&project, path);
        let cached = library.shader(path).unwrap();
        assert!(cached.revision > revision);
        assert_eq!(cached.compile, Some(Ok(())));
        drop(project);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_shader_reload_keeps_the_last_valid_asset() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-editor-materials-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let assets = root.join("Assets");
        std::fs::create_dir_all(assets.join("shaders")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n",
        )
        .unwrap();
        let shader_path = assets.join("shaders/surface.rveshader");
        std::fs::write(&shader_path, ShaderAsset::template("Surface")).unwrap();
        let project = OpenProject::open(&root).unwrap();
        let mut library = MaterialLibrary::default();
        library.reload_shader(&project, "shaders/surface.rveshader");
        let cached = library.shader("shaders/surface.rveshader").unwrap();
        let valid_asset = cached.asset.clone().unwrap();
        let revision = cached.revision;

        std::fs::write(&shader_path, "[shader]\nlighting = \"invalid\"\n---\n").unwrap();
        library.reload_shader(&project, "shaders/surface.rveshader");
        let cached = library.shader("shaders/surface.rveshader").unwrap();
        assert_eq!(cached.asset.as_ref(), Some(&valid_asset));
        assert_eq!(cached.revision, revision);
        assert!(cached.error.is_some());
        drop(project);
        std::fs::remove_dir_all(root).unwrap();
    }
}
