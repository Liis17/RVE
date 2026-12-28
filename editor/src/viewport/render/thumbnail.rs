//! One independent viewport. No scene, Inspector drafts, hot-reload fallback or placeholder
//! materials participate in a Project snapshot.
use super::*;
use crate::previews::{MAX_PREVIEW_SIDE as SIDE, Prepared, RenderRequest, Surface};
use engine_render::{CaptureTicket, CapturedImage};
use std::sync::atomic::{AtomicBool, Ordering};

struct Capture {
    ticket: CaptureTicket,
    reply: flume::Sender<Result<CapturedImage, String>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    camera: Camera,
    draws: Vec<DrawCommand>,
    submitted: bool,
}

#[derive(Default)]
pub struct ThumbnailRenderer {
    viewport: Option<ViewportId>,
    environment: Option<EnvironmentId>,
    active: Option<Capture>,
    model: Option<GpuModel>,
    sphere: Option<MeshId>,
    material: Option<MaterialId>,
    textures: Vec<TextureId>,
    shader: Option<ShaderId>,
}

fn camera(center: Vec3, radius: f32) -> Result<Camera, RenderError> {
    let fov = 0.7_f32;
    let distance = radius * 1.1 / (fov * 0.5).sin();
    let camera = Camera {
        position: center + Vec3::new(0.75, 0.52, 1.0).normalize() * distance,
        target: center,
        up: Vec3::Y,
        fov_narrow: fov,
        near: distance * 0.1,
        far: distance * 2.0,
    };
    if !camera.view_projection(SIDE, SIDE).is_finite() {
        return Err(RenderError::InvalidMesh("invalid preview bounds"));
    }
    Ok(camera)
}

fn draw(mesh: MeshId, material: MaterialId) -> DrawCommand {
    DrawCommand {
        position: None,
        layer: 0,
        mesh,
        material: Some(material),
        model: Mat4::IDENTITY.to_cols_array_2d(),
        previous_model: None,
        wetness: None,
        ripple_strength: None,
        mesh_lod: 0,
        lod_level: 0,
        casts_shadow: false,
        is_static: false,
        skin: None,
    }
}

impl ThumbnailRenderer {
    pub fn begin(&mut self, renderer: &mut Renderer, request: RenderRequest) {
        let RenderRequest {
            item,
            reply,
            cancel,
        } = request;
        match self.prepare(renderer, item) {
            Ok((camera, draws)) => {
                let ticket = renderer.request_viewport_capture(self.viewport.unwrap());
                self.active = Some(Capture {
                    ticket,
                    reply,
                    cancel,
                    camera,
                    draws,
                    started: Instant::now(),
                    submitted: false,
                });
            }
            Err(error) => {
                self.cleanup(renderer);
                let _ = reply.try_send(Err(error.to_string()));
            }
        }
    }

    fn prepare(
        &mut self,
        renderer: &mut Renderer,
        item: Prepared,
    ) -> Result<(Camera, Vec<DrawCommand>), RenderError> {
        if self.viewport.is_none() {
            self.viewport = Some(renderer.create_viewport(SIDE, SIDE)?);
        }
        if self.environment.is_none() {
            self.environment = Some(renderer.create_environment(
                &EnvironmentSource::Procedural(ProceduralSky {
                    zenith_color: [0.48, 0.50, 0.53],
                    horizon_color: [0.73, 0.73, 0.73],
                    ground_color: [0.16, 0.16, 0.16],
                    sun_size_deg: 2.0,
                    sun_intensity: 1.0,
                    sun_direction: [-0.4, 0.8, 0.4],
                }),
            )?);
        }
        match item {
            Prepared::Model(data, chains) => {
                let model = upload_model(renderer, &data, &chains)?;
                self.model = Some(model);
                let model = self.model.as_ref().unwrap();
                let (min, max) = model
                    .bounds
                    .ok_or(RenderError::InvalidMesh("empty model"))?;
                let (min, max) = (Vec3::from(min), Vec3::from(max));
                let view = camera((min + max) * 0.5, (max - min).length() * 0.5)?;
                let draws = model
                    .meshes
                    .iter()
                    .map(|(mesh, _, material)| draw(*mesh, *material))
                    .collect();
                Ok((view, draws))
            }
            Prepared::Material(surface) => {
                if self.sphere.is_none() {
                    let (vertices, indices) =
                        crate::viewport::primitives::mesh(MaterialPreviewPrimitive::Sphere);
                    self.sphere = Some(renderer.create_mesh(&vertices, &indices)?);
                }
                let material = self.upload_surface(renderer, *surface)?;
                self.material = Some(material);
                Ok((
                    camera(Vec3::ZERO, 1.0)?,
                    vec![draw(self.sphere.unwrap(), material)],
                ))
            }
        }
    }

