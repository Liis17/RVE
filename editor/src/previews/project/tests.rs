use super::*;
use crate::assets_fs::AssetsDir;
use engine_files::VirtualPath;
use std::fs;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-card-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Assets")).unwrap();
        Self(root)
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        let file = self.0.join("Assets").join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
    fn open(&self) -> ProjectPreviews {
        let mut previews = ProjectPreviews::default();
        previews.open(
            &self.0,
            &AssetsDir::new(self.0.join("Assets")).list().unwrap(),
        );
        previews
    }
    fn index(&self) -> Index {
        cache::index(&self.0).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn capture() -> CapturedImage {
    CapturedImage {
        width: 128,
        height: 128,
        rgba8: [43, 85, 124, 255].repeat(128 * 128),
    }
}

fn drain(previews: &mut ProjectPreviews) -> (Vec<String>, ConsoleLog) {
    let mut renders = Vec::new();
    let mut log = ConsoleLog::default();
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while previews.pending() {
        assert!(Instant::now() < deadline, "preview queue stuck");
        if let Some(request) = previews.poll(&ctx, &mut log) {
            renders.push(previews.progress.file.clone());
            request.reply.send(Ok(capture())).unwrap();
        }
        std::thread::yield_now();
    }
    assert!(!previews.modal_open());
    (renders, log)
}

fn request(previews: &mut ProjectPreviews) -> RenderRequest {
    let mut log = ConsoleLog::default();
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline && previews.pending());
        if let Some(request) = previews.poll(&ctx, &mut log) {
            return request;
        }
        std::thread::yield_now();
    }
}

const PNG: &[u8] = include_bytes!("../../../../examples/demo-game/Assets/textures/props.png");
const OTHER: &[u8] = include_bytes!("../../../../examples/demo-game/Assets/textures/shared.png");
const FBX: &str = include_str!("../../../../examples/demo-game/Assets/models/props-cube.fbx");

#[test]
fn solid_material_survives_reopen_corruption_and_deletion() {
    let project = Project::new();
    let mut empty = project.open();
    assert!(!empty.modal_open());
    assert!(drain(&mut empty).0.is_empty());
    project.write("a.rvemat", "[properties]\nbase_color=[0.2,0.3,0.4]");
    project.write("ignore.gltf", "bad");
    project.write("ignore.glb", "bad");
    project.write("ignore.rvetree", "bad");
    let mut previews = project.open();
    assert!(previews.modal_open());
    assert_eq!(drain(&mut previews).0, ["a.rvemat"]);
    assert_eq!(previews.progress.done, 1);
    let index = project.index();
    let entry = &index["a.rvemat"];
    assert!(entry.dependencies.is_empty());
    assert_eq!(
        cache::load(&project.0, "a.rvemat", entry).unwrap().rgba,
        capture().rgba8
    );
    assert!(drain(&mut project.open()).0.is_empty());
    let dir = project.0.join(".rve/preview-cache");
    let image = dir.join("images").join(&entry.image);
    fs::write(&image, "broken").unwrap();
    assert_eq!(drain(&mut project.open()).0, ["a.rvemat"]);
    fs::write(dir.join("index.json"), "{").unwrap();
    assert_eq!(drain(&mut project.open()).0, ["a.rvemat"]);
    let mut invalid = index.clone();
    invalid.get_mut("a.rvemat").unwrap().image = "../../other.png".into();
    assert!(cache::load(&project.0, "a.rvemat", &invalid["a.rvemat"]).is_err());
    fs::rename(
        project.0.join("Assets/a.rvemat"),
        project.0.join("Assets/b.rvemat"),
    )
    .unwrap();
    assert_eq!(drain(&mut project.open()).0, ["b.rvemat"]);
    assert!(!image.exists());
    fs::remove_file(project.0.join("Assets/b.rvemat")).unwrap();
    assert!(drain(&mut project.open()).0.is_empty());
    assert!(project.index().is_empty());
}

