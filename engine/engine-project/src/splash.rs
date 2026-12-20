//! Сплешскрины проекта: секция `[splash]` в `project.rveproject` и чистая логика их показа.
//!
//! Элемент — картинка PNG или видео; вид элемента определяется расширением файла. Время
//! элемента: появление, показ и исчезновение. У видео длительность берётся из самого файла,
//! а появление и исчезновение накладываются на его начало и конец.

use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};

/// Наибольшее число элементов сплешскрина.
pub const MAX_SPLASH_ITEMS: usize = 32;
/// Наибольшая длительность одной фазы элемента в секундах.
pub const MAX_SPLASH_SECONDS: f32 = 60.0;
/// Наибольший множитель размера элемента.
pub const MAX_SPLASH_SCALE: f32 = 10.0;
/// Масштаб в начале появления и в конце исчезновения для эффекта `zoom`.
const ZOOM_FROM: f32 = 0.8;

/// Настройки сплешскринов: `[splash]`. Значения по умолчанию не сериализуются.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SplashSettings {
    pub enabled: bool,
    /// Как игрок может пропустить сплешскрины.
    pub skip: SplashSkip,
    /// Загружать стартовую сцену в фоне во время сплешскринов; иначе — после них.
    pub preload_scene: bool,
    /// Показывать сплешскрины в Play редактора, когда открыта стартовая сцена.
    pub show_in_start_scene: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<SplashItem>,
}

impl SplashSettings {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Сплешскрины показываются, только если они включены и есть хотя бы один элемент.
    pub fn is_active(&self) -> bool {
        self.enabled && !self.items.is_empty()
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.items.len() > MAX_SPLASH_ITEMS {
            return Err(format!(
                "[splash] items допускает не больше {MAX_SPLASH_ITEMS} элементов"
            ));
        }
        for (index, item) in self.items.iter().enumerate() {
            item.validate()
                .map_err(|error| format!("[[splash.items]] #{}: {error}", index + 1))?;
        }
        Ok(())
    }
}

/// Режим пропуска сплешскринов игроком.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplashSkip {
    /// Нажатие пропускает все оставшиеся сплешскрины.
    #[default]
    All,
    /// Нажатие пропускает только текущий элемент.
    One,
    /// Сплешскрины пропустить нельзя.
    None,
}

/// Эффект появления или исчезновения элемента.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplashEffect {
    None,
    #[default]
    Fade,
    /// Прозрачность и масштаб от 0.8 до 1.
    Zoom,
}

/// Вид элемента по расширению файла.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SplashMedia {
    Image,
    Video,
}

impl SplashMedia {
    /// Определяет вид по расширению: `.png` — картинка, `.mp4`, `.m4v`, `.mov` — видео.
    pub fn from_path(path: &str) -> Option<Self> {
        let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
        match extension.as_str() {
            "png" => Some(Self::Image),
            "mp4" | "m4v" | "mov" => Some(Self::Video),
            _ => None,
        }
    }
}

/// Один элемент сплешскрина: `[[splash.items]]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SplashItem {
    /// Virtual path картинки или видео в Assets.
    pub path: String,
    /// Цвет фона RGB в диапазоне `0..=1`.
    pub background: [f32; 3],
    /// Множитель размера; 1 — элемент вписан в окно с сохранением пропорций.
    pub scale: f32,
    /// Смещение центра от центра окна в долях его ширины и высоты, `-1..=1`; Y вниз.
    pub position: [f32; 2],
    /// Поворот по часовой стрелке в градусах.
    pub rotation: f32,
    pub appear: SplashEffect,
    pub appear_seconds: f32,
    /// Длительность показа картинки между появлением и исчезновением; у видео не используется.
    pub duration_seconds: f32,
    pub exit: SplashEffect,
    pub exit_seconds: f32,
    /// Выключает звук видео.
    pub mute: bool,
}