    fn upload_surface(
        &mut self,
        renderer: &mut Renderer,
        surface: Surface,
    ) -> Result<MaterialId, RenderError> {
        if let Some(source) = surface.shader {
            self.shader = Some(renderer.create_surface_shader(&source)?);
        }
        let mut material = resolved_asset_material(&surface.resolved, self.shader);
        for (slot, space, role, image) in surface.textures {
            let space = match space {
                ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                ShaderColorSpace::Linear => TextureColorSpace::Linear,
            };
            let id = create_editor_texture(renderer, &image, space, role)?;
            self.textures.push(id);
            bind_asset_texture(&mut material, &surface.schema, slot, Some(id));
        }
        renderer.create_material(&material)
    }

    pub fn frame(&self) -> Option<(ViewportId, Frame<'_>)> {
        let active = self.active.as_ref()?;
        if active.submitted || active.cancel.load(Ordering::Acquire) {
            return None;
        }
        let camera = active.camera;
        Some((
            self.viewport?,
            Frame {
                origin: engine_scene::ViewOrigin::Absolute,
                scene_time: 0.0,
                wind: Default::default(),
                clear_color: [0.035, 0.035, 0.035, 1.0],
                camera: FrameCamera {
                    view: camera.view().to_cols_array_2d(),
                    projection: camera.projection(SIDE, SIDE).to_cols_array_2d(),
                    position: camera.position.to_array(),
                },
                environment: Some(FrameEnvironment {
                    id: self.environment?,
                    intensity: 0.8,
                    rotation: Mat3::IDENTITY.to_cols_array_2d(),
                    skybox: false,
                }),
                light: DirectionalLight {
                    direction: Vec3::new(0.4, -0.8, -0.5).normalize().to_array(),
                    color: [2.6; 3],
                    ambient: [0.0; 3],
                },
                shadow_cascades: &[],
                lights: &[],
                light_positions: &[],
                local_light_shadows: &[],
                draws: &active.draws,
                joint_palettes: &[],
                overlay: &[],
                ui: &[],
                debug_view: DebugView::Lit,
                view: ViewSettings::default(),
                reset_history: true,
                particles: &[],
                terrains: &[],
                fog_volumes: &[],
                decals: &[],
                reflection_probes: &[],
                probe_draws: None,
                particle_step: 0.0,
                ribbons: Default::default(),
            },
        ))
    }

    pub fn presented(&mut self) {
        if let Some(active) = &mut self.active {
            active.submitted = true;
        }
    }

    pub fn ticket(&self) -> Option<CaptureTicket> {
        self.active.as_ref().map(|a| a.ticket)
    }

    pub fn poll(
        &mut self,
        renderer: &mut Renderer,
        result: Option<Result<CapturedImage, RenderError>>,
        pending: bool,
    ) {
        if let Some(active) = &self.active {
            let cancelled = active.cancel.load(Ordering::Acquire);
            if result.is_none() && !cancelled && active.started.elapsed() < Duration::from_secs(15)
            {
                return;
            }
            let active = self.active.take().unwrap();
            if result.is_none() {
                renderer.cancel_capture(active.ticket);
            }
            self.cleanup(renderer);
            if !cancelled {
                let result = result.map_or_else(
                    || Err("preview capture timed out".into()),
                    |r| r.map_err(|e| e.to_string()),
                );
                let _ = active.reply.try_send(result);
            }
        }
        if !pending {
            if let Some(mesh) = self.sphere.take() {
                let _ = renderer.destroy_mesh(mesh);
            }
            if let Some(environment) = self.environment.take() {
                let _ = renderer.destroy_environment(environment);
            }
            if let Some(viewport) = self.viewport.take() {
                let _ = renderer.free_viewport(viewport);
            }
        }
    }

    fn cleanup(&mut self, renderer: &mut Renderer) {
        if let Some(model) = self.model.take() {
            let _ = destroy_model(renderer, model);
        }
        if let Some(material) = self.material.take() {
            let _ = renderer.destroy_material(material);
        }
        for texture in self.textures.drain(..) {
            let _ = renderer.destroy_texture(texture);
        }
        if let Some(shader) = self.shader.take() {
            let _ = renderer.destroy_surface_shader(shader);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translated_bounds_fit_across_scales() {
        for radius in [0.001, 1.0, 10000.0] {
            let center = Vec3::new(13.0, -8.0, 24.0) * radius;
            let camera = camera(center, radius).unwrap();
            for axis in [Vec3::X, Vec3::Y, Vec3::Z, -Vec3::X, -Vec3::Y, -Vec3::Z] {
                let point = camera
                    .view_projection(SIDE, SIDE)
                    .project_point3(center + axis * radius);
                assert!(
                    point.x.abs() < 1.0 && point.y.abs() < 1.0 && (0.0..1.0).contains(&point.z)
                );
            }
        }
        assert!(camera(Vec3::ZERO, 0.0).is_err());
    }
}
