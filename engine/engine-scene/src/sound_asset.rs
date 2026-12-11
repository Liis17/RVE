//! Формат звуковых событий `.rvesound` и каталог событий сцены.

use crate::audio::{AudioGroup, AudioRolloff, MAX_AUDIO_PITCH, MAX_AUDIO_VOLUME};
use crate::mix_asset::{MIX_SNAPSHOT_EXTENSION, MixSnapshot};
use engine_files::VirtualPath;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

pub const SOUND_EVENT_EXTENSION: &str = "rvesound";
pub const MAX_SOUND_EVENT_DEPTH: usize = 16;
pub const MAX_SOUND_EVENT_NODES: usize = 256;
pub const MAX_SOUND_EVENT_PARAMETERS: usize = 64;
pub const MAX_SOUND_CURVE_POINTS: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct SoundEvent {
    pub group: AudioGroup,
    pub looping: bool,
    pub spatial_blend: f32,
    pub reverb_send: Option<f32>,
    pub min_distance: f32,
    pub max_distance: f32,
    pub rolloff: AudioRolloff,
    pub pitch: f32,
    pub stream: bool,
    pub force_mono: bool,
    pub mix: Option<VirtualPath>,
    pub parameters: BTreeMap<String, SoundParameter>,
    pub root: SoundNode,
}