impl Default for SplashItem {
    fn default() -> Self {
        Self {
            path: String::new(),
            background: [0.0, 0.0, 0.0],
            scale: 1.0,
            position: [0.0, 0.0],
            rotation: 0.0,
            appear: SplashEffect::Fade,
            appear_seconds: 0.5,
            duration_seconds: 2.0,
            exit: SplashEffect::Fade,
            exit_seconds: 0.5,
            mute: false,
        }
    }
}

impl SplashItem {
    /// Элемент с файлом `path` и значениями по умолчанию.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }

    /// Вид элемента; для проверенных настроек всегда `Some`.
    pub fn media(&self) -> Option<SplashMedia> {
        SplashMedia::from_path(&self.path)
    }

    /// Полное время элемента. Для видео нужна длительность файла `video_seconds`.
    pub fn total_seconds(&self, video_seconds: Option<f32>) -> f32 {
        match self.media() {
            Some(SplashMedia::Video) => video_seconds.unwrap_or(0.0).max(0.0),
            _ => self.appear_seconds + self.duration_seconds + self.exit_seconds,
        }
    }

    /// Прозрачность и масштаб эффекта в момент `elapsed` от начала элемента длительностью `total`.
    pub fn visual(&self, elapsed: f32, total: f32) -> SplashVisual {
        let mut visual = SplashVisual {
            alpha: 1.0,
            scale: 1.0,
        };
        if self.appear_seconds > 0.0 && elapsed < self.appear_seconds {
            visual.apply(self.appear, (elapsed / self.appear_seconds).max(0.0));
        }
        let remaining = total - elapsed;
        if self.exit_seconds > 0.0 && remaining < self.exit_seconds {
            visual.apply(self.exit, (remaining / self.exit_seconds).max(0.0));
        }
        visual
    }

    /// Углы элемента в пикселях окна по часовой стрелке от левого верхнего: элемент размера
    /// `media` вписывается в `screen`, затем масштабируется, смещается и поворачивается.
    pub fn quad(&self, media: [u32; 2], screen: [f32; 2], visual: SplashVisual) -> [[f32; 2]; 4] {
        let [width, height] = [media[0].max(1) as f32, media[1].max(1) as f32];
        let fit = (screen[0] / width).min(screen[1] / height);
        let scale = fit * self.scale * visual.scale;
        let half = [width * scale * 0.5, height * scale * 0.5];
        let center = [
            screen[0] * (0.5 + self.position[0] * 0.5),
            screen[1] * (0.5 + self.position[1] * 0.5),
        ];
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        [
            [-half[0], -half[1]],
            [half[0], -half[1]],
            [half[0], half[1]],
            [-half[0], half[1]],
        ]
        .map(|[x, y]| [center[0] + x * cos - y * sin, center[1] + x * sin + y * cos])
    }

    fn validate(&self) -> Result<(), String> {
        VirtualPath::parse(&self.path)
            .map_err(|_| format!("path {:?} должен быть virtual path в Assets", self.path))?;
        if self.media().is_none() {
            return Err(format!(
                "path {:?}: поддерживаются картинки .png и видео .mp4, .m4v, .mov",
                self.path
            ));
        }
        if self
            .background
            .iter()
            .any(|value| !(0.0..=1.0).contains(value))
        {
            return Err("background должен содержать значения от 0 до 1".to_owned());
        }
        if !(self.scale > 0.0 && self.scale <= MAX_SPLASH_SCALE) {
            return Err(format!(
                "scale должен быть больше 0 и не больше {MAX_SPLASH_SCALE}"
            ));
        }
        if self
            .position
            .iter()
            .any(|value| !(-1.0..=1.0).contains(value))
        {
            return Err("position должен содержать значения от -1 до 1".to_owned());
        }
        if !self.rotation.is_finite() {
            return Err("rotation должен быть конечным числом".to_owned());
        }
        for (name, value) in [
            ("appear_seconds", self.appear_seconds),
            ("duration_seconds", self.duration_seconds),
            ("exit_seconds", self.exit_seconds),
        ] {
            if !(0.0..=MAX_SPLASH_SECONDS).contains(&value) {
                return Err(format!("{name} должен быть от 0 до {MAX_SPLASH_SECONDS}"));
            }
        }
        Ok(())
    }
}