#[test]
fn shared_texture_shader_defaults_and_missing_dependencies_follow_disk() {
    let project = Project::new();
    let shader = "[shader]\n[[properties]]\nname='albedo'\ntype='texture'\ndefault='/paint.png'\n---\nvoid surface(inout Surface s) { s.albedo = sample_albedo(s.uv).rgb; }";
    project.write("default.rveshader", shader);
    project.write("custom.rvemat", "shader='/default.rveshader'");
    project.write(
        "lit.rvemat",
        "[properties]\nbase_color_texture='/paint.png'",
    );
    project.write("plain.rvemat", "");
    let (renders, log) = drain(&mut project.open());
    assert_eq!(renders, ["plain.rvemat"]);
    assert!(log.entries().any(|e| e.message.contains("paint.png")));
    project.write("paint.png", PNG);
    let mut previews = project.open();
    assert_eq!(drain(&mut previews).0, ["custom.rvemat", "lit.rvemat"]);
    assert_eq!(project.index()["custom.rvemat"].dependencies.len(), 2);
    project.write("paint.png", OTHER);
    previews.changed(&AssetChanges {
        paths: [VirtualPath::parse("paint.png").unwrap()].into(),
        ..Default::default()
    });
    assert_eq!(previews.ready.keys().collect::<Vec<_>>(), ["plain.rvemat"]);
    assert_eq!(drain(&mut previews).0, ["custom.rvemat", "lit.rvemat"]);
    project.write("default.rveshader", format!("{shader}\n"));
    assert_eq!(drain(&mut project.open()).0, ["custom.rvemat"]);
    project.write("paint.png", "bad");
    previews.changed(&AssetChanges {
        rescan: true,
        ..Default::default()
    });
    assert!(drain(&mut previews).0.is_empty());
    assert_eq!(project.index().keys().collect::<Vec<_>>(), ["plain.rvemat"]);
}

#[test]
fn motion_only_fbx_skips_preview_but_corrupt_models_still_report_errors() {
    let project = Project::new();
    project.write(
        "renamed.FBX",
        include_bytes!("../../../resources/characters/mika/motions/idle.fbx"),
    );
    project.write("broken.fbx", b"bad model");
    let (renders, log) = drain(&mut project.open());
    assert!(renders.is_empty());
    assert!(!log.entries().any(|e| e.message.contains("renamed.FBX")));
    assert!(log.entries().any(|e| e.message.contains("broken.fbx")));
}

#[test]
fn fbx_resolves_priority_candidates_again_only_when_png_inventory_changes() {
    let project = Project::new();
    project.write("models/test.FBX", FBX);
    project.write("models/props.png", PNG);
    let path = "models/test.FBX";
    assert_eq!(drain(&mut project.open()).0, [path]);
    assert!(
        project.index()[path]
            .dependencies
            .contains_key("models/props.png")
    );
    assert!(drain(&mut project.open()).0.is_empty());
    project.write("unused.png", PNG);
    assert!(drain(&mut project.open()).0.is_empty());
    project.write("textures/props.png", OTHER);
    assert_eq!(drain(&mut project.open()).0, [path]);
    assert!(
        project.index()[path]
            .dependencies
            .contains_key("textures/props.png")
    );
    project.write("models/test.FBX.lod.toml", "bad");
    let (renders, log) = drain(&mut project.open());
    assert!(renders.is_empty());
    assert!(log.entries().any(|e| e.message.contains(".lod.toml")));
    assert!(project.index().is_empty());
    fs::remove_file(project.0.join("Assets/models/test.FBX.lod.toml")).unwrap();
    assert_eq!(drain(&mut project.open()).0, [path]);
}

#[test]
fn visibility_background_and_capture_failure_keep_queue_moving() {
    let project = Project::new();
    project.write("first.rvemat", "");
    project.write("visible.rvemat", "");
    let mut previews = project.open();
    previews.get("visible.rvemat");
    let mut log = ConsoleLog::default();
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let first = loop {
        assert!(Instant::now() < deadline && previews.pending());
        previews.get("visible.rvemat");
        if let Some(request) = previews.poll(&ctx, &mut log) {
            break request;
        }
        std::thread::yield_now();
    };
    assert_eq!(previews.progress.file, "visible.rvemat");
    assert_eq!(previews.progress.total, 2);
    previews.background();
    assert!(!previews.modal_open() && previews.pending());
    first.reply.send(Err("bad shader".into())).unwrap();
    let (renders, log) = drain(&mut previews);
    assert_eq!(renders, ["first.rvemat"]);
    assert!(log.entries().any(|e| e.message.contains("bad shader")));
    assert_eq!(previews.progress.done, 2);
    assert!(!project.index().contains_key("visible.rvemat"));
}