impl Serialize for SoundEvent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let serialize_reverb_send = self.reverb_send.is_some();
        let field_count = 10
            + if serialize_reverb_send { 1 } else { 0 }
            + if self.mix.is_some() { 1 } else { 0 }
            + if self.parameters.is_empty() { 0 } else { 1 };
        let mut event = serializer.serialize_struct("SoundEvent", field_count)?;
        event.serialize_field("group", &self.group)?;
        event.serialize_field("looping", &self.looping)?;
        event.serialize_field("spatial_blend", &self.spatial_blend)?;
        if let Some(reverb_send) = self.reverb_send {
            event.serialize_field("reverb_send", &reverb_send)?;
        }
        event.serialize_field("min_distance", &self.min_distance)?;
        event.serialize_field("max_distance", &self.max_distance)?;
        event.serialize_field("rolloff", &self.rolloff)?;
        event.serialize_field("pitch", &self.pitch)?;
        event.serialize_field("stream", &self.stream)?;
        event.serialize_field("force_mono", &self.force_mono)?;
        if let Some(mix) = &self.mix {
            event.serialize_field("mix", mix.as_str())?;
        }
        if !self.parameters.is_empty() {
            event.serialize_field("parameters", &self.parameters)?;
        }
        event.serialize_field("root", &self.root)?;
        event.end()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundParameter {
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundCurve {
    pub param: String,
    /// Ordered `[parameter, output]` pairs. Values outside the endpoints use the nearest endpoint.
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundNode {
    Clip(SoundClipNode),
    Random(SoundRandomNode),
    Layer(SoundLayerNode),
    Switch(SoundSwitchNode),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SoundModifiers {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_db_random: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch_random: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_by: Option<SoundCurve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch_by: Option<SoundCurve>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SoundClipNode {
    #[serde(with = "crate::document::virtual_path_serde")]
    pub path: VirtualPath,
    #[serde(flatten)]
    pub modifiers: SoundModifiers,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SoundRandomNode {
    pub weights: Vec<f32>,
    pub no_repeat: bool,
    pub children: Vec<SoundNode>,
    #[serde(flatten)]
    pub modifiers: SoundModifiers,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SoundLayerNode {
    pub children: Vec<SoundNode>,
    #[serde(flatten)]
    pub modifiers: SoundModifiers,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SoundSwitchCase {
    pub value: f32,
    pub node: SoundNode,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SoundSwitchNode {
    pub param: String,
    pub cases: Vec<SoundSwitchCase>,
    pub default: Box<SoundNode>,
    #[serde(flatten)]
    pub modifiers: SoundModifiers,
}

impl SoundEvent {
    pub fn dependencies(&self) -> Vec<&VirtualPath> {
        let mut paths = Vec::new();
        if let Some(mix) = &self.mix {
            paths.push(mix);
        }
        self.root.collect_paths(&mut paths);
        paths
    }

    pub fn clip_paths(&self) -> Vec<&VirtualPath> {
        let mut paths = Vec::new();
        self.root.collect_paths(&mut paths);
        paths
    }

    pub fn parameter_defaults(&self) -> BTreeMap<String, f32> {
        self.parameters
            .iter()
            .map(|(name, parameter)| (name.clone(), parameter.default))
            .collect()
    }
}

impl SoundNode {
    fn collect_paths<'a>(&'a self, paths: &mut Vec<&'a VirtualPath>) {
        match self {
            Self::Clip(node) => paths.push(&node.path),
            Self::Random(node) => node
                .children
                .iter()
                .for_each(|child| child.collect_paths(paths)),
            Self::Layer(node) => node
                .children
                .iter()
                .for_each(|child| child.collect_paths(paths)),
            Self::Switch(node) => {
                node.cases
                    .iter()
                    .for_each(|case| case.node.collect_paths(paths));
                node.default.collect_paths(paths);
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct SoundEventCatalog {
    events: HashMap<String, Arc<SoundEvent>>,
    mix_snapshots: HashMap<String, Arc<MixSnapshot>>,
    mix_failures: HashMap<String, String>,
}

impl SoundEventCatalog {
    pub fn insert(&mut self, path: &str, event: SoundEvent) {
        self.events
            .insert(path.trim_start_matches('/').to_owned(), Arc::new(event));
    }

    pub fn parse_and_insert(&mut self, path: &str, source: &str) -> Result<(), String> {
        let event = toml::from_str::<SoundEvent>(source)
            .map_err(|error| format!("{path}: некорректное звуковое событие: {error}"))?;
        self.insert(path, event);
        Ok(())
    }

    pub fn get(&self, path: &str) -> Option<&SoundEvent> {
        self.events
            .get(path.trim_start_matches('/'))
            .map(Arc::as_ref)
    }

    pub fn get_shared(&self, path: &str) -> Option<Arc<SoundEvent>> {
        self.events.get(path.trim_start_matches('/')).cloned()
    }

    pub fn extend(&mut self, other: &Self) {
        self.events.extend(other.events.clone());
        for (path, snapshot) in &other.mix_snapshots {
            self.mix_failures.remove(path);
            self.mix_snapshots
                .insert(path.clone(), Arc::clone(snapshot));
        }
        for (path, error) in &other.mix_failures {
            self.mix_snapshots.remove(path);
            self.mix_failures.insert(path.clone(), error.clone());
        }
    }

    pub fn parse_mix_and_insert(&mut self, path: &str, source: &str) -> Result<(), String> {
        if !has_extension(path, MIX_SNAPSHOT_EXTENSION) {
            return Err(format!(
                "{path}: mix snapshot path must have .{MIX_SNAPSHOT_EXTENSION} extension"
            ));
        }
        let snapshot = MixSnapshot::parse(source).map_err(|error| format!("{path}: {error}"))?;
        let key = path.trim_start_matches('/').to_owned();
        self.mix_failures.remove(&key);
        self.mix_snapshots.insert(key, Arc::new(snapshot));
        Ok(())
    }

    pub fn insert_mix_failure(&mut self, path: &str, error: String) {
        let key = path.trim_start_matches('/').to_owned();
        self.mix_snapshots.remove(&key);
        self.mix_failures.insert(key, error);
    }

    pub fn get_mix_shared(&self, path: &str) -> Option<Arc<MixSnapshot>> {
        self.mix_snapshots
            .get(path.trim_start_matches('/'))
            .cloned()
    }

    pub fn mix_failure(&self, path: &str) -> Option<&str> {
        self.mix_failures
            .get(path.trim_start_matches('/'))
            .map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &SoundEvent)> {
        self.events
            .iter()
            .map(|(path, event)| (path.as_str(), event.as_ref()))
    }
}

fn has_extension(path: &str, expected: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

impl<'de> Deserialize<'de> for SoundEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        EventSeed {
            limits: ParseLimits::default(),
        }
        .deserialize(deserializer)
    }
}

#[derive(Default)]
struct ParseLimits {
    nodes: usize,
}

struct EventSeed {
    limits: ParseLimits,
}

impl<'de> DeserializeSeed<'de> for EventSeed {
    type Value = SoundEvent;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(EventVisitor {
            limits: self.limits,
        })
    }
}

struct EventVisitor {
    limits: ParseLimits,
}

impl<'de> Visitor<'de> for EventVisitor {
    type Value = SoundEvent;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sound event table")
    }

    fn visit_map<M>(mut self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut group = None;
        let mut looping = None;
        let mut spatial_blend = None;
        let mut reverb_send = None;
        let mut min_distance = None;
        let mut max_distance = None;
        let mut rolloff = None;
        let mut pitch = None;
        let mut stream = None;
        let mut force_mono = None;
        let mut mix = None;
        let mut parameters = None;
        let mut root = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "group" => assign::<M, _>(&mut group, &mut map, "group")?,
                "looping" => assign::<M, _>(&mut looping, &mut map, "looping")?,
                "spatial_blend" => assign::<M, _>(&mut spatial_blend, &mut map, "spatial_blend")?,
                "reverb_send" => assign::<M, _>(&mut reverb_send, &mut map, "reverb_send")?,
                "min_distance" => assign::<M, _>(&mut min_distance, &mut map, "min_distance")?,
                "max_distance" => assign::<M, _>(&mut max_distance, &mut map, "max_distance")?,
                "rolloff" => assign::<M, _>(&mut rolloff, &mut map, "rolloff")?,
                "pitch" => assign::<M, _>(&mut pitch, &mut map, "pitch")?,
                "stream" => assign::<M, _>(&mut stream, &mut map, "stream")?,
                "force_mono" => assign::<M, _>(&mut force_mono, &mut map, "force_mono")?,
                "mix" => {
                    if mix.is_some() {
                        return Err(de::Error::duplicate_field("mix"));
                    }
                    let value: Option<String> = map.next_value()?;
                    mix = Some(
                        value
                            .map(|value| {
                                VirtualPath::parse(&value)
                                    .map_err(|error| de::Error::custom(format!("mix: {error}")))
                            })
                            .transpose()?,
                    );
                }
                "parameters" => assign::<M, _>(&mut parameters, &mut map, "parameters")?,
                "root" => {
                    if root.is_some() {
                        return Err(de::Error::duplicate_field("root"));
                    }
                    root = Some(map.next_value_seed(NodeSeed {
                        limits: &mut self.limits,
                        depth: 1,
                    })?);
                }
                _ => return Err(de::Error::unknown_field(&key, EVENT_FIELDS)),
            }
        }
        let spatial_blend = spatial_blend.unwrap_or(0.0);
        let event = SoundEvent {
            group: group.unwrap_or_default(),
            looping: looping.unwrap_or(false),
            spatial_blend,
            reverb_send,
            min_distance: min_distance.unwrap_or(1.0),
            max_distance: max_distance.unwrap_or(30.0),
            rolloff: rolloff.unwrap_or_default(),
            pitch: pitch.unwrap_or(1.0),
            stream: stream.unwrap_or(false),
            force_mono: force_mono.unwrap_or(false),
            mix: mix.unwrap_or(None),
            parameters: parameters.unwrap_or_default(),
            root: root.ok_or_else(|| de::Error::missing_field("root"))?,
        };
        validate_event(&event).map_err(de::Error::custom)?;
        Ok(event)
    }
}

const EVENT_FIELDS: &[&str] = &[
    "group",
    "looping",
    "spatial_blend",
    "reverb_send",
    "min_distance",
    "max_distance",
    "rolloff",
    "pitch",
    "stream",
    "force_mono",
    "mix",
    "parameters",
    "root",
];

fn assign<'de, M, T>(slot: &mut Option<T>, map: &mut M, field: &'static str) -> Result<(), M::Error>
where
    M: MapAccess<'de>,
    T: Deserialize<'de>,
{
    if slot.is_some() {
        return Err(de::Error::duplicate_field(field));
    }
    *slot = Some(map.next_value()?);
    Ok(())
}

struct NodeSeed<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for NodeSeed<'_> {
    type Value = SoundNode;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        if self.depth > MAX_SOUND_EVENT_DEPTH {
            return Err(de::Error::custom(format!(
                "sound node nesting exceeds {MAX_SOUND_EVENT_DEPTH}"
            )));
        }
        if self.limits.nodes >= MAX_SOUND_EVENT_NODES {
            return Err(de::Error::custom(format!(
                "sound event has more than {MAX_SOUND_EVENT_NODES} nodes"
            )));
        }
        self.limits.nodes += 1;
        deserializer.deserialize_map(NodeVisitor {
            limits: self.limits,
            depth: self.depth,
        })
    }
}

struct NodeVisitor<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> Visitor<'de> for NodeVisitor<'_> {
    type Value = SoundNode;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sound node with exactly one node kind")
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let kind = map
            .next_key::<String>()?
            .ok_or_else(|| de::Error::custom("sound node is empty"))?;
        let node = map.next_value_seed(NodePayloadSeed {
            kind: &kind,
            limits: self.limits,
            depth: self.depth,
        })?;
        if map.next_key::<String>()?.is_some() {
            return Err(de::Error::custom(
                "sound node must contain exactly one node kind",
            ));
        }
        Ok(node)
    }
}

struct NodePayloadSeed<'a> {
    kind: &'a str,
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for NodePayloadSeed<'_> {
    type Value = SoundNode;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        if !matches!(self.kind, "clip" | "random" | "layer" | "switch") {
            return Err(de::Error::custom(format!(
                "unknown sound node `{}`",
                self.kind
            )));
        }
        deserializer.deserialize_map(NodePayloadVisitor {
            kind: self.kind,
            limits: self.limits,
            depth: self.depth,
        })
    }
}

