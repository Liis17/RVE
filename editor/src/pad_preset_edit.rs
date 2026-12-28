//! Документ окна Pad Presets: открытый `.rvepadpreset`, его сохранение и правки ключей.
//! Пресет хранится только в файлах проекта; формат и проверка — в `engine-input`.

use crate::assets_fs::AssetsDir;
use engine_input::{
    CurveKey, CustomDevice, Interpolation, PAD_PRESET_EXTENSION, PadPreset, PresetChannel,
    PresetTrack, new_guid,
};
use rve_sdk::GamepadKind;

#[derive(Default)]
pub struct Wizard {
    pub devices: Vec<engine_input::JoystickInfo>,
    pub selected: usize,
    pub target: usize,
    pub listening: bool,
    pub bindings: std::collections::BTreeMap<&'static str, String>,
    pub error: Option<String>,
}
impl Wizard {
    pub fn mapping(&self, name: &str) -> Result<String, String> {
        let device = self.devices.get(self.selected).ok_or("Select a joystick")?;
        if name.trim().is_empty() || name.contains([',', '\r', '\n']) {
            return Err("Enter a name without commas or line breaks".into());
        }
        if self.bindings.is_empty() {
            return Err("Record at least one control".into());
        }
        let mut result = format!("{},{name},", device.guid);
        for (target, binding) in &self.bindings {
            result.push_str(&format!("{target}:{binding},"));
        }
        Ok(result)
    }
}

/// Открытый в окне пресет и его сохранённое состояние.
pub struct PadPresetDocument {
    /// Путь от корня Assets.
    pub path: String,
    pub preset: PadPreset,
    saved: PadPreset,
}

impl PadPresetDocument {
    pub fn open(assets: &AssetsDir, path: &str) -> Result<Self, String> {
        let file = assets.resolve(path).map_err(|error| error.to_string())?;
        let source = std::fs::read_to_string(&file).map_err(|error| format!("{path}: {error}"))?;
        let mut preset = PadPreset::parse(&source).map_err(|error| format!("{path}: {error}"))?;
        unique_trigger_keys(&mut preset);
        Ok(Self {
            path: path.to_owned(),
            saved: preset.clone(),
            preset,
        })
    }

    pub fn is_dirty(&self) -> bool {
        self.preset != self.saved
    }

    /// Пишет пресет в файл. Невалидный пресет не сохраняется: ошибка называет первую проблему.
    pub fn save(&mut self, assets: &AssetsDir) -> Result<(), String> {
        let text = self.preset.to_toml()?;
        let file = assets
            .resolve(&self.path)
            .map_err(|error| error.to_string())?;
        crate::scene_edit::write_atomic(&file, text.as_bytes())?;
        self.saved = self.preset.clone();
        Ok(())
    }
}

/// Создаёт пресет для DualSense с короткой вибрацией сильного мотора в `folder` и возвращает
/// его путь. Существующий файл не перезаписывается.
pub fn create(assets: &AssetsDir, folder: &str, name: &str) -> Result<String, String> {
    let suffix = format!(".{PAD_PRESET_EXTENSION}");
    let stem = name.strip_suffix(&suffix).unwrap_or(name).trim();
    if stem.is_empty() {
        return Err("имя пресета не должно быть пустым".to_owned());
    }
    let mut preset = PadPreset::new(new_guid(), stem.to_owned(), GamepadKind::DualSense);
    preset.length = 0.5;
    preset.tracks.push(PresetTrack {
        channel: PresetChannel::StrongMotor,
        keys: vec![key(0.0, 1.0), key(0.5, 0.0)],
    });
    let text = preset.to_toml()?;
    assets
        .create_file(folder, &format!("{stem}{suffix}"), &text)
        .map_err(|error| error.to_string())
}

fn key(time: f32, value: f32) -> CurveKey {
    CurveKey {
        time,
        value,
        curve: Interpolation::Linear,
    }
}

/// Целевое устройство пресета в окне: встроенное или своё.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceChoice {
    BuiltIn(GamepadKind),
    Custom,
}

impl DeviceChoice {
    pub fn of(preset: &PadPreset) -> Self {
        preset.built_in_device().map_or(Self::Custom, Self::BuiltIn)
    }
}

