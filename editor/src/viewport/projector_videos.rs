//! Видео проекторов в панелях редактора: в Play идут по времени симуляции, вне Play показывают
//! первый кадр.

use engine_resources::ResourceHandle;
use engine_scene::{LocalLightState, World};
use engine_scene_render::projector_video::{VideoOutput, VideoPlayer, video_requests};
use std::collections::HashSet;
use std::sync::Arc;

/// Один плеер на Scene, Game и захват.
#[derive(Default)]
pub struct ProjectorVideos {
    player: Option<VideoPlayer>,
    /// Play и сцена, которым принадлежат кадры: ключи видео разных миров совпадают.
    scene: Option<(bool, u64)>,
    /// Предупреждения, которые уже в Console: каждый запуск Play читает те же файлы заново.
    reported: HashSet<String>,
}

impl ProjectorVideos {
    /// Закрывает видео прежней сцены. Вызывается в каждом кадре, даже если панели скрыты.
    pub fn sync_scene(&mut self, scene: Option<(bool, u64)>, output: &mut impl VideoOutput) {
        if self.scene != scene {
            self.scene = scene;
            self.close_all(output);
        }
    }

    /// Двигает видео кадра. `play_time` — время симуляции, `None` вне Play. Возвращает новые
    /// предупреждения для Console.
    pub fn update(
        &mut self,
        resources: ResourceHandle,
        lights: &[LocalLightState],
        world: &World,
        play_time: Option<f64>,
        output: &mut impl VideoOutput,
    ) -> Vec<String> {
        let mut requests = video_requests(lights, world);
        for request in &mut requests {
            request.still = play_time.is_none();
        }
        let player = self
            .player
            .get_or_insert_with(|| VideoPlayer::new(Arc::new(resources)));
        let mut warnings = player.update(&requests, play_time.unwrap_or(0.0), output);
        warnings.retain(|warning| self.reported.insert(warning.clone()));
        warnings
    }

    /// Перечитывает изменённые файлы.
    pub fn reload(&mut self, changed: impl Fn(&str) -> bool) {
        if let Some(player) = &mut self.player {
            player.reload(|path| changed(path.as_str()));
            self.reported.clear();
        }
    }

    /// Закрывает плеер проекта: у следующего другие файлы.
    pub fn clear(&mut self, output: &mut impl VideoOutput) {
        self.close_all(output);
        self.player = None;
        self.reported.clear();
    }

    /// Первый кадр ещё готовится: панели нужно перерисовать, когда он появится.
    pub fn is_loading(&self) -> bool {
        self.player.as_ref().is_some_and(VideoPlayer::is_loading)
    }

    fn close_all(&mut self, output: &mut impl VideoOutput) {
        if let Some(player) = &mut self.player {
            let _ = player.update(&[], 0.0, output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_platform::VideoFrame;
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_scene::SceneDocument;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Screen {
        forgotten: usize,
    }

    impl VideoOutput for Screen {
        fn show(&mut self, _: u64, _: VideoFrame) {
            panic!("файл не видео");
        }

        fn forget(&mut self, _: u64) {
            self.forgotten += 1;
        }
    }

    /// Файл битый, поэтому тест не зависит от кодеков ОС: прочтение видно по предупреждению.
    #[test]
    fn broken_video_settles_warns_once_and_is_read_again_only_after_a_change() {
        let root = std::env::temp_dir().join(format!("rve-editor-video-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("bad.mp4"), b"not a video").unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            ..ResourceConfig::default()
        })
        .unwrap();
        let document = SceneDocument::parse(
            "video.rvescene",
            "[[assets]]\npath = \"/bad.mp4\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"beam\"\n[objects.spot_light]\n[objects.projector]\nvideo = \"/bad.mp4\"\n",
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let lights = world.build_frame().0.local_lights;
        let (mut videos, mut screen) = (ProjectorVideos::default(), Screen::default());
        let handle = resources.handle();
        let update = |videos: &mut ProjectorVideos, screen: &mut Screen, time| {
            videos.update(handle.clone(), &lights, &world, time, screen)
        };
        // Кадры до тех пор, пока редактор просит перерисовку.
        let settle = |videos: &mut ProjectorVideos, screen: &mut Screen, time| {
            let mut warnings = update(videos, screen, time);
            assert!(videos.is_loading());
            let deadline = Instant::now() + Duration::from_secs(10);
            while videos.is_loading() {
                assert!(Instant::now() < deadline, "загрузка не закончилась");
                std::thread::sleep(Duration::from_millis(1));
                warnings.extend(update(videos, screen, time));
            }
            warnings
        };
        videos.sync_scene(Some((false, 1)), &mut screen);
        let warnings = settle(&mut videos, &mut screen, None);
        assert!(matches!(&warnings[..], [warning] if warning.contains("/bad.mp4")));
        for _ in 0..50 {
            assert!(update(&mut videos, &mut screen, None).is_empty());
            assert!(!videos.is_loading());
        }
        // Запуск Play и возврат читают файл заново, но не повторяют предупреждение.
        for (scene, time) in [((true, 2), Some(0.5)), ((false, 2), None)] {
            let forgotten = screen.forgotten;
            videos.sync_scene(Some(scene), &mut screen);
            assert_eq!(screen.forgotten, forgotten + 1);
            assert!(settle(&mut videos, &mut screen, time).is_empty());
        }
        videos.sync_scene(Some((false, 2)), &mut screen);
        videos.reload(|path| path == "other.mp4");
        assert!(!videos.is_loading());
        videos.reload(|path| path == "bad.mp4");
        assert_eq!(settle(&mut videos, &mut screen, None).len(), 1);

        // Закрытая сцена и проект не оставляют ни видео, ни плеера.
        videos.reload(|_| true);
        update(&mut videos, &mut screen, None);
        videos.sync_scene(None, &mut screen);
        assert!(!videos.is_loading());
        videos.clear(&mut screen);
        assert!(videos.player.is_none());
        resources.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
