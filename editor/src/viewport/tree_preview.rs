//! Viewport окна Tree Generator: дерево на земле под солнцем, на небе и на ветру.

use super::render::{GpuModel, destroy_model, is_resource_error, upload_model};
use crate::tree_edit::TreePreview;
use engine_render::terrain_foliage::Wind;
use engine_render::{
    DebugView, DirectionalLight, DrawCommand, EnvironmentId, EnvironmentSource, Frame, FrameCamera,
    FrameEnvironment, Material, MaterialId, MeshId, ProceduralSky, RenderError, Renderer,
    SHADOW_MAP_RESOLUTION, TextureId, Vertex, ViewSettings, ViewportId,
};
use engine_scene::ShadowSettings;
use engine_scene::camera::Camera;
use engine_scene::light::cascade_view_projections;
use glam::{Mat3, Mat4, Vec3};
use std::collections::HashMap;

const SUN_DIRECTION: Vec3 = Vec3::new(0.55, -0.75, -0.45);
const SUN_COLOR: [f32; 3] = [3.0, 2.85, 2.55];
const SKY_INTENSITY: f32 = 0.8;
const FIELD_OF_VIEW: f32 = 0.7;
/// Половина стороны земли: край теряется у горизонта.
const GROUND_HALF_SIZE: f32 = 400.0;
/// Сторона одной плитки земли, метры: по ней виден размер дерева.
const GROUND_TILE: f32 = 1.0;
/// Во сколько раз дерево должно вырасти или уменьшиться, чтобы камера сама навелась заново.
const REFIT_RATIO: f32 = 1.3;

/// GPU-ресурсы окна; существуют, только пока оно видно.
#[derive(Default)]
pub struct TreePreviewRenderer {
    leaves: engine_scene_render::leaves::LeafFall,
    pub viewport: Option<ViewportId>,
    /// Модель и её `TreePreview::revision`.
    model: Option<(u64, GpuModel)>,
    /// Модель этой ревизии не загрузилась: попытка не повторяется каждый кадр.
    failed: Option<u64>,
    ground: Option<(MeshId, TextureId, MaterialId)>,
    environment: Option<EnvironmentId>,
    /// Центр и радиус дерева, на которые наведена камера.
    framing: Option<(Vec3, f32)>,
}

/// Кадр превью; владеет данными, на которые ссылается [`Frame`].
pub struct TreePreviewFrame {
    camera: Camera,
    size: [u32; 2],
    draws: Vec<DrawCommand>,
    cascades: Vec<[[f32; 4]; 4]>,
    environment: EnvironmentId,
    wind: Wind,
}

impl TreePreviewRenderer {
    pub fn ensure_viewport(&mut self, renderer: &mut Renderer) -> Result<ViewportId, RenderError> {
        if let Some(viewport) = self.viewport {
            return Ok(viewport);
        }
        let viewport = renderer.create_viewport(1, 1)?;
        self.viewport = Some(viewport);
        Ok(viewport)
    }

    pub fn release(&mut self, renderer: &mut Renderer) -> Result<(), RenderError> {
        if let Some((_, model)) = self.model.take() {
            destroy_model(renderer, model)?;
        }
        if let Some((mesh, texture, material)) = self.ground.take() {
            renderer.destroy_mesh(mesh)?;
            renderer.destroy_material(material)?;
            renderer.destroy_texture(texture)?;
        }
        if let Some(environment) = self.environment.take() {
            renderer.destroy_environment(environment)?;
        }
        if let Some(viewport) = self.viewport.take() {
            renderer.free_viewport(viewport)?;
        }
        self.leaves = Default::default();
        self.failed = None;
        Ok(())
    }