struct NodePayloadVisitor<'a> {
    kind: &'a str,
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> Visitor<'de> for NodePayloadVisitor<'_> {
    type Value = SoundNode;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "the {} node data table", self.kind)
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut path = None;
        let mut weights = None;
        let mut no_repeat = None;
        let mut children = None;
        let mut param = None;
        let mut cases = None;
        let mut default = None;
        let mut modifiers = SoundModifiers::default();
        let mut seen = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("duplicate node field `{key}`")));
            }
            match key.as_str() {
                "path" if self.kind == "clip" => {
                    let value: String = map.next_value()?;
                    path = Some(VirtualPath::parse(&value).map_err(de::Error::custom)?);
                }
                "weights" if self.kind == "random" => weights = Some(map.next_value()?),
                "no_repeat" if self.kind == "random" => no_repeat = Some(map.next_value()?),
                "children" if matches!(self.kind, "random" | "layer") => {
                    children = Some(map.next_value_seed(NodeListSeed {
                        limits: self.limits,
                        depth: self.depth + 1,
                    })?);
                }
                "param" if self.kind == "switch" => param = Some(map.next_value()?),
                "cases" if self.kind == "switch" => {
                    cases = Some(map.next_value_seed(SwitchCasesSeed {
                        limits: self.limits,
                        depth: self.depth + 1,
                    })?);
                }
                "default" if self.kind == "switch" => {
                    default = Some(Box::new(map.next_value_seed(NodeSeed {
                        limits: self.limits,
                        depth: self.depth + 1,
                    })?));
                }
                "volume_db_random" => modifiers.volume_db_random = Some(map.next_value()?),
                "pitch_random" => modifiers.pitch_random = Some(map.next_value()?),
                "volume_by" => modifiers.volume_by = Some(map.next_value()?),
                "pitch_by" => modifiers.pitch_by = Some(map.next_value()?),
                _ => return Err(de::Error::unknown_field(&key, NODE_FIELDS)),
            }
        }
        match self.kind {
            "clip" => Ok(SoundNode::Clip(SoundClipNode {
                path: path.ok_or_else(|| de::Error::missing_field("path"))?,
                modifiers,
            })),
            "random" => Ok(SoundNode::Random(SoundRandomNode {
                weights: weights.ok_or_else(|| de::Error::missing_field("weights"))?,
                no_repeat: no_repeat.unwrap_or(false),
                children: children.ok_or_else(|| de::Error::missing_field("children"))?,
                modifiers,
            })),
            "layer" => Ok(SoundNode::Layer(SoundLayerNode {
                children: children.ok_or_else(|| de::Error::missing_field("children"))?,
                modifiers,
            })),
            "switch" => Ok(SoundNode::Switch(SoundSwitchNode {
                param: param.ok_or_else(|| de::Error::missing_field("param"))?,
                cases: cases.ok_or_else(|| de::Error::missing_field("cases"))?,
                default: default.ok_or_else(|| de::Error::missing_field("default"))?,
                modifiers,
            })),
            _ => unreachable!(),
        }
    }
}

