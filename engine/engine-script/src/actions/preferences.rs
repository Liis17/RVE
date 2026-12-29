//! Per-user slot overrides. The project remains the source of all other defaults.

use super::{ActionMutation, InputActions};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::sync::Arc;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    bindings: Vec<Binding>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    context: String,
    action: String,
    slot: String,
    inputs: Vec<String>,
}

impl Preferences {
    fn read(path: &Path) -> io::Result<Self> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        // Bound reads even when a user-supplied file grows while being read.
        use std::io::Read;
        let mut text = String::new();
        const LIMIT: u64 = 16 * 1024 * 1024;
        file.take(LIMIT + 1).read_to_string(&mut text)?;
        if text.len() as u64 > LIMIT {
            return Err(io::Error::other("input preferences exceed 16 MiB"));
        }
        toml::from_str(&text).map_err(io::Error::other)
    }
}

impl InputActions {
    pub(crate) fn attach_preferences(&mut self, save_path: &Path) {
        if self.base.contexts.is_empty() {
            return;
        }
        let path = save_path.with_added_extension("input.toml");
        let preferences = match Preferences::read(&path) {
            Ok(preferences) => preferences,
            Err(error) => {
                log::warn!(
                    "Leaving unreadable input preferences {} unchanged: {error}",
                    path.display()
                );
                return;
            }
        };
        let mut mutations = Vec::new();
        for binding in preferences.bindings {
            let mutation = ActionMutation::Rebind {
                context: binding.context,
                action: binding.action,
                slot: binding.slot,
                inputs: binding.inputs,
            };
            // A project update may have removed or changed an individual action.
            match self.frame.validate_mutation(&mutation) {
                Ok(()) => mutations.push(mutation),
                Err(error) => log::warn!("Ignoring binding in {}: {error}", path.display()),
            }
        }
        self.queue_mutations(mutations);
        Arc::make_mut(&mut self.frame).definitions = Arc::clone(&self.definitions);
        self.preferences_path = Some(path);
    }

    pub(super) fn save_preferences(&self) {
        let Some(path) = &self.preferences_path else {
            return;
        };
        let mut preferences = Preferences::default();
        for (context, actions) in &self.definitions.contexts {
            for (action, definition) in actions {
                let base = &self.base.contexts[context][action];
                let mut record = |slot: &str| {
                    preferences.bindings.push(Binding {
                        context: context.clone(),
                        action: action.clone(),
                        slot: slot.to_owned(),
                        inputs: definition.bindings(slot),
                    })
                };
                for (slot, inputs) in &definition.slots {
                    if inputs != &base.slots[slot] {
                        record(slot);
                    }
                }
                if definition.analog != base.analog {
                    record("analog");
                }
            }
        }
        let result = toml::to_string(&preferences)
            .map_err(io::Error::other)
            .and_then(|text| engine_platform::write_user_data_atomically(path, text.as_bytes()));
        if let Err(error) = result {
            log::warn!("Cannot save input preferences {}: {error}", path.display());
        }
    }
}
