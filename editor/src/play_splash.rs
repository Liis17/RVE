//! Сплешскрины in-process Play: показ поверх панели Game, пока сцена ещё не идёт. Время
//! показа продвигает кадр редактора, рисует панель Game; после окончания показ убирается.

use egui::{Color32, Mesh, Pos2, Rect, TextureHandle, TextureOptions};
use engine_files::VirtualPath;
use engine_project::SplashSettings;
use engine_resources::ResourceHandle;
use engine_ui::splash::{SplashPixels, SplashPlayback};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Наибольший шаг времени за кадр: после долгого кадра редактора показ не перескакивает элементы.
const MAX_STEP: Duration = Duration::from_millis(100);

pub struct PlaySplash {
    playback: SplashPlayback,
    /// Текстура элемента и поколение кадра видео, из которого она загружена.
    textures: HashMap<usize, (TextureHandle, u64)>,
    last: Option<Instant>,
}

impl PlaySplash {
    pub fn new(settings: &SplashSettings, resources: &ResourceHandle) -> Self {
        let playback = SplashPlayback::new(settings, |path| {
            let path = VirtualPath::parse(path).map_err(|error| error.to_string())?;
            resources
                .read_all(format!("/{}", path.as_str()))
                .map_err(|error| error.to_string())?
                .wait()
                .map_err(|error| error.to_string())
        });
        Self {
            playback,
            textures: HashMap::new(),
            last: None,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.playback.is_finished()
    }

    pub fn skip(&mut self) {
        self.playback.skip();
    }

    /// Продвигает показ к `now`.
    pub fn update(&mut self, now: Instant) {
        let step = self
            .last
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last))
            .min(MAX_STEP);
        self.last = Some(now);
        self.playback.update(step);
    }

    /// Рисует текущий кадр в `rect` панели Game.
    pub fn paint(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect) {
        let pixels_per_point = ctx.pixels_per_point();
        let screen = [
            rect.width() * pixels_per_point,
            rect.height() * pixels_per_point,
        ];
        let Some(frame) = self.playback.frame(screen) else {
            return;
        };
        let [r, g, b] = frame
            .background
            .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8);
        painter.rect_filled(rect, 0.0, Color32::from_rgb(r, g, b));
        let texture = match frame.pixels {
            Some(SplashPixels::Image(image)) => {
                let entry = self.textures.entry(frame.index).or_insert_with(|| {
                    let image = egui::ColorImage::from_rgba_premultiplied(
                        [image.width as usize, image.height as usize],
                        &image.rgba,
                    );
                    let name = format!("splash:{}", frame.index);
                    (ctx.load_texture(name, image, TextureOptions::LINEAR), 0)
                });
                entry.0.id()
            }
            Some(SplashPixels::Video {
                width,
                height,
                rgba,
                generation,
            }) => {
                let image = || {
                    egui::ColorImage::from_rgba_unmultiplied(
                        [width as usize, height as usize],
                        rgba,
                    )
                };
                match self.textures.get_mut(&frame.index) {
                    Some((texture, uploaded)) => {
                        if *uploaded != generation {
                            texture.set(image(), TextureOptions::LINEAR);
                            *uploaded = generation;
                        }
                        texture.id()
                    }
                    None => {
                        let name = format!("splash:{}", frame.index);
                        let texture = ctx.load_texture(name, image(), TextureOptions::LINEAR);
                        let id = texture.id();
                        self.textures.insert(frame.index, (texture, generation));
                        id
                    }
                }
            }
            None => return,
        };
        // Элементы, которые уже не показываются, отдают свои текстуры.
        self.textures.retain(|index, _| *index >= frame.index);
        let alpha = (frame.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha);
        let mut mesh = Mesh::with_texture(texture);
        let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        for (corner, uv) in frame.quad.into_iter().zip(uvs) {
            let pos = rect.min + egui::vec2(corner[0], corner[1]) / pixels_per_point;
            mesh.vertices.push(egui::epaint::Vertex {
                pos,
                uv: Pos2::new(uv[0], uv[1]),
                color: tint,
            });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.with_clip_rect(rect).add(mesh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::OpenProject;

    fn png_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[255, 0, 0, 255, 0, 0, 255, 255])
            .unwrap();
        drop(writer);
        bytes
    }

    /// Проект с одной картинкой сплешскрина на зелёном фоне.
    fn image_project(name: &str) -> (std::path::PathBuf, OpenProject) {
        let root =
            std::env::temp_dir().join(format!("rve-play-splash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Assets/splash")).unwrap();
        std::fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        std::fs::write(root.join("Assets/splash/logo.png"), png_bytes()).unwrap();
        std::fs::write(
            root.join("Assets/scenes/start.rvescene"),
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n\n[splash]\nenabled = true\n\n[[splash.items]]\npath = \"/splash/logo.png\"\nbackground = [0.0, 1.0, 0.0]\nappear = \"none\"\n",
        )
        .unwrap();
        let project = OpenProject::open(&root).unwrap();
        (root, project)
    }

    #[test]
    fn image_item_paints_its_background_and_texture_and_a_click_skips_it() {
        let (root, project) = image_project("paint");
        let mut splash = PlaySplash::new(&project.settings.splash, &project.resource_handle());
        splash.update(Instant::now());

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
            splash.paint(ui.ctx(), ui.painter(), rect);
        });
        output.textures_delta.clear();
        let shapes: Vec<_> = output
            .shapes
            .into_iter()
            .map(|clipped| clipped.shape)
            .collect();
        assert!(shapes.iter().any(|shape| matches!(
            shape,
            egui::Shape::Rect(rect) if rect.fill == Color32::from_rgb(0, 255, 0)
        )));
        assert!(shapes.iter().any(|shape| matches!(
            shape,
            egui::Shape::Mesh(mesh) if mesh.vertices.len() == 4
                && mesh.texture_id != egui::TextureId::default()
        )));

        assert!(!splash.is_finished());
        splash.skip();
        assert!(splash.is_finished());
        drop(project);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn play_session_stays_paused_until_the_splash_screens_end() {
        let (root, project) = image_project("pause");
        let document = engine_scene::SceneDocument::parse(
            "scene.rvescene",
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        let mut state = crate::state::EditorState::new(None);
        state.play =
            Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
        let splash = PlaySplash::new(&project.settings.splash, &project.resource_handle());
        state.begin_play_splash(splash);

        let now = Instant::now();
        assert!(state.advance_play_splash(now));
        assert!(state.play.as_ref().unwrap().is_paused());

        state.play_splash.as_mut().unwrap().skip();
        assert!(!state.advance_play_splash(now));
        assert!(state.play_splash.is_none());
        assert!(!state.play.as_ref().unwrap().is_paused());

        // Stop во время показа убирает и показ.
        state.play = None;
        state.play_splash = Some(PlaySplash::new(
            &project.settings.splash,
            &project.resource_handle(),
        ));
        assert!(!state.advance_play_splash(now));
        assert!(state.play_splash.is_none());
        drop(project);
        let _ = std::fs::remove_dir_all(root);
    }
}