/// Прозрачность `0..=1` и множитель масштаба эффекта в текущий момент.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplashVisual {
    pub alpha: f32,
    pub scale: f32,
}

impl SplashVisual {
    /// `progress` — 0 в невидимом состоянии, 1 — в полном.
    fn apply(&mut self, effect: SplashEffect, progress: f32) {
        let progress = progress.min(1.0);
        match effect {
            SplashEffect::None => {}
            SplashEffect::Fade => self.alpha *= progress,
            SplashEffect::Zoom => {
                self.alpha *= progress;
                self.scale *= ZOOM_FROM + (1.0 - ZOOM_FROM) * progress;
            }
        }
    }
}

/// Ход показа: текущий элемент и время от его начала.
#[derive(Clone, Debug, PartialEq)]
pub struct SplashSequence {
    count: usize,
    skip: SplashSkip,
    index: usize,
    elapsed: f32,
}

impl SplashSequence {
    pub fn new(settings: &SplashSettings) -> Self {
        Self {
            count: if settings.enabled {
                settings.items.len()
            } else {
                0
            },
            skip: settings.skip,
            index: 0,
            elapsed: 0.0,
        }
    }

    /// Индекс текущего элемента; `None` — показ закончен.
    pub fn current(&self) -> Option<usize> {
        (self.index < self.count).then_some(self.index)
    }

    /// Время от начала текущего элемента в секундах.
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    pub fn is_finished(&self) -> bool {
        self.current().is_none()
    }

    /// Продвигает время на `dt`; `total` — полное время текущего элемента. Возвращает `true`,
    /// если начался следующий элемент или показ закончился.
    pub fn advance(&mut self, dt: f32, total: f32) -> bool {
        if self.is_finished() {
            return false;
        }
        self.elapsed += dt.max(0.0);
        if self.elapsed >= total {
            self.next();
            return true;
        }
        false
    }

    /// Нажатие игрока. Возвращает `true`, если элемент сменился или показ закончился.
    pub fn skip(&mut self) -> bool {
        if self.is_finished() {
            return false;
        }
        match self.skip {
            SplashSkip::All => {
                self.index = self.count;
                self.elapsed = 0.0;
                true
            }
            SplashSkip::One => {
                self.next();
                true
            }
            SplashSkip::None => false,
        }
    }