const NODE_FIELDS: &[&str] = &[
    "path",
    "weights",
    "no_repeat",
    "children",
    "param",
    "cases",
    "default",
    "volume_db_random",
    "pitch_random",
    "volume_by",
    "pitch_by",
];

struct NodeListSeed<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for NodeListSeed<'_> {
    type Value = Vec<SoundNode>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_seq(NodeListVisitor {
            limits: self.limits,
            depth: self.depth,
        })
    }
}

struct NodeListVisitor<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> Visitor<'de> for NodeListVisitor<'_> {
    type Value = Vec<SoundNode>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a list of sound nodes")
    }

    fn visit_seq<S>(self, mut seq: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        let mut nodes = Vec::new();
        while let Some(node) = seq.next_element_seed(NodeSeed {
            limits: self.limits,
            depth: self.depth,
        })? {
            nodes.push(node);
        }
        if nodes.is_empty() {
            return Err(de::Error::custom("node children must not be empty"));
        }
        Ok(nodes)
    }
}

struct SwitchCasesSeed<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for SwitchCasesSeed<'_> {
    type Value = Vec<SoundSwitchCase>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_seq(SwitchCasesVisitor {
            limits: self.limits,
            depth: self.depth,
        })
    }
}

struct SwitchCasesVisitor<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> Visitor<'de> for SwitchCasesVisitor<'_> {
    type Value = Vec<SoundSwitchCase>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("switch cases")
    }

    fn visit_seq<S>(self, mut seq: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        let mut cases = Vec::new();
        while let Some(case) = seq.next_element_seed(SwitchCaseSeed {
            limits: self.limits,
            depth: self.depth,
        })? {
            cases.push(case);
        }
        if cases.is_empty() {
            return Err(de::Error::custom("switch cases must not be empty"));
        }
        Ok(cases)
    }
}

