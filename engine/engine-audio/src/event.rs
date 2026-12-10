//! Разрешение графа `.rvesound` в клипы на потоке `rve-audio`.

use engine_scene::{SoundCurve, SoundEvent, SoundModifiers, SoundNode};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub(crate) struct ResolvedClip {
    pub path: String,
    pub volume_db: f32,
    pub pitch: f32,
    pub volume_curves: Vec<SoundCurve>,
    pub pitch_curves: Vec<SoundCurve>,
}

pub(crate) fn resolve(
    event_path: &str,
    event: &SoundEvent,
    params: &BTreeMap<String, f32>,
    random_state: &mut u64,
    random_history: &mut HashMap<(String, usize), usize>,
) -> Vec<ResolvedClip> {
    let mut clips = Vec::new();
    let mut modifiers = Vec::new();
    resolve_node(
        event_path,
        &event.root,
        params,
        random_state,
        random_history,
        &mut modifiers,
        &mut clips,
    );
    clips
}

fn resolve_node(
    event_path: &str,
    node: &SoundNode,
    params: &BTreeMap<String, f32>,
    random_state: &mut u64,
    random_history: &mut HashMap<(String, usize), usize>,
    modifiers: &mut Vec<SoundModifiers>,
    clips: &mut Vec<ResolvedClip>,
) {
    match node {
        SoundNode::Clip(clip) => {
            modifiers.push(clip.modifiers.clone());
            let volume_db = modifiers
                .iter()
                .filter_map(|modifier| modifier.volume_db_random)
                .map(|[min, max]| random_range(random_state, min, max))
                .sum();
            let pitch = modifiers
                .iter()
                .filter_map(|modifier| modifier.pitch_random)
                .map(|[min, max]| random_range(random_state, min, max))
                .product();
            let volume_curves = modifiers
                .iter()
                .filter_map(|modifier| modifier.volume_by.clone())
                .collect();
            let pitch_curves = modifiers
                .iter()
                .filter_map(|modifier| modifier.pitch_by.clone())
                .collect();
            clips.push(ResolvedClip {
                path: clip.path.as_str().to_owned(),
                volume_db,
                pitch,
                volume_curves,
                pitch_curves,
            });
            modifiers.pop();
        }
        SoundNode::Random(random) => {
            modifiers.push(random.modifiers.clone());
            if let Some(index) = choose_weighted(
                event_path,
                node,
                &random.weights,
                random.no_repeat,
                random_state,
                random_history,
            ) {
                resolve_node(
                    event_path,
                    &random.children[index],
                    params,
                    random_state,
                    random_history,
                    modifiers,
                    clips,
                );
            }
            modifiers.pop();
        }
        SoundNode::Layer(layer) => {
            modifiers.push(layer.modifiers.clone());
            for child in &layer.children {
                resolve_node(
                    event_path,
                    child,
                    params,
                    random_state,
                    random_history,
                    modifiers,
                    clips,
                );
            }
            modifiers.pop();
        }
        SoundNode::Switch(switch) => {
            modifiers.push(switch.modifiers.clone());
            let value = params.get(&switch.param).copied().unwrap_or_default();
            let selected = switch
                .cases
                .iter()
                .find(|case| case.value == value)
                .map_or(switch.default.as_ref(), |case| &case.node);
            resolve_node(
                event_path,
                selected,
                params,
                random_state,
                random_history,
                modifiers,
                clips,
            );
            modifiers.pop();
        }
    }
}

fn choose_weighted(
    event_path: &str,
    node: &SoundNode,
    weights: &[f32],
    no_repeat: bool,
    random_state: &mut u64,
    random_history: &mut HashMap<(String, usize), usize>,
) -> Option<usize> {
    let key = (event_path.to_owned(), std::ptr::from_ref(node) as usize);
    let previous = random_history.get(&key).copied();
    let mut skip_previous = no_repeat && weights.len() > 1 && previous.is_some();
    let mut total = 0.0_f64;
    for (index, &weight) in weights.iter().enumerate() {
        if !skip_previous || Some(index) != previous {
            total += f64::from(weight);
        }
    }
    if total <= 0.0 {
        if !skip_previous {
            return None;
        }
        skip_previous = false;
        total = weights.iter().map(|weight| f64::from(*weight)).sum();
        if total <= 0.0 {
            return None;
        }
    }
    let mut choice = f64::from(random_unit(random_state)) * total;
    let mut selected = weights.len().saturating_sub(1);
    for (index, &weight) in weights.iter().enumerate() {
        if skip_previous && Some(index) == previous {
            continue;
        }
        choice -= f64::from(weight);
        if choice < 0.0 {
            selected = index;
            break;
        }
    }
    random_history.insert(key, selected);
    Some(selected)
}

fn random_range(state: &mut u64, min: f32, max: f32) -> f32 {
    min + (max - min) * random_unit(state)
}

fn random_unit(state: &mut u64) -> f32 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    ((value >> 40) as u32) as f32 / (1_u32 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::SoundEvent;

    fn event(text: &str) -> SoundEvent {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn random_selection_is_deterministic_for_a_seed() {
        let event = event(
            "root = { random = { weights = [1.0, 1.0], children = [{ clip = { path = \"/audio/a.wav\" } }, { clip = { path = \"/audio/b.wav\" } }] } }",
        );
        let mut left_seed = 17;
        let mut right_seed = 17;
        let mut left_history = HashMap::new();
        let mut right_history = HashMap::new();
        for _ in 0..10 {
            let left = resolve(
                "events/test.rvesound",
                &event,
                &BTreeMap::new(),
                &mut left_seed,
                &mut left_history,
            );
            let right = resolve(
                "events/test.rvesound",
                &event,
                &BTreeMap::new(),
                &mut right_seed,
                &mut right_history,
            );
            assert_eq!(left[0].path, right[0].path);
        }
    }

    #[test]
    fn no_repeat_avoids_the_previous_choice() {
        let event = event(
            "root = { random = { weights = [1.0, 1.0], no_repeat = true, children = [{ clip = { path = \"/audio/a.wav\" } }, { clip = { path = \"/audio/b.wav\" } }] } }",
        );
        let mut seed = 31;
        let mut history = HashMap::new();
        let mut previous = None;
        for _ in 0..20 {
            let selected = resolve(
                "events/test.rvesound",
                &event,
                &BTreeMap::new(),
                &mut seed,
                &mut history,
            );
            assert_ne!(selected[0].path, previous.as_deref().unwrap_or(""));
            previous = Some(selected[0].path.clone());
        }
    }

    #[test]
    fn no_repeat_falls_back_when_only_the_previous_choice_has_weight() {
        let event = event(
            "root = { random = { weights = [0.0, 1.0], no_repeat = true, children = [{ clip = { path = \"/audio/silent.wav\" } }, { clip = { path = \"/audio/only.wav\" } }] } }",
        );
        let mut seed = 31;
        let mut history = HashMap::new();

        for _ in 0..3 {
            let selected = resolve(
                "events/test.rvesound",
                &event,
                &BTreeMap::new(),
                &mut seed,
                &mut history,
            );
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].path, "audio/only.wav");
        }
    }
}