/// Меняет устройство. Встроенное хранит только имя и очищает поля своего устройства; своё
/// получает пустые поля, которые пользователь обязан заполнить.
pub fn set_device(preset: &mut PadPreset, choice: DeviceChoice) {
    if DeviceChoice::of(preset) == choice {
        return;
    }
    match choice {
        DeviceChoice::BuiltIn(kind) => {
            preset.device = kind.name().to_owned();
            preset.custom = None;
        }
        DeviceChoice::Custom => {
            let name = "My Gamepad".to_owned();
            preset.device = name.clone();
            preset.custom = Some(CustomDevice {
                name,
                ..CustomDevice::default()
            });
        }
    }
}

/// Меняет длину пресета; ключи за новой границей прижимаются к ней.
pub fn set_length(preset: &mut PadPreset, length: f32) {
    preset.length = length;
    for track in &mut preset.tracks {
        for key in &mut track.keys {
            key.time = key.time.min(length);
        }
    }
    for key in &mut preset.player_lights {
        key.time = key.time.min(length);
    }
    for key in &mut preset.trigger_effects {
        key.time = key.time.min(length);
    }
    unique_trigger_keys(preset);
}

// When times coincide only the last key for each trigger affects playback.
fn unique_trigger_keys(preset: &mut PadPreset) {
    let mut last = [None; 2];
    preset.trigger_effects.reverse();
    preset.trigger_effects.retain(|key| {
        let side = usize::from(key.trigger == engine_input::PresetTrigger::Right);
        last[side].replace(key.time) != Some(key.time)
    });
    preset.trigger_effects.reverse();
}

/// Вставляет ключ с сохранением порядка по времени и возвращает его индекс.
pub fn add_key(keys: &mut Vec<CurveKey>, time: f32, value: f32) -> usize {
    let index = keys.partition_point(|key| key.time <= time);
    let curve = index
        .checked_sub(1)
        .map_or(Interpolation::Linear, |previous| keys[previous].curve);
    keys.insert(
        index,
        CurveKey {
            time,
            value: value.clamp(0.0, 1.0),
            curve,
        },
    );
    index
}

/// Переносит ключ `index` в `(time, value)` и возвращает его новый индекс после сортировки.
pub fn move_key(keys: &mut Vec<CurveKey>, index: usize, time: f32, value: f32) -> usize {
    let mut key = keys.remove(index);
    key.time = time;
    key.value = value.clamp(0.0, 1.0);
    let target = keys.partition_point(|other| other.time <= time);
    keys.insert(target, key);
    target
}