    /// Загружает новую модель взамен прошлой и готовит кадр. `None` — рисовать нечего.
    pub fn prepare(
        &mut self,
        renderer: &mut Renderer,
        preview: &mut TreePreview,
        time: f64,
    ) -> Result<Option<TreePreviewFrame>, RenderError> {
        let size = preview.view.size;
        let (Some(viewport), true) = (
            self.viewport,
            preview.view.visible && size[0] > 0 && size[1] > 0,
        ) else {
            return Ok(None);
        };
        self.sync_model(renderer, preview)?;
        let Some((_, model)) = &self.model else {
            return Ok(None);
        };
        let Some((min, max)) = model.bounds else {
            return Ok(None);
        };
        let bounds = bounding_sphere(min, max);
        let stale = self.framing.is_none_or(|(_, radius)| {
            !(radius / REFIT_RATIO..=radius * REFIT_RATIO).contains(&bounds.1)
        });
        // Пока собирается новое дерево, наводиться рано: границы ещё прошлые.
        if preview.fit && !preview.is_building() {
            preview.fit = false;
            preview.zoom = 1.0;
            self.framing = Some(bounds);
        } else if stale {
            self.framing = Some(bounds);
        }
        let (center, radius) = self.framing.unwrap_or(bounds);
        let camera = orbit_camera(center, radius, preview.yaw, preview.pitch, preview.zoom);
        let distance = camera.position.distance(center);
        let mut draws = model
            .meshes
            .iter()
            .map(|(mesh, _, material)| draw(*mesh, *material, true))
            .collect::<Vec<_>>();
        let (ground, _, material) = self.ensure_ground(renderer)?;
        draws.push(draw(ground, material, false));
        let environment = self.ensure_environment(renderer)?;
        renderer.resize_viewport(viewport, size[0], size[1])?;
        let wind = Wind {
            direction: 90.0,
            strength: if preview.wind {
                preview.wind_strength
            } else {
                0.0
            },
            gust_strength: 0.35,
            gust_frequency: 0.2,
        };
        let ground = [engine_scene_render::leaves::Obstacle::ground()];
        let leaves = self.leaves.update(
            renderer,
            &draws,
            &[],
            engine_scene::ViewOrigin::Absolute,
            Vec3::ZERO,
            time,
            wind,
            || &ground,
        );
        draws.extend(leaves);
        Ok(Some(TreePreviewFrame {
            camera,
            size,
            draws,
            cascades: cascade_view_projections(
                camera,
                engine_scene::ViewOrigin::Absolute,
                size[0] as f32 / size[1] as f32,
                SUN_DIRECTION,
                ShadowSettings {
                    distance: distance + radius * 4.0,
                    cascades: 3,
                },
                SHADOW_MAP_RESOLUTION,
            )
            .into_iter()
            .map(|matrix| matrix.to_cols_array_2d())
            .collect(),
            environment,
            wind,
        }))
    }

    fn sync_model(
        &mut self,
        renderer: &mut Renderer,
        preview: &mut TreePreview,
    ) -> Result<(), RenderError> {
        let revision = preview.revision;
        if self.failed == Some(revision)
            || self
                .model
                .as_ref()
                .is_some_and(|(loaded, _)| *loaded == revision)
        {
            return Ok(());
        }
        let uploaded = match &preview.built {
            Some(built) => match upload_model(renderer, &built.model, &HashMap::new()) {
                Ok(model) => Some((revision, model)),
                // Ошибка данных относится к этому дереву, остальные — к самому renderer.
                Err(error) if is_resource_error(&error) => {
                    self.failed = Some(revision);
                    preview.error = Some(error.to_string());
                    return Ok(());
                }
                Err(error) => return Err(error),
            },
            None => None,
        };
        if let Some((_, old)) = std::mem::replace(&mut self.model, uploaded) {
            destroy_model(renderer, old)?;
        }
        Ok(())
    }