    fn next(&mut self) {
        self.index += 1;
        self.elapsed = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(skip: SplashSkip, count: usize) -> SplashSettings {
        SplashSettings {
            enabled: true,
            skip,
            items: (0..count)
                .map(|index| SplashItem::new(format!("splash/{index}.png")))
                .collect(),
            ..SplashSettings::default()
        }
    }

    #[test]
    fn media_kind_comes_from_the_extension() {
        assert_eq!(
            SplashMedia::from_path("a/logo.PNG"),
            Some(SplashMedia::Image)
        );
        assert_eq!(
            SplashMedia::from_path("intro.mp4"),
            Some(SplashMedia::Video)
        );
        assert_eq!(
            SplashMedia::from_path("intro.MOV"),
            Some(SplashMedia::Video)
        );
        assert_eq!(SplashMedia::from_path("intro.webm"), None);
        assert_eq!(SplashMedia::from_path("intro"), None);
    }

    #[test]
    fn invalid_items_are_rejected() {
        type Change = fn(&mut SplashItem);
        let cases: [(&str, Change); 7] = [
            ("path", |item| item.path = "../x.png".to_owned()),
            ("поддерживаются", |item| {
                item.path = "a.jpg".to_owned()
            }),
            ("background", |item| item.background = [2.0, 0.0, 0.0]),
            ("scale", |item| item.scale = 0.0),
            ("position", |item| item.position = [1.5, 0.0]),
            ("rotation", |item| item.rotation = f32::NAN),
            ("exit_seconds", |item| item.exit_seconds = -1.0),
        ];
        for (needle, change) in cases {
            let mut item = SplashItem::new("logo.png");
            change(&mut item);
            let error = item.validate().unwrap_err();
            assert!(error.contains(needle), "{needle}: {error}");
        }
        let too_many = settings(SplashSkip::All, MAX_SPLASH_ITEMS + 1);
        assert!(too_many.validate().unwrap_err().contains("items"));
    }

    #[test]
    fn image_time_is_the_sum_of_phases_and_video_time_is_the_file_length() {
        let image = SplashItem::new("logo.png");
        assert_eq!(image.total_seconds(Some(10.0)), 3.0);
        let video = SplashItem::new("intro.mp4");
        assert_eq!(video.total_seconds(Some(7.5)), 7.5);
        assert_eq!(video.total_seconds(None), 0.0);
    }

    #[test]
    fn fade_and_zoom_reach_full_visibility_between_appear_and_exit() {
        let mut item = SplashItem::new("logo.png");
        item.appear = SplashEffect::Zoom;
        let total = item.total_seconds(None);
        let start = item.visual(0.0, total);
        assert_eq!(start.alpha, 0.0);
        assert!((start.scale - ZOOM_FROM).abs() < 1e-6);
        assert_eq!(
            item.visual(1.5, total),
            SplashVisual {
                alpha: 1.0,
                scale: 1.0
            }
        );
        let fading = item.visual(total - 0.25, total);
        assert!((fading.alpha - 0.5).abs() < 1e-6);
        assert_eq!(fading.scale, 1.0);
        item.exit = SplashEffect::None;
        assert_eq!(item.visual(total - 0.1, total).alpha, 1.0);
    }

    #[test]
    fn quad_fits_the_screen_and_applies_offset_and_rotation() {
        let mut item = SplashItem::new("logo.png");
        let full = SplashVisual {
            alpha: 1.0,
            scale: 1.0,
        };
        let quad = item.quad([200, 100], [800.0, 600.0], full);
        assert_eq!(quad[0], [0.0, 100.0]);
        assert_eq!(quad[2], [800.0, 500.0]);

        item.scale = 0.5;
        item.position = [0.5, -0.5];
        item.rotation = 90.0;
        let quad = item.quad([200, 100], [800.0, 600.0], full);
        // Центр смещён в (600, 150); после поворота на 90° ширина 400 идёт вертикально.
        let expected = [
            [700.0, -50.0],
            [700.0, 350.0],
            [500.0, 350.0],
            [500.0, -50.0],
        ];
        for (corner, expected) in quad.iter().zip(expected) {
            assert!((corner[0] - expected[0]).abs() < 1e-3, "{quad:?}");
            assert!((corner[1] - expected[1]).abs() < 1e-3, "{quad:?}");
        }
    }

    #[test]
    fn sequence_advances_through_items_and_finishes() {
        let mut sequence = SplashSequence::new(&settings(SplashSkip::All, 2));
        assert_eq!(sequence.current(), Some(0));
        assert!(!sequence.advance(1.0, 3.0));
        assert!(sequence.advance(2.5, 3.0));
        assert_eq!((sequence.current(), sequence.elapsed()), (Some(1), 0.0));
        assert!(sequence.advance(3.0, 3.0));
        assert!(sequence.is_finished());
        assert!(!sequence.advance(1.0, 3.0));
    }

    #[test]
    fn skip_modes_skip_everything_one_item_or_nothing() {
        let mut all = SplashSequence::new(&settings(SplashSkip::All, 3));
        assert!(all.skip());
        assert!(all.is_finished());

        let mut one = SplashSequence::new(&settings(SplashSkip::One, 2));
        assert!(one.skip());
        assert_eq!(one.current(), Some(1));
        assert!(one.skip());
        assert!(one.is_finished());

        let mut none = SplashSequence::new(&settings(SplashSkip::None, 2));
        assert!(!none.skip());
        assert_eq!(none.current(), Some(0));
    }

    #[test]
    fn disabled_settings_produce_a_finished_sequence() {
        let mut disabled = settings(SplashSkip::All, 2);
        disabled.enabled = false;
        assert!(!disabled.is_active());
        assert!(SplashSequence::new(&disabled).is_finished());
    }
}
