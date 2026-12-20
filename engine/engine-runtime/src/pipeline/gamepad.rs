//! Запросы геймпада от скриптов: вибрация, свет, световые индикаторы игрока, эффекты курков и
//! пресеты геймпада. Пресеты читаются через ресурсы (loose-файл в dev, RVEPAK в release).

use engine_input::{GamepadBackend, PresetCache};
use engine_resources::ResourceHandle;
use engine_script::GamepadRequest;

pub(super) struct PadOutputs {
    resources: Option<ResourceHandle>,
    presets: PresetCache,
}

impl PadOutputs {
    pub(super) fn new(resources: Option<ResourceHandle>) -> Self {
        Self {
            resources,
            presets: PresetCache::default(),
        }
    }

    /// Передаёт запросы одного кадра в порядке скриптов. Пока выходы придержаны
    /// (`GamepadBackend::set_output_active`), вибрация отбрасывается, а свет и эффекты курков
    /// остаются в кеше backend до возврата фокуса.
    pub(super) fn apply(&mut self, gamepads: &mut GamepadBackend, requests: Vec<GamepadRequest>) {
        let mut rumble = Vec::new();
        for request in requests {
            match request {
                GamepadRequest::Rumble(request) => {
                    rumble.push((request.pad, request.strong, request.weak, request.seconds));
                }
                GamepadRequest::TriggerRumble(request) => {
                    gamepads.rumble_triggers(
                        request.pad,
                        request.strong,
                        request.weak,
                        request.seconds,
                    );
                }
                GamepadRequest::Light { pad, color } => gamepads.set_light(pad, color),
                GamepadRequest::PlayerLights { pad, mask } => gamepads.set_player_lights(pad, mask),
                GamepadRequest::TriggerEffect {
                    pad,
                    trigger,
                    effect,
                } => gamepads.set_trigger_effect(pad, trigger, effect),
                GamepadRequest::PlayPreset { pad, path } => {
                    let resources = self.resources.as_ref();
                    let preset = self.presets.load(path.as_str(), || {
                        let resources = resources.ok_or_else(|| "ресурсы недоступны".to_owned())?;
                        resources
                            .read_all(format!("/{path}"))
                            .map_err(|error| error.to_string())?
                            .wait()
                            .map_err(|error| error.to_string())
                    });
                    if let Some(preset) = preset {
                        gamepads.play_preset(pad, preset, 0.0, 1);
                    }
                }
                GamepadRequest::StopPreset { pad } => gamepads.stop_preset(pad),
            }
        }
        gamepads.rumble_frame(rumble);
    }
}