struct SwitchCaseSeed<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for SwitchCaseSeed<'_> {
    type Value = SoundSwitchCase;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(SwitchCaseVisitor {
            limits: self.limits,
            depth: self.depth,
        })
    }
}

struct SwitchCaseVisitor<'a> {
    limits: &'a mut ParseLimits,
    depth: usize,
}

impl<'de> Visitor<'de> for SwitchCaseVisitor<'_> {
    type Value = SoundSwitchCase;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a switch case with value and node")
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut value = None;
        let mut node = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "value" => assign::<M, _>(&mut value, &mut map, "value")?,
                "node" => {
                    if node.is_some() {
                        return Err(de::Error::duplicate_field("node"));
                    }
                    node = Some(map.next_value_seed(NodeSeed {
                        limits: self.limits,
                        depth: self.depth,
                    })?);
                }
                _ => return Err(de::Error::unknown_field(&key, &["value", "node"])),
            }
        }
        Ok(SoundSwitchCase {
            value: value.ok_or_else(|| de::Error::missing_field("value"))?,
            node: node.ok_or_else(|| de::Error::missing_field("node"))?,
        })
    }
}

fn validate_event(event: &SoundEvent) -> Result<(), String> {
    if event.mix.as_ref().is_some_and(|path| {
        std::path::Path::new(path.as_str())
            .extension()
            .and_then(|extension| extension.to_str())
            .is_none_or(|extension| !extension.eq_ignore_ascii_case(MIX_SNAPSHOT_EXTENSION))
    }) {
        return Err("mix path must have .rvemix extension".into());
    }
    if event.group == AudioGroup::Master {
        return Err("group не может быть master".into());
    }
    if !event.spatial_blend.is_finite() || !(0.0..=1.0).contains(&event.spatial_blend) {
        return Err("spatial_blend должен быть конечным и в диапазоне 0..=1".into());
    }
    if event
        .reverb_send
        .is_some_and(|send| !send.is_finite() || !(0.0..=1.0).contains(&send))
    {
        return Err("reverb_send должен быть конечным и в диапазоне 0..=1".into());
    }
    if !event.min_distance.is_finite()
        || !event.max_distance.is_finite()
        || event.min_distance <= 0.0
        || event.min_distance >= event.max_distance
    {
        return Err("должно выполняться 0 < min_distance < max_distance".into());
    }
    if !event.pitch.is_finite() || event.pitch <= 0.0 || event.pitch > MAX_AUDIO_PITCH {
        return Err(format!(
            "pitch должен быть конечным и в диапазоне (0..={MAX_AUDIO_PITCH}]"
        ));
    }
    if event.parameters.len() > MAX_SOUND_EVENT_PARAMETERS {
        return Err(format!(
            "sound event has more than {MAX_SOUND_EVENT_PARAMETERS} parameters"
        ));
    }
    for (name, parameter) in &event.parameters {
        if name.trim().is_empty()
            || !parameter.min.is_finite()
            || !parameter.max.is_finite()
            || !parameter.default.is_finite()
            || parameter.min >= parameter.max
            || !(parameter.min..=parameter.max).contains(&parameter.default)
        {
            return Err(format!(
                "parameter `{name}` must satisfy finite min <= default <= max"
            ));
        }
    }
    validate_node(&event.root, &event.parameters)
}