    fn ensure_ground(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<(MeshId, TextureId, MaterialId), RenderError> {
        if let Some(ground) = self.ground {
            return Ok(ground);
        }
        let side = GROUND_HALF_SIZE;
        let vertices =
            [[-side, -side], [side, -side], [side, side], [-side, side]].map(|[x, z]| Vertex {
                position: [x, 0.0, z],
                normal: [0.0, 1.0, 0.0],
                uv: [x / (GROUND_TILE * 2.0), z / (GROUND_TILE * 2.0)],
                color: [1.0; 3],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
        let mesh = renderer.create_mesh(&vertices, &[0, 2, 1, 0, 3, 2])?;
        let texture = renderer
            .create_texture(GROUND_TEXELS, GROUND_TEXELS, &ground_texture())
            .inspect_err(|_| {
                let _ = renderer.destroy_mesh(mesh);
            })?;
        let material = renderer
            .create_material(&Material {
                roughness: 0.95,
                base_color_texture: Some(texture),
                ..Material::default()
            })
            .inspect_err(|_| {
                let _ = renderer.destroy_texture(texture);
                let _ = renderer.destroy_mesh(mesh);
            })?;
        self.ground = Some((mesh, texture, material));
        Ok((mesh, texture, material))
    }

    fn ensure_environment(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<EnvironmentId, RenderError> {
        if let Some(environment) = self.environment {
            return Ok(environment);
        }
        let environment =
            renderer.create_environment(&EnvironmentSource::Procedural(ProceduralSky {
                zenith_color: [0.05, 0.22, 0.68],
                horizon_color: [0.3, 0.56, 0.86],
                ground_color: [0.2, 0.22, 0.25],
                sun_size_deg: 1.0,
                sun_intensity: 5.0,
                sun_direction: (-SUN_DIRECTION).to_array(),
            }))?;
        self.environment = Some(environment);
        Ok(environment)
    }
}

impl TreePreviewFrame {
    pub fn frame(&self, time: f64) -> Frame<'_> {
        let [width, height] = self.size;
        Frame {
            origin: engine_scene::ViewOrigin::Absolute,
            scene_time: time,
            wind: self.wind,
            clear_color: [0.4, 0.5, 0.6, 1.0],
            camera: FrameCamera {
                view: self.camera.view().to_cols_array_2d(),
                projection: self.camera.projection(width, height).to_cols_array_2d(),
                position: self.camera.position.to_array(),
            },
            environment: Some(FrameEnvironment {
                id: self.environment,
                intensity: SKY_INTENSITY,
                rotation: Mat3::IDENTITY.to_cols_array_2d(),
                skybox: true,
            }),
            shadow_cascades: &self.cascades,
            light: DirectionalLight {
                direction: SUN_DIRECTION.to_array(),
                color: SUN_COLOR,
                ambient: [0.0; 3],
            },
            lights: &[],
            light_positions: &[],
            local_light_shadows: &[],
            draws: &self.draws,
            joint_palettes: &[],
            overlay: &[],
            ui: &[],
            debug_view: DebugView::Lit,
            view: ViewSettings::default(),
            reset_history: false,
            particles: &[],
            particle_step: 0.0,
            terrains: &[],
            fog_volumes: &[],
            decals: &[],
            ribbons: Default::default(),
            reflection_probes: &[],
            probe_draws: None,
        }
    }
}

fn draw(mesh: MeshId, material: MaterialId, casts_shadow: bool) -> DrawCommand {
    DrawCommand {
        position: None,
        layer: 0,
        is_static: false,
        wetness: None,
        ripple_strength: None,
        mesh,
        material: Some(material),
        model: Mat4::IDENTITY.to_cols_array_2d(),
        previous_model: None,
        mesh_lod: 0,
        lod_level: 0,
        casts_shadow,
        skin: None,
    }
}

fn bounding_sphere(min: [f32; 3], max: [f32; 3]) -> (Vec3, f32) {
    let (min, max) = (Vec3::from(min), Vec3::from(max));
    ((min + max) * 0.5, (max - min).length() * 0.5)
}

/// Камера орбиты: при `zoom == 1` шар `center`, `radius` помещается в кадр целиком.
fn orbit_camera(center: Vec3, radius: f32, yaw: f32, pitch: f32, zoom: f32) -> Camera {
    let distance = radius / (FIELD_OF_VIEW * 0.5).sin() * zoom;
    let direction = Vec3::new(
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        yaw.cos() * pitch.cos(),
    );
    let mut position = center + direction * distance;
    // Под землёй смотреть не на что: камера скользит вдоль неё.
    position.y = position.y.max(radius * 0.05);
    Camera {
        position,
        target: center,
        up: Vec3::Y,
        fov_narrow: FIELD_OF_VIEW,
        near: (distance * 0.005).max(0.01),
        far: GROUND_HALF_SIZE * 2.0 + distance,
    }
}

const GROUND_TEXELS: u32 = 128;

/// Шахматная клетка 2 × 2 плитки со светлыми швами.
fn ground_texture() -> Vec<u8> {
    let half = GROUND_TEXELS / 2;
    let mut rgba = Vec::with_capacity((GROUND_TEXELS * GROUND_TEXELS * 4) as usize);
    for y in 0..GROUND_TEXELS {
        for x in 0..GROUND_TEXELS {
            let shade = if x % half == 0 || y % half == 0 {
                [108, 117, 126]
            } else if (x / half + y / half).is_multiple_of(2) {
                [92, 101, 110]
            } else {
                [74, 82, 91]
            };
            rgba.extend_from_slice(&[shade[0], shade[1], shade[2], 255]);
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_shows_the_whole_tree_and_stays_above_the_ground() {
        let (center, radius) = bounding_sphere([-2.0, 0.0, -2.0], [2.0, 6.0, 2.0]);
        for pitch in [-1.0, 0.0, 0.16, 1.3] {
            for yaw in [0.0, 2.0] {
                let camera = orbit_camera(center, radius, yaw, pitch, 1.0);
                assert!(camera.position.y > 0.0);
                if pitch < 0.0 {
                    continue;
                }
                let matrix = camera.view_projection(1000, 700);
                for corner in 0..8 {
                    let at = |axis: usize, min: f32, max: f32| {
                        if corner >> axis & 1 == 0 { min } else { max }
                    };
                    let point = Vec3::new(at(0, -2.0, 2.0), at(1, 0.0, 6.0), at(2, -2.0, 2.0));
                    let clip = matrix * point.extend(1.0);
                    assert!(clip.x.abs() <= clip.w && clip.y.abs() <= clip.w, "{point}");
                }
            }
        }
    }

    #[test]
    fn ground_texture_has_the_declared_size() {
        assert_eq!(
            ground_texture().len(),
            (GROUND_TEXELS * GROUND_TEXELS * 4) as usize
        );
    }
}
