//! Сплешскрины игрока: кадры [`SplashPlayback`] рисуются UI-проходом renderer на главном
//! потоке, пока сцена ещё не запущена. После показа текстуры освобождаются, а renderer
//! переходит в поток рендера игры.

use engine_files::VirtualPath;
use engine_project::SplashSettings;
use engine_render::{
    DebugView, DirectionalLight, Frame, FrameCamera, Renderer, UiImage, UiPrimitive, UiTextureId,
    UiVertex, ViewSettings,
};
use engine_resources::ResourceHandle;
use engine_ui::splash::{SplashFrame, SplashPixels, SplashPlayback};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Шаг кадра сплешскрина; при FIFO его ещё ограничивает vsync.
pub(crate) const SPLASH_FRAME: Duration = Duration::from_millis(16);
/// Наибольший шаг времени за кадр: после остановки окна показ не перескакивает элементы.
const MAX_STEP: Duration = Duration::from_millis(100);

struct ItemTexture {
    id: UiTextureId,
    size: [u32; 2],
    generation: u64,
}

pub(crate) struct SplashScreen {
    playback: SplashPlayback,
    white: Option<UiTextureId>,
    textures: HashMap<usize, ItemTexture>,
    last: Option<Instant>,
}

impl SplashScreen {
    pub(crate) fn new(settings: &SplashSettings, resources: &ResourceHandle) -> Self {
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
            white: None,
            textures: HashMap::new(),
            last: None,
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.playback.is_finished()
    }

    pub(crate) fn skip(&mut self) {
        self.playback.skip();
    }

    /// Продвигает показ к `now` и рисует кадр; после окончания показа рисует пустой фон.
    pub(crate) fn render(
        &mut self,
        renderer: &mut Renderer,
        size: (u32, u32),
        now: Instant,
    ) -> Result<(), String> {
        let step = self
            .last
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last))
            .min(MAX_STEP);
        self.last = Some(now);
        self.playback.update(step);
        if size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        let screen = [size.0 as f32, size.1 as f32];
        let white = match self.white {
            Some(white) => white,
            None => {
                let white = renderer
                    .create_ui_texture(1, 1, &[255; 4])
                    .map_err(|error| error.to_string())?;
                self.white = Some(white);
                white
            }
        };
        let Some(frame) = self.playback.frame(screen) else {
            return draw(renderer, &[]);
        };
        let image = upload(renderer, &mut self.textures, &frame)?;
        let (background, item) = vertices(&frame, screen);
        let indices = [0, 1, 2, 0, 2, 3];
        let clip = [0.0, 0.0, screen[0], screen[1]];
        let mut primitives = vec![UiPrimitive {
            clip_rect: clip,
            image: UiImage::Texture(white),
            vertices: &background,
            indices: &indices,
        }];
        if let Some(image) = image {
            primitives.push(UiPrimitive {
                clip_rect: clip,
                image: UiImage::Texture(image),
                vertices: &item,
                indices: &indices,
            });
        }
        draw(renderer, &primitives)
    }

    /// Освобождает текстуры перед передачей renderer потоку рендера.
    pub(crate) fn release(&mut self, renderer: &mut Renderer) {
        let ids = self
            .white
            .take()
            .into_iter()
            .chain(self.textures.drain().map(|(_, texture)| texture.id));
        for id in ids {
            if let Err(error) = renderer.free_ui_texture(id) {
                log::warn!("текстура сплешскрина не освобождена: {error}");
            }
        }
    }
}

/// Создаёт или обновляет текстуру элемента; `None` — пиксели ещё не готовы.
fn upload(
    renderer: &mut Renderer,
    textures: &mut HashMap<usize, ItemTexture>,
    frame: &SplashFrame<'_>,
) -> Result<Option<UiTextureId>, String> {
    let Some(pixels) = frame.pixels else {
        return Ok(None);
    };
    let (size, rgba, generation) = match pixels {
        SplashPixels::Image(image) => ([image.width, image.height], image.rgba.as_slice(), 0),
        SplashPixels::Video {
            width,
            height,
            rgba,
            generation,
        } => ([width, height], rgba, generation),
    };
    if let Some(texture) = textures.get_mut(&frame.index)
        && texture.size == size
    {
        if texture.generation != generation {
            renderer
                .update_ui_texture(texture.id, [0, 0, size[0], size[1]], rgba)
                .map_err(|error| error.to_string())?;
            texture.generation = generation;
        }
        return Ok(Some(texture.id));
    }
    if let Some(old) = textures.remove(&frame.index) {
        renderer
            .free_ui_texture(old.id)
            .map_err(|error| error.to_string())?;
    }
    let id = renderer
        .create_ui_texture(size[0], size[1], rgba)
        .map_err(|error| error.to_string())?;
    textures.insert(
        frame.index,
        ItemTexture {
            id,
            size,
            generation,
        },
    );
    Ok(Some(id))
}

/// Вершины фона на всё окно и элемента; цвета предумножены на прозрачность.
fn vertices(frame: &SplashFrame<'_>, screen: [f32; 2]) -> ([UiVertex; 4], [UiVertex; 4]) {
    let [r, g, b] = frame
        .background
        .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8);
    let corners = [
        [0.0, 0.0],
        [screen[0], 0.0],
        [screen[0], screen[1]],
        [0.0, screen[1]],
    ];
    let background = corners.map(|position| UiVertex {
        position,
        uv: [0.5, 0.5],
        color: [r, g, b, 255],
    });
    let alpha = (frame.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let mut item = [UiVertex::default(); 4];
    for ((vertex, position), uv) in item.iter_mut().zip(frame.quad).zip(uvs) {
        *vertex = UiVertex {
            position,
            uv,
            color: [alpha; 4],
        };
    }
    (background, item)
}

fn draw(renderer: &mut Renderer, ui: &[UiPrimitive<'_>]) -> Result<(), String> {
    const IDENTITY: [[f32; 4]; 4] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let frame = Frame {
        origin: Default::default(),
        light_positions: &[],
        probe_draws: None,
        scene_time: 0.0,
        wind: Default::default(),
        clear_color: [0.0, 0.0, 0.0, 1.0],
        camera: FrameCamera {
            view: IDENTITY,
            projection: IDENTITY,
            position: [0.0; 3],
        },
        environment: None,
        shadow_cascades: &[],
        light: DirectionalLight::default(),
        lights: &[],
        local_light_shadows: &[],
        draws: &[],
        joint_palettes: &[],
        overlay: &[],
        ui,
        debug_view: DebugView::Lit,
        view: ViewSettings::default(),
        reset_history: false,
        particles: &[],
        particle_step: 0.0,
        ribbons: Default::default(),
        terrains: &[],
        fog_volumes: &[],
        decals: &[],
        reflection_probes: &[],
    };
    renderer
        .render_frame(&frame)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_covers_the_window_and_item_alpha_is_premultiplied() {
        let frame = SplashFrame {
            index: 0,
            background: [1.0, 0.5, 0.0],
            quad: [[1.0, 2.0], [3.0, 2.0], [3.0, 4.0], [1.0, 4.0]],
            alpha: 0.5,
            pixels: None,
        };
        let (background, item) = vertices(&frame, [640.0, 360.0]);
        assert_eq!(background[2].position, [640.0, 360.0]);
        assert_eq!(background[0].color, [255, 128, 0, 255]);
        assert_eq!(item[1].position, [3.0, 2.0]);
        assert_eq!(item[2].uv, [1.0, 1.0]);
        assert_eq!(item[0].color, [128; 4]);
    }
}