fn validate_node(
    node: &SoundNode,
    parameters: &BTreeMap<String, SoundParameter>,
) -> Result<(), String> {
    let (modifiers, children): (&SoundModifiers, Vec<&SoundNode>) = match node {
        SoundNode::Clip(clip) => {
            let extension = std::path::Path::new(clip.path.as_str())
                .extension()
                .and_then(|extension| extension.to_str())
                .map(str::to_ascii_lowercase);
            if !matches!(extension.as_deref(), Some("wav" | "ogg")) {
                return Err(format!(
                    "clip /{} must have .wav or .ogg extension",
                    clip.path.as_str()
                ));
            }
            (&clip.modifiers, Vec::new())
        }
        SoundNode::Random(random) => {
            if random.weights.len() != random.children.len()
                || random
                    .weights
                    .iter()
                    .any(|weight| !weight.is_finite() || *weight < 0.0)
                || random.weights.iter().all(|weight| *weight == 0.0)
                || !random.weights.iter().sum::<f32>().is_finite()
            {
                return Err(
                    "random weights must match children and have a positive finite sum".into(),
                );
            }
            (&random.modifiers, random.children.iter().collect())
        }
        SoundNode::Layer(layer) => (&layer.modifiers, layer.children.iter().collect()),
        SoundNode::Switch(switch) => {
            if !parameters.contains_key(&switch.param) {
                return Err(format!(
                    "switch references unknown parameter `{}`",
                    switch.param
                ));
            }
            let mut values = std::collections::HashSet::new();
            for case in &switch.cases {
                if !case.value.is_finite() || !values.insert(case.value.to_bits()) {
                    return Err("switch case values must be finite and unique".into());
                }
            }
            let mut children: Vec<_> = switch.cases.iter().map(|case| &case.node).collect();
            children.push(&switch.default);
            (&switch.modifiers, children)
        }
    };
    validate_modifiers(modifiers, parameters)?;
    for child in children {
        validate_node(child, parameters)?;
    }
    Ok(())
}

fn validate_modifiers(
    modifiers: &SoundModifiers,
    parameters: &BTreeMap<String, SoundParameter>,
) -> Result<(), String> {
    for (name, range) in [
        ("volume_db_random", modifiers.volume_db_random),
        ("pitch_random", modifiers.pitch_random),
    ] {
        if let Some([min, max]) = range
            && (!min.is_finite() || !max.is_finite() || min > max)
        {
            return Err(format!("{name} must be a finite ascending range"));
        }
    }
    if let Some([min, max]) = modifiers.pitch_random
        && (min <= 0.0 || max > MAX_AUDIO_PITCH)
    {
        return Err("pitch_random must be in the range (0..=4]".into());
    }
    if let Some([min, max]) = modifiers.volume_db_random
        && (min < -120.0 || max > 24.0)
    {
        return Err("volume_db_random must be in the range -120..=24 dB".into());
    }
    for (field, curve, output) in [
        (
            "volume_by",
            modifiers.volume_by.as_ref(),
            (0.0, MAX_AUDIO_VOLUME),
        ),
        (
            "pitch_by",
            modifiers.pitch_by.as_ref(),
            (f32::MIN_POSITIVE, MAX_AUDIO_PITCH),
        ),
    ] {
        let Some(curve) = curve else { continue };
        let Some(parameter) = parameters.get(&curve.param) else {
            return Err(format!(
                "{field} references unknown parameter `{}`",
                curve.param
            ));
        };
        if curve.points.len() < 2 || curve.points.len() > MAX_SOUND_CURVE_POINTS {
            return Err(format!(
                "{field} must have 2..={MAX_SOUND_CURVE_POINTS} points"
            ));
        }
        let mut previous = None;
        for [x, y] in &curve.points {
            if !x.is_finite()
                || !y.is_finite()
                || *x < parameter.min
                || *x > parameter.max
                || *y < output.0
                || *y > output.1
                || previous.is_some_and(|last| *x <= last)
            {
                return Err(format!(
                    "{field} points must be finite, ordered, and within parameter/output ranges"
                ));
            }
            previous = Some(*x);
        }
    }
    Ok(())
}