#[test]
fn cancelled_replies_cannot_publish_after_save_clear_or_project_switch() {
    let project = Project::new();
    project.write("a.rvemat", "");
    let mut previews = project.open();
    let stale = request(&mut previews);
    project.write("a.rvemat", "double_sided=true");
    previews.saved("a.rvemat");
    assert!(stale.cancel.load(Ordering::Acquire));
    let _ = stale.reply.send(Ok(capture()));
    let next = request(&mut previews);
    previews.clear();
    let _ = next.reply.send(Ok(capture()));
    previews.worker.take().unwrap().join().unwrap();
    assert!(!previews.pending());
    assert!(!project.0.join(".rve/preview-cache").exists());
    previews.saved("a.rvemat");
    let stale = request(&mut previews);
    let worker = previews.worker.take().unwrap();
    let second = Project::new();
    previews.open(&second.0, &[]);
    let _ = stale.reply.send(Ok(capture()));
    worker.join().unwrap();
    assert!(drain(&mut previews).0.is_empty());
    assert!(!project.0.join(".rve/preview-cache").exists());
    assert!(!second.0.join(".rve/preview-cache").exists());
}

#[cfg(unix)]
#[test]
fn linked_cache_directory_keeps_disk_untouched_and_preview_available() {
    let project = Project::new();
    project.write("a.rvemat", "");
    let target = project.0.join("outside");
    fs::create_dir(&target).unwrap();
    fs::create_dir_all(project.0.join(".rve/preview-cache")).unwrap();
    std::os::unix::fs::symlink(&target, project.0.join(".rve/preview-cache/images")).unwrap();
    let mut previews = project.open();
    assert_eq!(drain(&mut previews).0, ["a.rvemat"]);
    assert!(previews.get("a.rvemat").is_some());
    assert_eq!(fs::read_dir(target).unwrap().count(), 0);
}

#[test]
fn interruption_before_index_publication_keeps_completed_siblings() {
    let project = Project::new();
    project.write("a.rvemat", "");
    project.write("b.rvemat", "");
    let mut previews = project.open();
    request(&mut previews).reply.send(Ok(capture())).unwrap();
    let stale = request(&mut previews);
    assert!(previews.ready.contains_key("a.rvemat"));
    project.write("b.rvemat", "double_sided=true");
    previews.saved("b.rvemat");
    drop(stale);
    assert_eq!(drain(&mut previews).0, ["b.rvemat"]);
    assert_eq!(project.index().len(), 2);
    assert!(drain(&mut project.open()).0.is_empty());
}

#[test]
fn edit_during_capture_does_not_publish_mixed_revisions() {
    let project = Project::new();
    project.write("a.rvemat", "");
    let mut previews = project.open();
    let stale = request(&mut previews);
    project.write("a.rvemat", "double_sided=true");
    stale.reply.send(Ok(capture())).unwrap();
    let (_, log) = drain(&mut previews);
    assert!(
        log.entries()
            .any(|entry| entry.message.contains("changed during capture"))
    );
    assert!(project.index().is_empty());
    assert_eq!(drain(&mut project.open()).0, ["a.rvemat"]);
}

#[test]
fn suspended_capture_retries_on_restore_and_keeps_the_modal() {
    let project = Project::new();
    project.write("a.rvemat", "");
    let mut previews = project.open();
    let pending = request(&mut previews);
    previews.suspend_capture();
    assert!(pending.cancel.load(Ordering::Acquire));
    assert!(previews.modal_open() && previews.pending());
    drop(pending);
    assert_eq!(drain(&mut previews).0, ["a.rvemat"]);
}

#[test]
fn large_visible_grid_shrinks_back_to_bounded_lru() {
    let mut previews = ProjectPreviews::default();
    let ctx = egui::Context::default();
    let bytes = capture().rgba8;
    for i in 0..=MAX_PREVIEWS {
        let path = format!("{i}.rvemat");
        previews.inventory.paths.insert(path.clone());
        previews.ready.insert(
            path.clone(),
            Entry::new(String::new(), Default::default(), None),
        );
        previews.insert(&ctx, path, &bytes, MAX_PREVIEWS + 1);
    }
    for i in 0..=MAX_PREVIEWS {
        assert!(previews.get(&format!("{i}.rvemat")).is_some());
    }
    let mut log = ConsoleLog::default();
    previews.poll(&ctx, &mut log);
    assert_eq!(previews.textures.len(), MAX_PREVIEWS + 1);
    assert!(previews.get("0.rvemat").is_some());
    previews.poll(&ctx, &mut log);
    assert_eq!(previews.textures.len(), MAX_PREVIEWS);
    assert!(!previews.textures.contains_key("1.rvemat"));
}