/// Ставит ключи световых индикаторов и эффектов курков по времени. Сортировка устойчивая, поэтому
/// ключи с одним временем сохраняют порядок.
pub fn sort_keys(preset: &mut PadPreset) {
    preset
        .player_lights
        .sort_by(|a, b| a.time.total_cmp(&b.time));
    preset
        .trigger_effects
        .sort_by(|a, b| a.time.total_cmp(&b.time));
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_input::{PlayerLightsKey, PresetTrigger, TriggerEffectKey, TriggerMode};

    struct TempAssets(std::path::PathBuf);

    impl TempAssets {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "rve-pad-preset-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join("pads")).unwrap();
            Self(root)
        }

        fn dir(&self) -> AssetsDir {
            AssetsDir::new(&self.0)
        }
    }

    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn created_preset_opens_saves_and_tracks_unsaved_edits() {
        let temp = TempAssets::new();
        let assets = temp.dir();
        let path = create(&assets, "pads", "Hit").unwrap();
        assert_eq!(path, "pads/Hit.rvepadpreset");
        assert!(create(&assets, "pads", "Hit.rvepadpreset").is_err());

        let mut document = PadPresetDocument::open(&assets, &path).unwrap();
        assert_eq!(document.preset.name, "Hit");
        assert!(!document.is_dirty());

        document.preset.name = "Heavy hit".to_owned();
        assert!(document.is_dirty());
        document.save(&assets).unwrap();
        assert!(!document.is_dirty());
        let reopened = PadPresetDocument::open(&assets, &path).unwrap();
        assert_eq!(reopened.preset.name, "Heavy hit");
        assert_eq!(reopened.preset.guid, document.preset.guid);
    }

    #[test]
    fn failed_save_keeps_the_file_and_the_unsaved_preset() {
        let temp = TempAssets::new();
        let assets = temp.dir();
        let path = create(&assets, "pads", "Hit").unwrap();
        let mut document = PadPresetDocument::open(&assets, &path).unwrap();
        document.preset.name = "Heavy hit".to_owned();
        // Каталог на месте временного файла не даёт начать запись.
        std::fs::create_dir(temp.0.join(format!("{path}.rve-tmp"))).unwrap();
        assert!(document.save(&assets).is_err());
        assert!(document.is_dirty());
        let on_disk = PadPresetDocument::open(&assets, &path).unwrap();
        assert_eq!(on_disk.preset.name, "Hit");
    }

    #[test]
    fn invalid_preset_is_not_saved() {
        let temp = TempAssets::new();
        let assets = temp.dir();
        let path = create(&assets, "pads", "Hit").unwrap();
        let mut document = PadPresetDocument::open(&assets, &path).unwrap();
        set_device(&mut document.preset, DeviceChoice::Custom);
        let error = document.save(&assets).unwrap_err();
        assert!(error.contains("icon"), "{error}");
        assert!(document.is_dirty());
        let on_disk = PadPresetDocument::open(&assets, &path).unwrap();
        assert_eq!(on_disk.preset.device, "DualSense");
    }

    #[test]
    fn built_in_device_keeps_only_its_name_and_custom_device_gets_empty_fields() {
        let mut preset = PadPreset::new(new_guid(), "P".to_owned(), GamepadKind::Xbox);
        set_device(&mut preset, DeviceChoice::Custom);
        assert_eq!(DeviceChoice::of(&preset), DeviceChoice::Custom);
        assert_eq!(preset.custom.as_ref().unwrap().name, preset.device);
        set_device(&mut preset, DeviceChoice::BuiltIn(GamepadKind::DualSense));
        assert_eq!(preset.device, "DualSense");
        assert!(preset.custom.is_none());
    }

    #[test]
    fn keys_stay_sorted_when_added_moved_or_cut_by_a_shorter_length() {
        let mut keys = vec![key(0.0, 0.0), key(1.0, 1.0)];
        assert_eq!(add_key(&mut keys, 0.5, 2.0), 1);
        assert_eq!(keys[1].value, 1.0);
        assert_eq!(move_key(&mut keys, 0, 0.75, 0.25), 1);
        let times: Vec<f32> = keys.iter().map(|key| key.time).collect();
        assert_eq!(times, [0.5, 0.75, 1.0]);

        let mut preset = PadPreset::new(new_guid(), "P".to_owned(), GamepadKind::DualSense);
        preset.tracks.push(PresetTrack {
            channel: PresetChannel::WeakMotor,
            keys,
        });
        preset
            .player_lights
            .push(PlayerLightsKey { time: 0.9, mask: 1 });
        set_length(&mut preset, 0.6);
        assert!(preset.validate().is_ok());
        assert_eq!(preset.tracks[0].keys[2].time, 0.6);
    }

    #[test]
    fn wizard_requires_device_name_and_bindings() {
        let mut w = Wizard::default();
        assert!(w.mapping("Pad").is_err());
        w.devices.push(engine_input::JoystickInfo {
            id: 1,
            name: "Pad".into(),
            guid: "ab".repeat(16),
        });
        assert!(w.mapping("Pad").is_err());
        w.bindings.insert("a", "b2".into());
        w.bindings.insert("leftx", "a0~".into());
        assert!(w.mapping("Bad,name").is_err());
        assert_eq!(
            w.mapping("Pad").unwrap(),
            format!("{},Pad,a:b2,leftx:a0~,", "ab".repeat(16))
        );
    }

    #[test]
    fn sorting_orders_light_and_trigger_keys_by_time() {
        let mut preset = PadPreset::new(new_guid(), "P".to_owned(), GamepadKind::DualSense);
        let trigger = |time| TriggerEffectKey {
            last_zone: None,
            time,
            trigger: PresetTrigger::Left,
            mode: TriggerMode::Off,
            start: 0,
            end: 0,
            strength: 0,
            frequency: 0,
            zones: [0; 10],
        };
        preset.trigger_effects = vec![trigger(0.5), trigger(0.1)];
        preset.player_lights = vec![
            PlayerLightsKey { time: 0.4, mask: 1 },
            PlayerLightsKey { time: 0.2, mask: 2 },
        ];
        sort_keys(&mut preset);
        assert_eq!(preset.trigger_effects[0].time, 0.1);
        assert_eq!(preset.player_lights[0].mask, 2);
        assert!(preset.validate().is_ok());
        preset.trigger_effects.insert(
            1,
            TriggerEffectKey {
                trigger: PresetTrigger::Right,
                ..trigger(0.2)
            },
        );
        preset.trigger_effects[2].mode = TriggerMode::Feedback;
        set_length(&mut preset, 0.1);
        assert_eq!(preset.trigger_effects.len(), 2);
        assert_eq!(preset.trigger_effects[0].trigger, PresetTrigger::Right);
        assert_eq!(preset.trigger_effects[1].mode, TriggerMode::Feedback);
    }
}