pub fn evaluate_curve(curve: &SoundCurve, value: f32) -> f32 {
    if value <= curve.points[0][0] {
        return curve.points[0][1];
    }
    for pair in curve.points.windows(2) {
        let [x0, y0] = pair[0];
        let [x1, y1] = pair[1];
        if value <= x1 {
            let amount = (value - x0) / (x1 - x0);
            return y0 + (y1 - y0) * amount;
        }
    }
    curve.points.last().expect("validated sound curve")[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARAMETER: &str = "\n[parameters.impact]\nmin = 0.0\nmax = 1.0\ndefault = 0.5\n";

    #[test]
    fn parses_nodes_and_collects_clip_and_mix_dependencies() {
        let text = format!(
            "group = \"effects\"\nmix = \"/mixes/room.rvemix\"\nroot = {{ layer = {{ children = [{{ clip = {{ path = \"/audio/soft.wav\" }} }}, {{ random = {{ weights = [1.0, 2.0], no_repeat = true, children = [{{ clip = {{ path = \"/audio/a.ogg\" }} }}, {{ clip = {{ path = \"/audio/b.ogg\" }} }}] }} }}] }} }}{PARAMETER}"
        );
        let event: SoundEvent = toml::from_str(&text).unwrap();
        assert_eq!(event.parameters["impact"].default, 0.5);
        assert_eq!(
            event
                .dependencies()
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>(),
            [
                "mixes/room.rvemix",
                "audio/soft.wav",
                "audio/a.ogg",
                "audio/b.ogg"
            ]
        );
        let saved = toml::to_string_pretty(&event).unwrap();
        let restored: SoundEvent = toml::from_str(&saved).unwrap();
        assert_eq!(restored, event);
    }

    #[test]
    fn reverb_send_defaults_by_spatial_blend_and_validates_explicit_values() {
        let two_dimensional: SoundEvent =
            toml::from_str("root = { clip = { path = \"/audio/a.wav\" } }").unwrap();
        assert_eq!(two_dimensional.reverb_send, None);

        let spatial: SoundEvent =
            toml::from_str("spatial_blend = 0.5\nroot = { clip = { path = \"/audio/a.wav\" } }")
                .unwrap();
        assert_eq!(spatial.reverb_send, None);
        assert!(!toml::to_string(&spatial).unwrap().contains("reverb_send"));

        let explicit_default: SoundEvent = toml::from_str(
            "spatial_blend = 0.5\nreverb_send = 1.0\nroot = { clip = { path = \"/audio/a.wav\" } }",
        )
        .unwrap();
        assert_eq!(explicit_default.reverb_send, Some(1.0));
        let saved_default = toml::to_string(&explicit_default).unwrap();
        assert!(saved_default.contains("reverb_send = 1.0"));
        assert_eq!(
            toml::from_str::<SoundEvent>(&saved_default).unwrap(),
            explicit_default
        );

        let two_dimensional_zero: SoundEvent =
            toml::from_str("reverb_send = 0.0\nroot = { clip = { path = \"/audio/a.wav\" } }")
                .unwrap();
        let saved_zero_2d = toml::to_string(&two_dimensional_zero).unwrap();
        assert!(saved_zero_2d.contains("reverb_send = 0.0"));
        assert_eq!(
            toml::from_str::<SoundEvent>(&saved_zero_2d)
                .unwrap()
                .reverb_send,
            Some(0.0),
            "explicit 0 on a 2D event survives a save/load round trip"
        );

        let spatial_zero: SoundEvent = toml::from_str(
            "spatial_blend = 1.0\nreverb_send = 0.0\nroot = { clip = { path = \"/audio/a.wav\" } }",
        )
        .unwrap();
        let saved = toml::to_string(&spatial_zero).unwrap();
        assert!(saved.contains("reverb_send = 0.0"));
        assert_eq!(toml::from_str::<SoundEvent>(&saved).unwrap(), spatial_zero);

        let explicit: SoundEvent =
            toml::from_str("reverb_send = 0.25\nroot = { clip = { path = \"/audio/a.wav\" } }")
                .unwrap();
        assert_eq!(explicit.reverb_send, Some(0.25));
        assert_eq!(
            toml::from_str::<SoundEvent>(&toml::to_string(&explicit).unwrap()).unwrap(),
            explicit
        );

        for value in ["-0.1", "1.1", "nan"] {
            let error = toml::from_str::<SoundEvent>(&format!(
                "reverb_send = {value}\nroot = {{ clip = {{ path = \"/audio/a.wav\" }} }}"
            ))
            .unwrap_err()
            .to_string();
            assert!(error.contains("reverb_send"), "{error}");
        }
    }

    #[test]
    fn rejects_unknown_nodes_invalid_ranges_and_curves() {
        for root in [
            "{ unknown = {} }",
            "{ clip = { path = \"/audio/a.wav\", volume_by = { param = \"impact\", points = [[0.0, 1.0], [0.0, 2.0]] } } }",
            "{ random = { weights = [0.0], children = [{ clip = { path = \"/audio/a.wav\" } }] } }",
        ] {
            assert!(
                toml::from_str::<SoundEvent>(&format!("root = {root}{PARAMETER}")).is_err(),
                "{root}"
            );
        }
        assert!(toml::from_str::<SoundEvent>("root = { clip = { path = \"/audio/a.wav\" } }\n[parameters.x]\nmin=2.0\nmax=1.0\ndefault=1.5").is_err());
    }

    #[test]
    fn enforces_tree_depth_and_node_count_during_deserialization() {
        let mut root = "{ clip = { path = \"/audio/a.wav\" } }".to_owned();
        for _ in 0..MAX_SOUND_EVENT_DEPTH {
            root = format!("{{ layer = {{ children = [{root}] }} }}");
        }
        assert!(toml::from_str::<SoundEvent>(&format!("root = {root}")).is_err());

        let children = std::iter::repeat_n(
            "{ clip = { path = \"/audio/a.wav\" } }",
            MAX_SOUND_EVENT_NODES,
        )
        .collect::<Vec<_>>()
        .join(",");
        let many = format!("root = {{ layer = {{ children = [{children}] }} }}");
        assert!(toml::from_str::<SoundEvent>(&many).is_err());
    }

    #[test]
    fn catalog_keeps_event_paths_and_curve_is_piecewise_linear() {
        let event: SoundEvent = toml::from_str(&format!(
            "root = {{ clip = {{ path = \"/audio/a.wav\", volume_by = {{ param = \"impact\", points = [[0.0, 0.0], [1.0, 2.0]] }} }} }}{PARAMETER}"
        )).unwrap();
        let SoundNode::Clip(clip) = &event.root else {
            panic!("clip")
        };
        assert_eq!(
            evaluate_curve(clip.modifiers.volume_by.as_ref().unwrap(), 0.25),
            0.5
        );
        let mut catalog = SoundEventCatalog::default();
        catalog.insert("/events/hit.rvesound", event);
        assert!(catalog.get("events/hit.rvesound").is_some());
    }

    #[test]
    fn event_catalog_caches_mix_snapshots_and_load_failures() {
        let mut catalog = SoundEventCatalog::default();
        catalog
            .parse_mix_and_insert("/mixes/room.rvemix", "[groups.ambient]\nvolume_db = -4.0\n")
            .unwrap();
        assert_eq!(
            catalog
                .get_mix_shared("mixes/room.rvemix")
                .unwrap()
                .group(AudioGroup::Ambient)
                .unwrap()
                .volume_db,
            -4.0
        );
        assert!(catalog.parse_mix_and_insert("mixes/room.txt", "").is_err());
        catalog.insert_mix_failure("mixes/missing.rvemix", "not found".to_owned());
        assert_eq!(
            catalog.mix_failure("/mixes/missing.rvemix"),
            Some("not found")
        );
    }

    #[test]
    fn event_catalog_extend_replaces_a_mix_snapshot_or_its_failure() {
        let mut catalog = SoundEventCatalog::default();
        catalog.insert_mix_failure("mixes/room.rvemix", "missing".to_owned());
        let mut loaded = SoundEventCatalog::default();
        loaded
            .parse_mix_and_insert("mixes/room.rvemix", "[groups.music]\nvolume_db = -4.0\n")
            .unwrap();
        catalog.extend(&loaded);
        assert!(catalog.get_mix_shared("mixes/room.rvemix").is_some());
        assert_eq!(catalog.mix_failure("mixes/room.rvemix"), None);

        let mut failed = SoundEventCatalog::default();
        failed.insert_mix_failure("mixes/room.rvemix", "unreadable".to_owned());
        catalog.extend(&failed);
        assert!(catalog.get_mix_shared("mixes/room.rvemix").is_none());
        assert_eq!(catalog.mix_failure("mixes/room.rvemix"), Some("unreadable"));
    }
}