fn replace_preserving_metadata(path: &std::path::Path, bytes: &[u8]) {
    let before = path.metadata().unwrap();
    assert_eq!(before.len(), bytes.len() as u64);
    fs::write(path, bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    assert_eq!(
        before.modified().unwrap(),
        path.metadata().unwrap().modified().unwrap()
    );
}

#[test]
fn shared_png_replaced_with_same_size_and_timestamp_uses_decoded_bytes() {
    let project = Project::new();
    project.write("paint.png", PNG);
    for name in ["a.rvemat", "c.rvemat"] {
        project.write(name, "[properties]\nbase_color_texture='/paint.png'");
    }
    project.write("b.rvemat", "");
    let mut previews = project.open();
    request(&mut previews).reply.send(Ok(capture())).unwrap();
    let middle = request(&mut previews);
    let mut changed = OTHER.to_vec();
    changed.resize(PNG.len(), 0);
    replace_preserving_metadata(&project.0.join("Assets/paint.png"), &changed);
    middle.reply.send(Ok(capture())).unwrap();
    let last = request(&mut previews);
    let Prepared::Material(surface) = &last.item else {
        panic!()
    };
    let DecodedImage::Texture(decoded) = &surface.textures[0].3 else {
        panic!()
    };
    assert_eq!(*decoded, engine_assets::decode_png(&changed).unwrap());
    last.reply.send(Ok(capture())).unwrap();
    drain(&mut previews);
    let index = project.index();
    assert_eq!(
        index["c.rvemat"].dependencies["paint.png"],
        cache::hash(&changed)
    );
    project.write("paint.png", PNG);
    assert_eq!(drain(&mut project.open()).0, ["c.rvemat"]);
}

#[test]
fn equal_length_edit_or_new_lod_during_readback_rejects_the_capture() {
    for edit in [
        "model.fbx",
        "props.png",
        "model.fbx.lod.toml",
        "paint.rvemat",
        "paint.rveshader",
    ] {
        let project = Project::new();
        if edit.starts_with("paint") {
            project.write("paint.rvemat", "shader='/paint.rveshader'");
            project.write(
                "paint.rveshader",
                "[shader]\n---\nvoid surface(inout Surface s) {}",
            );
        } else {
            project.write("model.fbx", FBX);
            project.write("props.png", PNG);
        }
        let mut previews = project.open();
        let pending = request(&mut previews);
        let path = project.0.join("Assets").join(edit);
        if let Ok(mut bytes) = fs::read(&path) {
            bytes[0] ^= 1;
            replace_preserving_metadata(&path, &bytes);
        } else {
            project.write(edit, "bad");
        }
        pending.reply.send(Ok(capture())).unwrap();
        drain(&mut previews);
        assert!(project.index().is_empty(), "{edit}");
    }
}

#[test]
fn evicted_memory_only_card_recovers_without_interrupting_current_pass() {
    let project = Project::new();
    fs::write(project.0.join(".rve"), "disk unavailable").unwrap();
    for i in 0..MAX_PREVIEWS + 2 {
        project.write(&format!("{i:03}.rvemat"), "");
    }
    let mut previews = project.open();
    for _ in 0..=MAX_PREVIEWS {
        request(&mut previews).reply.send(Ok(capture())).unwrap();
    }
    let last = request(&mut previews);
    for _ in 0..3 {
        assert!(previews.get("000.rvemat").is_none());
        assert!(!last.cancel.load(Ordering::Acquire));
    }
    last.reply.send(Ok(capture())).unwrap();
    drain(&mut previews);
    assert!(previews.get("000.rvemat").is_none());
    assert_eq!(drain(&mut previews).0, ["000.rvemat"]);
    assert!(previews.get("000.rvemat").is_some());
    assert_eq!(previews.textures.len(), MAX_PREVIEWS);
}

#[test]
fn cancelling_unread_render_releases_worker_and_allows_next_pass() {
    let project = Project::new();
    project.write("a.rvemat", "");
    let mut previews = project.open();
    previews.start(&mut ConsoleLog::default());
    let deadline = Instant::now() + Duration::from_secs(5);
    let events = &previews.run.as_ref().unwrap().events;
    assert!(matches!(
        events.recv_deadline(deadline),
        Ok(Event::Checking(..))
    ));
    while events.is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    previews.saved("a.rvemat");
    while !previews.worker.as_ref().unwrap().is_finished() {
        assert!(
            Instant::now() < deadline,
            "cancelled worker is waiting on its own queued Render"
        );
        std::thread::yield_now();
    }
    assert_eq!(drain(&mut previews).0, ["a.rvemat"]);
}

#[test]
fn interrupted_before_checkpoint_rechecks_completed_fbx_after_rescan_or_png_change() {
    for change in ["rescan", "unrelated", "preferred", "clear", "switch"] {
        let project = Project::new();
        project.write("models/a.fbx", FBX);
        project.write("models/props.png", PNG);
        project.write("z.rvemat", "");
        let mut previews = project.open();
        request(&mut previews).reply.send(Ok(capture())).unwrap();
        let pending = request(&mut previews);
        assert_eq!(previews.progress.file, "z.rvemat");
        assert!(!project.0.join(".rve/preview-cache/index.json").exists());
        let other = Project::new();
        match change {
            "rescan" => previews.changed(&AssetChanges {
                rescan: true,
                ..Default::default()
            }),
            "clear" => {
                previews.clear();
                previews.saved("z.rvemat");
            }
            "switch" => {
                other.write("models/a.fbx", FBX);
                other.write("models/props.png", PNG);
                other.write("z.rvemat", "");
                previews.open(
                    &other.0,
                    &AssetsDir::new(other.0.join("Assets")).list().unwrap(),
                );
            }
            _ => {
                project.write(
                    if change == "preferred" {
                        "textures/props.png"
                    } else {
                        "unrelated.png"
                    },
                    OTHER,
                );
                previews.tree_changed(
                    &project.0,
                    &AssetsDir::new(project.0.join("Assets")).list().unwrap(),
                );
            }
        }
        assert!(!previews.ready.contains_key("models/a.fbx"));
        drop(pending);
        let (renders, _) = drain(&mut previews);
        if matches!(change, "rescan" | "unrelated") {
            assert_eq!(renders, ["z.rvemat"], "{change}");
        } else {
            assert_eq!(renders, ["models/a.fbx", "z.rvemat"], "{change}");
        }
        let current = if change == "switch" { &other } else { &project };
        assert_eq!(current.index().len(), 2);
        assert!(drain(&mut current.open()).0.is_empty());
    }
}

#[test]
fn scrolling_and_invalidation_reuse_preview_ids_with_positioned_updates() {
    let project = Project::new();
    let mut previews = project.open();
    let ctx = egui::Context::default();
    let mut ids = HashSet::new();
    let mut creates = 0;
    let mut updates = 0;
    ctx.tex_manager().write().take_delta().clear();
    for page in 0..5 {
        let (tx, events) = flume::bounded(MAX_PREVIEWS);
        previews.run = Some(Run {
            cancel: Default::default(),
            events,
        });
        previews.restart = false;
        let paths = (0..MAX_PREVIEWS)
            .map(|i| format!("{}-{i}.rvemat", page.min(2)))
            .collect::<Vec<_>>();
        for path in &paths {
            previews.inventory.paths.insert(path.clone());
            let entry = Entry::new(String::new(), Default::default(), None);
            tx.send(Event::Ready(path.clone(), entry, Some(capture())))
                .unwrap();
        }
        previews.poll(&ctx, &mut ConsoleLog::default());
        let mut frame = HashSet::new();
        for path in &paths {
            let id = previews.get(path).unwrap();
            assert!(
                frame.insert(id),
                "two cards in the same frame share a texture"
            );
            ids.insert(id);
            if page == 2 {
                previews.saved(path);
                assert!(!previews.textures.contains_key(path));
            }
        }
        if page == 3 {
            previews.clear();
        }
        let mut delta = ctx.tex_manager().write().take_delta();
        for change in delta.set.values().flatten() {
            assert_eq!(change.image.size(), [128, 128]);
            match change.pos {
                None => creates += 1,
                Some([0, 0]) => updates += 1,
                _ => panic!("unexpected preview region"),
            }
        }
        delta.clear();
    }
    assert_eq!(ids.len(), MAX_PREVIEWS);
    assert_eq!(creates, MAX_PREVIEWS);
    assert_eq!(updates, MAX_PREVIEWS * 4);
}
